package network.hone.app.data

import org.json.JSONObject

/**
 * One session with a Meshtastic radio, transport-free and pure (time is passed in), so it is unit-tested whole.
 * Spec 05 §3 two-stage handshake, §5 heartbeat and packet ids, §8 the record every frame becomes.
 *
 *   CONNECTED --drained--> STAGE1 --complete 69420--> BETWEEN --+100 ms heartbeat, +200 ms--> STAGE2
 *   STAGE2 --complete 69421--> READY (get_owner sent, heartbeat every 30 s)
 * Frames before want_config are an old session's (recorded as stale). rebooted = run both stages again.
 * No progress for 20 s (stage 1) / 30 s (stage 2), or past 200 s / 600 s in all: [Act.Reconnect].
 * The transport sends what [Act.Send] holds and nothing else: no mesh traffic beyond the handshake.
 */
class MeshLink(val transport: String, seed: Long = java.security.SecureRandom().nextLong()) {
    enum class State { DISCONNECTED, CONNECTED, STAGE1, BETWEEN, STAGE2, READY }

    sealed interface Act {
        class Send(val bytes: ByteArray, val what: String) : Act
        object Reconnect : Act
        object Drain : Act
    }

    var state = State.DISCONNECTED
        private set
    var ownNode: Long? = null
        private set
    /** Every node number heard this session (node list and packet senders): resolves relay_node bytes. */
    val known = LinkedHashSet<Long>()
    var radioFix: MeshProto.Fix? = null
        private set

    private var stageStartMs = 0L
    private var lastFrameMs = 0L
    private var nextHeartbeatMs = 0L
    private var nonce = 0L
    private var packetId = (seed and 0x7FFFFFFF) or 1L      // §5: random start, counts up
    private var fixedPosition = false
    private val timed = ArrayList<Pair<Long, Act>>()
    private var gotMyInfo = false

    fun onConnected(now: Long): List<Act> {
        state = State.CONNECTED; stageStartMs = now; lastFrameMs = now; timed.clear(); gotMyInfo = false
        return listOf(Act.Drain)                         // §1.1: drain once (old-session frames) before want_config
    }

    fun onDisconnected() { state = State.DISCONNECTED; timed.clear() }

    /** The radio's queue came back empty. In CONNECTED that starts stage 1. */
    fun onDrained(now: Long): List<Act> {
        if (state != State.CONNECTED) return emptyList()
        state = State.STAGE1; stageStartMs = now; lastFrameMs = now
        return listOf(Act.Send(MeshProto.wantConfig(MeshProto.STAGE1_NONCE), "want_config 69420"))
    }

    private fun nextNonce(): Long { nonce = (nonce + 1) and 0xFFFFFFFFL; return nonce }
    fun nextPacketId(): Long { packetId = (packetId + 1) and 0xFFFFFFFFL; if (packetId == 0L) packetId = 1; return packetId }
    private fun hb() = Act.Send(MeshProto.heartbeat(nextNonce()), "heartbeat")

    /** Time passes: scheduled sends, heartbeats, progress timeouts, a gentle re-drain during the download. */
    fun tick(now: Long): List<Act> {
        val out = ArrayList<Act>()
        timed.filter { it.first <= now }.also { timed.removeAll(it.toSet()) }.forEach { (_, a) ->
            if (a === StageTwo) { state = State.STAGE2; stageStartMs = now; lastFrameMs = now } else out.add(a)
        }
        val (idle, cap) = when (state) {
            State.STAGE1 -> 20_000L to 200_000L
            State.STAGE2 -> 30_000L to 600_000L
            else -> null to null
        }
        if (idle != null && (now - lastFrameMs > idle || now - stageStartMs > cap!!)) {
            onDisconnected(); return listOf(Act.Reconnect)   // §3: a stalled stage is recovered with a new connection
        }
        if (idle != null && now - lastFrameMs > 2_000L) out.add(Act.Drain)   // empty reads can stall: poll, not tight
        if (state == State.READY && now >= nextHeartbeatMs) { nextHeartbeatMs = now + HEARTBEAT_MS; out.add(hb()) }
        return out
    }

    class Ingest(val record: JSONObject, val acts: List<Act>)

    /**
     * One FromRadio frame as received. Returns its record (§8: raw bytes, phone time, device time, relaying device,
     * hops, signal, transport, replay flag, GPS; never a missing field) and what to do next.
     */
    fun ingest(raw: ByteArray, phoneRxMs: Long, phoneFix: MeshProto.Fix?): Ingest {
        val stateAt = state
        val acts = ArrayList<Act>()
        val f = runCatching { MeshProto.fromRadio(raw) }.getOrNull()
        val rec = if (f == null) JSONObject().put("kind", "undecodable").put("raw", MeshProto.b64(raw))
            else runCatching { MeshProto.frameJson(f) }.getOrElse { JSONObject().put("kind", "undecodable").put("raw", MeshProto.b64(raw)) }
        val stale = stateAt == State.CONNECTED || stateAt == State.DISCONNECTED
        if (f != null && !stale) {
            lastFrameMs = phoneRxMs
            when (f.variant) {
                3 -> { gotMyInfo = true; (rec.optJSONObject("my_info")?.optLong("my_node_num", 0L))?.takeIf { it != 0L }?.let { ownNode = it; known.add(it) } }
                4 -> (f.body as? ByteArray)?.let { ni ->
                    val m = network.hone.app.fw.Pb.read(ni)
                    (m[1]?.firstOrNull() as? Long)?.takeIf { it != 0L }?.let { n ->
                        known.add(n)
                        // the radio's stored position: aged by its own time, never fresh without one
                        if (n == ownNode) (m[3]?.firstOrNull() as? ByteArray)
                            ?.let { MeshProto.positionFix(it, phoneRxMs, replay = true, fixedConfig = fixedPosition) }?.let { radioFix = it }
                    }
                }
                5 -> (f.body as? ByteArray)?.let { c ->   // position config: fixed_position (field 3) makes every own position "fixed"
                    val pos = network.hone.app.fw.Pb.read(c)[2]?.firstOrNull() as? ByteArray
                    if (pos != null) fixedPosition = (network.hone.app.fw.Pb.read(pos)[3]?.firstOrNull() as? Long ?: 0L) != 0L
                }
                7 -> acts += onComplete(f.body as Long, phoneRxMs)
                8 -> if (f.body == 1L && !(stateAt == State.STAGE1 && !gotMyInfo)) {   // pre-2.8: early rebooted is the old boot's
                    state = State.CONNECTED; acts += onDrained(phoneRxMs)
                }
            }
            f.packet?.let { p ->
                if (p.from != 0L) known.add(p.from)
                if (p.from == ownNode && p.port == 3) p.payload
                    ?.let { MeshProto.positionFix(it, phoneRxMs, replay = p.isReplay, fixedConfig = fixedPosition) }?.let { radioFix = it }
            }
        }
        rec.put("dir", "in").put("transport", transport).put("phone_rx_ms", phoneRxMs).put("stage", stateAt.name.lowercase())
            .put("stale", stale).put("radio", ownNode?.let(MeshProto::nodeId) ?: JSONObject.NULL)
        val p = f?.packet
        rec.put("device_time_s", p?.rxTime ?: rec.optJSONObject("log_record")?.optLong("time")?.takeIf { it > 0 } ?: JSONObject.NULL)
        if (p != null) {
            rec.put("relayed_by", MeshProto.relayedBy(p, known))
            rec.put("replay", p.isReplay)   // spec 06 §3: LoRa transport with no rx_rssi, at any time
        } else rec.put("relayed_by", JSONObject.NULL).put("replay", false)
        rec.put("gps", MeshProto.gps(radioFix, phoneFix, phoneRxMs))
        return Ingest(rec, acts)
    }

    private fun onComplete(id: Long, now: Long): List<Act> = when {
        state == State.STAGE1 && id == MeshProto.STAGE1_NONCE -> {
            state = State.BETWEEN
            timed += (now + 100) to hb()
            timed += (now + 200) to Act.Send(MeshProto.wantConfig(MeshProto.STAGE2_NONCE), "want_config 69421")
            timed += (now + 200) to StageTwo
            emptyList()
        }
        state == State.STAGE2 && id == MeshProto.STAGE2_NONCE -> {
            state = State.READY; nextHeartbeatMs = now + HEARTBEAT_MS
            ownNode?.let { listOf(Act.Send(MeshProto.getOwner(it, nextPacketId()), "admin get_owner")) } ?: emptyList()
        }
        else -> emptyList()
    }

    /** Internal marker: the second want_config went out, stage 2 begins. */
    private object StageTwo : Act

    /** The record of something this phone sent (§8 applies to outgoing packets too). */
    fun outRecord(bytes: ByteArray, what: String, now: Long, phoneFix: MeshProto.Fix?): JSONObject =
        JSONObject().put("dir", "out").put("kind", what).put("raw", MeshProto.b64(bytes)).put("transport", transport)
            .put("phone_rx_ms", now).put("stage", state.name.lowercase()).put("stale", false)
            .put("radio", ownNode?.let(MeshProto::nodeId) ?: JSONObject.NULL).put("device_time_s", JSONObject.NULL)
            .put("relayed_by", JSONObject.NULL).put("replay", false).put("gps", MeshProto.gps(radioFix, phoneFix, now))

    companion object {
        const val HEARTBEAT_MS = 30_000L

        /** Reconnect wait after [failures] failed links: 2 s doubling to 5 min. */
        fun backoffMs(failures: Int): Long = (2_000L shl failures.coerceIn(0, 8)).coerceAtMost(300_000L)
    }
}
