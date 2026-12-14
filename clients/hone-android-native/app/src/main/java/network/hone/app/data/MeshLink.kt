package network.hone.app.data

import network.hone.app.fw.Pb
import org.json.JSONObject

/**
 * One session with a Meshtastic radio, transport-free and pure (time is passed in), so it is unit-tested whole.
 * Spec 05 §3 two-stage handshake, §5 heartbeat and packet ids, §8 the record every frame becomes.
 *
 *   CONNECTED --drained--> STAGE1 --complete 69420--> BETWEEN --+100 ms heartbeat, +200 ms--> STAGE2
 *   STAGE2 --complete 69421--> READY (get_owner sent, heartbeat every 30 s)
 * Frames before want_config are an old session's (recorded as stale). rebooted = run both stages again.
 * No progress for 20 s (stage 1) / 30 s (stage 2), or past 200 s / 600 s in all: [Act.Reconnect].
 * The transport sends what [Act.Send] holds and nothing else. Beyond the handshake, packets go out only when the app
 * calls a send function (§5: the owner's action); each one ends in exactly one [Act.Done] (acked, answered, a routing
 * error, refused by the queue, or timeout after 30 s). The phone never retries (the radio does).
 * Pacing (spec 07 §12): owner sends wait in an outbox and leave from [tick]/[ingest]: an on-air packet only after the
 * previous one's queue_status, admin writes 100 ms apart with a drain between.
 * Settings (§6): every config, module config and channel is kept unstripped in memory only (never recorded), for
 * owner-tapped changes made as one begin/set/commit edit transaction, confirmed by reading the values back (spec 08
 * §17-18): from the next handshake when the commit drops the link, else with one get request per changed section 2 s
 * after the commit. Compared field by field: "saved", "saved with changes by the radio", "not saved", "not confirmed".
 * hone-radio boards (spec 03) answer any want_config with everything; the same two stages work with them.
 */
class MeshLink(val transport: String, seed: Long = java.security.SecureRandom().nextLong()) {
    enum class State { DISCONNECTED, CONNECTED, STAGE1, BETWEEN, STAGE2, READY }

    sealed interface Act {
        class Send(val bytes: ByteArray, val what: String, val id: Long = 0, val onAir: Boolean = false) : Act
        object Reconnect : Act
        object Drain : Act
        /**
         * A sent packet's end: "acked", "answered", a routing error name, "refused <res>", "timeout" or "not sent: link
         * lost"; for an edit (what "admin edit"): "saved", "not saved: <keys>" or "not confirmed".
         */
        class Done(val id: Long, val what: String, val result: String) : Act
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

    // §5/§6: sending and settings
    private class Pending(val what: String, var sentMs: Long, val admin: ByteArray?, val retried: Boolean, val quiet: Boolean = false)
    private val pending = LinkedHashMap<Long, Pending>()
    private val awaitingKey = ArrayList<Pair<String, ByteArray>>()
    private var passkey: ByteArray? = null
    /** Unstripped settings as the radio sent them: "config:6", "module:1", "channel:0". Memory only, never recorded. */
    val settings = LinkedHashMap<String, ByteArray>()
    var hopLimit = 3L
        private set
    var managed = false
        private set
    /** lockdown_status state 3 or 5 arrived: this radio decides on admin itself (spec 08 §20), the app no longer refuses. */
    var lockdown = false
        private set
    /** lockdown_status state 1, 2 or 4: the radio's storage is locked; no edits. Holds reason and backoff for display. */
    var storageLocked: String? = null
        private set
    private val refuseAdmin get() = storageLocked != null || (managed && !lockdown)

    private val outbox = ArrayDeque<Act.Send>()
    private val lost = ArrayList<Act.Send>()
    private var lastAdminMs = Long.MIN_VALUE / 2
    private var awaitQueue: Long? = null
    private var awaitSince = 0L
    private var awaitWhat = ""
    /** DeviceMetadata.firmware_version parsed and below 2.7.4 (old id-0 queue_status rule applies); false if unknown. */
    var oldFirmware = false
        private set
    private val nodeInfoWaiting = LinkedHashSet<Long>()
    /** An edit waiting for read-back: settings key -> what was sent (section body or whole channel). */
    private val expect = LinkedHashMap<String, ByteArray>()
    /** The same sections as the radio had them when the edit was made (to tell "not saved" from changed values). */
    private val expectOrig = HashMap<String, ByteArray>()
    private var expectId = 0L
    private var commitSentMs = 0L
    private var readbackStarted = false
    /** get request packet id -> settings key; [readbackResults] key -> outcome text. */
    private val readbackIds = LinkedHashMap<Long, String>()
    private val readbackResults = LinkedHashMap<String, String>()

    fun onConnected(now: Long): List<Act> {
        state = State.CONNECTED; stageStartMs = now; lastFrameMs = now; timed.clear(); gotMyInfo = false
        return listOf(Act.Drain)                         // §1.1: drain once (old-session frames) before want_config
    }

    fun onDisconnected() {
        state = State.DISCONNECTED; timed.clear(); passkey = null; awaitQueue = null
        outbox.removeAll { it.id in readbackIds }; cancelReadbackRequests()   // the next handshake reads back instead
        lost += outbox; outbox.clear(); lost.forEach { pending.remove(it.id) }   // reported by the next tick
    }

    private fun cancelReadbackRequests() {
        readbackIds.keys.forEach { pending.remove(it) }; readbackIds.clear(); readbackResults.clear(); readbackStarted = false
    }

    /** The radio's queue came back empty. In CONNECTED that starts stage 1. */
    fun onDrained(now: Long): List<Act> {
        if (state != State.CONNECTED) return emptyList()
        state = State.STAGE1; stageStartMs = now; lastFrameMs = now
        outbox.removeAll { it.id in readbackIds }; cancelReadbackRequests()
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
        lost.forEach { out.add(Act.Done(it.id, it.what, "not sent: link lost")) }; lost.clear()
        pending.entries.filter { now - it.value.sentMs >= SEND_TIMEOUT_MS }.forEach { (id, p) ->
            pending.remove(id); if (!p.quiet) out.add(Act.Done(id, p.what, "timeout"))
        }
        // spec 08 §19: no queue_status in 10 s: handed to the radio, not confirmed; never resent
        val aq = awaitQueue
        if (aq != null && now - awaitSince >= QUEUE_WAIT_MS) {
            awaitQueue = null
            if (aq !in pending) out.add(Act.Done(aq, awaitWhat, "handed to radio, not confirmed"))
        }
        // spec 09 §21: no heartbeat while an on-air packet waits for its queue_status (keeps id-0 statuses unambiguous)
        if (state == State.READY && now >= nextHeartbeatMs && awaitQueue == null) { nextHeartbeatMs = now + HEARTBEAT_MS; out.add(hb()) }
        // spec 08 §17: the link stayed up 2 s after the commit: one get request per changed section, 10 s each
        if (expect.isNotEmpty() && state == State.READY && commitSentMs > 0 && !readbackStarted && now - commitSentMs >= READBACK_DELAY_MS) {
            readbackStarted = true
            for (k in expect.keys) {
                val (kind, n) = k.split(":").let { it[0] to it[1].toLong() }
                val req = when (kind) {
                    "config" -> MeshProto.Admin.getConfig(n - 1); "module" -> MeshProto.Admin.getModuleConfig(n - 1)
                    else -> MeshProto.Admin.getChannel(n + 1)
                }
                val sent = sendAdmin(req, "admin get $k", now)
                pending[sent.id] = Pending(sent.what, now, null, retried = true, quiet = true)
                readbackIds[sent.id] = k
            }
        }
        readbackIds.entries.filter { (id, _) -> pending[id]?.let { now - it.sentMs >= READBACK_TIMEOUT_MS && it.sentMs >= commitSentMs } == true }
            .toList().forEach { (id, k) -> pending.remove(id); readbackIds.remove(id); readbackResults[k] = "not confirmed" }
        if (readbackStarted && readbackIds.isEmpty() && expect.isNotEmpty()) out += finishEdit()
        out += pump(now)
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
                    val m = Pb.read(ni)
                    (m[1]?.firstOrNull() as? Long)?.takeIf { it != 0L }?.let { n ->
                        known.add(n)
                        // the radio's stored position: aged by its own time, never fresh without one
                        if (n == ownNode) (m[3]?.firstOrNull() as? ByteArray)
                            ?.let { MeshProto.positionFix(it, phoneRxMs, replay = true, fixedConfig = fixedPosition) }?.let { radioFix = it }
                    }
                }
                5 -> (f.body as? ByteArray)?.let { c ->
                    val (sec, body) = section(c) ?: return@let
                    settings["config:$sec"] = c
                    fun flag(field: Int) = (Pb.read(body)[field]?.firstOrNull() as? Long ?: 0L) != 0L
                    when (sec) {
                        MeshProto.CFG_POSITION -> fixedPosition = flag(3)   // fixed_position makes every own position "fixed"
                        MeshProto.CFG_LORA -> hopLimit = (Pb.read(body)[8]?.firstOrNull() as? Long)?.takeIf { it in 1..7 } ?: 3L
                        MeshProto.CFG_SECURITY -> managed = flag(4)
                        MeshProto.CFG_DEVICE -> if (flag(9)) managed = true   // older radios keep is_managed here
                    }
                }
                9 -> (f.body as? ByteArray)?.let { c -> section(c)?.let { settings["module:${it.first}"] = c } }
                10 -> (f.body as? ByteArray)?.let { c -> settings["channel:${Pb.read(c)[1]?.firstOrNull() as? Long ?: 0L}"] = c }
                11 -> (f.body as? ByteArray)?.let { q ->
                    val m = Pb.read(q)
                    val res = (m[1]?.firstOrNull() as? Long)?.toInt() ?: 0
                    val id = m[4]?.firstOrNull() as? Long
                    // spec 08 §19: id 0 answers a heartbeat; on old firmware it may confirm the one packet written < 2 s ago
                    val forId = when {
                        id != null && id != 0L -> id
                        oldFirmware && awaitQueue != null && phoneRxMs - awaitSince <= 2_000L -> awaitQueue   // spec 09 §21
                        else -> null
                    }
                    if (forId != null && forId == awaitQueue) {
                        awaitQueue = null
                        if (res != 0 && res != 35) acts += Act.Done(forId, pending.remove(forId)?.what ?: awaitWhat, "refused $res")
                    } else if (forId != null && res != 0 && res != 35) pending.remove(forId)?.let { acts += Act.Done(forId, it.what, "refused $res") }
                }
                13 -> (f.body as? ByteArray)?.let { b ->
                    oldFirmware = MeshLink.firmwareBelow((Pb.read(b)[1]?.firstOrNull() as? ByteArray)?.toString(Charsets.UTF_8), 2, 7, 4)
                }
                18 -> (f.body as? ByteArray)?.let { b ->   // spec 08 §20: storage lockdown; never answered with lockdown_auth
                    val m = Pb.read(b)
                    when ((m[1]?.firstOrNull() as? Long)?.toInt() ?: 0) {
                        3, 5 -> { lockdown = true; storageLocked = null }
                        1, 2, 4 -> storageLocked = "radio storage locked" +
                            ((m[2]?.firstOrNull() as? ByteArray)?.toString(Charsets.UTF_8)?.let { ": $it" } ?: "") +
                            ((m[5]?.firstOrNull() as? Long)?.takeIf { it > 0 }?.let { " (retry in $it s)" } ?: "")
                    }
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
                if (p.port == MeshProto.PORT_ADMIN && p.from == ownNode) p.payload?.let { a ->   // §6: replies carry the session passkey
                    val m = Pb.read(a)
                    (m[4]?.firstOrNull() as? ByteArray)?.let { u ->   // get_owner reply: our User, for node info requests
                        ownUser = u
                        nodeInfoWaiting.toList().also { nodeInfoWaiting.clear() }.forEach { requestNodeInfo(it, phoneRxMs) }
                    }
                    p.requestId?.let { readbackIds.remove(it) }?.let { k ->   // spec 08 §17: get_*_response, matched on request_id
                        pending.remove(p.requestId)
                        val back = when {
                            k.startsWith("config") -> (m[6]?.firstOrNull() as? ByteArray)?.let(::section)?.second
                            k.startsWith("module") -> (m[8]?.firstOrNull() as? ByteArray)?.let(::section)?.second
                            else -> m[2]?.firstOrNull() as? ByteArray
                        }
                        readbackResults[k] = back?.let { compare(k, it) } ?: "not confirmed"
                        if (readbackIds.isEmpty()) acts += finishEdit()
                    }
                    (m[101]?.firstOrNull() as? ByteArray)?.let { k ->
                        passkey = k
                        awaitingKey.toList().also { awaitingKey.clear() }.forEach { (w, body) -> sendAdmin(body, w, phoneRxMs, retried = true) }
                    }
                }
                p.requestId?.let { pending[it] }?.let { pend ->
                    val id = p.requestId!!
                    val err = if (p.port == MeshProto.PORT_ROUTING) p.payload?.let { (Pb.read(it)[3]?.firstOrNull() as? Long)?.toInt() } ?: 0 else null
                    pending.remove(id)
                    if (err == 36 && pend.admin != null && !pend.retried) {   // §6: stale passkey: fetch a new one, repeat once
                        passkey = null; awaitingKey += pend.what to pend.admin
                        ownNode?.let { acts += Act.Send(MeshProto.getOwner(it, nextPacketId()), "admin get_owner") }
                    } else acts += Act.Done(id, pend.what, when (err) {
                        null -> "answered"; 0 -> "acked"; else -> MeshProto.ROUTING_ERRORS[err] ?: "error $err"
                    })
                }
            }
        }
        if (state == State.READY) acts += pump(phoneRxMs)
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

    /** Spec 07 §10: after the commit's reconnect, the config stage shows what was saved. */
    private val readBackDone = ArrayList<Act>()
    private fun readBack() {
        if (expect.isEmpty()) return
        for (k in expect.keys) readbackResults[k] = settings[k]?.let { if (k.startsWith("channel")) it else section(it)?.second }
            ?.let { compare(k, it) } ?: "not confirmed"
        readBackDone += finishEdit()
    }

    /** One section's outcome: "saved", "saved with changes by the radio (field sent x got y, ...)" or "not saved". */
    private fun compare(k: String, back: ByteArray): String {
        val sent = expect[k] ?: return "saved"
        // spec 09 §23 / 06 §4: secrets (psk, keys, passwords) are compared in memory but never shown or recorded
        val (sp, secret) = MeshProto.secretsOf(k)
        val prefix = sp.joinToString("") { "$it." }
        val raw = MeshProto.diffFields(sent, back)
        if (raw.isEmpty()) return "saved"
        // "not saved": every leaf this edit changed (sent differs from what the radio had) still differs after the commit
        fun path(t: String) = t.substringBefore(" ")
        val orig = expectOrig[k]
        val changed = orig?.let { o -> MeshProto.diffFields(sent, o).map { path(it.second) }.toSet() }
        val missed = raw.map { path(it.second) }.toSet()
        val diffs = raw.map { (top, text) ->   // spec 09 §23 / 06 §4: secrets compared in memory, never shown or recorded
            secret.entries.firstOrNull { (f, _) -> text.startsWith("$prefix$f ") || text.startsWith("$prefix$f.") }
                ?.let { top to "${it.value} differs" } ?: (top to text)
        }
        return if (changed != null && changed.isNotEmpty() && changed.all { it in missed }) "not saved"
            else "saved with changes by the radio (${diffs.joinToString { it.second }})"
    }

    /** All sections answered: one Done for the edit, the worst outcome first, each section that was not plainly saved. */
    private fun finishEdit(): List<Act> {
        if (expect.isEmpty()) return emptyList()
        val r = expect.keys.associateWith { readbackResults[it] ?: "not confirmed" }
        expect.clear(); expectOrig.clear(); readbackResults.clear(); readbackStarted = false; commitSentMs = 0
        val order = listOf("not confirmed", "not saved", "saved with changes by the radio", "saved")
        val worst = order.first { o -> r.values.any { it.startsWith(o) } }
        if (worst == "saved") return listOf(Act.Done(expectId, "admin edit", "saved"))
        return listOf(Act.Done(expectId, "admin edit", "$worst: " + r.filterValues { it != "saved" }.entries.joinToString("; ") { (k, v) ->
            if (v == worst) k else "$k $v" }))
    }

    private fun onComplete(id: Long, now: Long): List<Act> = when {
        state == State.STAGE1 && id == MeshProto.STAGE1_NONCE -> {
            state = State.BETWEEN
            readBack()
            timed += (now + 100) to hb()
            timed += (now + 200) to Act.Send(MeshProto.wantConfig(MeshProto.STAGE2_NONCE), "want_config 69421")
            timed += (now + 200) to StageTwo
            readBackDone.toList().also { readBackDone.clear() }
        }
        state == State.STAGE2 && id == MeshProto.STAGE2_NONCE -> {
            state = State.READY; nextHeartbeatMs = now + HEARTBEAT_MS
            ownNode?.let { listOf(Act.Send(MeshProto.getOwner(it, nextPacketId()), "admin get_owner")) } ?: emptyList()
        }
        else -> emptyList()
    }

    private fun section(c: ByteArray): Pair<Int, ByteArray>? =
        Pb.read(c).entries.firstOrNull()?.let { (k, v) -> (v.firstOrNull() as? ByteArray)?.let { k to it } }

    // ── Sending (§5). Only on the app's call; nothing here runs on its own. ───────────────────
    /** One packet to [to]; tracked to its [Act.Done] when it asks for an ack or a response. Null unless READY. */
    fun send(to: Long, port: Int, payload: ByteArray, what: String, now: Long, wantAck: Boolean = false,
             wantResponse: Boolean = false, priority: Int = 0, hops: Long = hopLimit): Act.Send? {
        if (state != State.READY) return null
        val id = nextPacketId()
        val bytes = MeshProto.meshPacket(to, port, payload, id, hops.toInt(), wantAck, wantResponse, priority = priority)
        if (wantAck || wantResponse) pending[id] = Pending(what, now, null, false)
        return Act.Send(bytes, what, id, onAir = true).also { outbox += it }
    }

    /** Releases what may leave now (spec 07 §12). Pending timeouts count from release. */
    private fun pump(now: Long): List<Act> {
        val out = ArrayList<Act>()
        while (true) {
            val s = outbox.firstOrNull() ?: break
            if (s.onAir) {
                if (awaitQueue != null && now - awaitSince < QUEUE_WAIT_MS) break   // ponytail: no queue_status in 10 s, go on
                awaitQueue = s.id; awaitSince = now; awaitWhat = s.what
            } else {
                if (now - lastAdminMs < ADMIN_GAP_MS) break
                lastAdminMs = now
            }
            outbox.removeFirst(); pending[s.id]?.sentMs = now
            if (s.id == expectId && expect.isNotEmpty()) commitSentMs = now
            out += s
            if (!s.onAir) { out += Act.Drain; break }   // one admin write per pass: the next waits 100 ms and a drain
        }
        return out
    }

    /** A text message; direct ones ask for an ack (broadcast acks are cleared by the radio). */
    fun sendText(to: Long, text: String, now: Long) =
        send(to, MeshProto.PORT_TEXT, text.toByteArray(Charsets.UTF_8), "text", now, wantAck = to != MeshProto.BROADCAST)

    fun requestPosition(to: Long, now: Long) =
        send(to, MeshProto.PORT_POSITION, ByteArray(0), "position request", now, wantResponse = true, priority = MeshProto.PRIORITY_BACKGROUND)

    /** Carries our own User (spec 07 §8); until the get_owner reply brings it, the request waits (null returned). */
    fun requestNodeInfo(to: Long, now: Long): Act.Send? {
        val u = ownUser ?: run { if (state == State.READY) nodeInfoWaiting += to; return null }
        return send(to, MeshProto.PORT_NODEINFO, u, "node info request", now, wantResponse = true)
    }

    fun traceroute(to: Long, now: Long) = send(to, MeshProto.PORT_TRACEROUTE, ByteArray(0), "traceroute", now, wantResponse = true)

    /** Admin to the own radio, hop_limit 0, with the passkey when held. Refused on managed radios (they ignore local admin). */
    // Local admin is confirmed by read-back, not by an ack (spec 07 §10): its pending entry only serves the error-36 path.
    private fun sendAdmin(body: ByteArray, what: String, now: Long, retried: Boolean = false): Act.Send {
        val id = nextPacketId()
        pending[id] = Pending(what, now, body, retried, quiet = true)
        return Act.Send(MeshProto.meshPacket(ownNode!!, MeshProto.PORT_ADMIN, MeshProto.Admin.withPasskey(body, passkey), id,
            hopLimit = 0, wantAck = true), what, id).also { outbox += it }
    }

    /** Sets the radio clock (set_time_only); owner action only. The next my_info / own NodeInfo shows the result. */
    fun setTime(unixS: Long, now: Long): Act.Send? =
        if (state != State.READY || ownNode == null || refuseAdmin) null else sendAdmin(MeshProto.Admin.setTimeOnly(unixS), "admin set_time", now)

    /**
     * Owner-tapped settings change as one transaction: begin_edit, each set_* AdminMessage, commit_edit (§6). Over BLE the
     * commit drops the link before any ack; the config download after the reconnect is compared with what was sent and
     * gives one Done "admin edit" (id = the commit's). Empty when refused.
     */
    fun edit(changes: List<ByteArray>, now: Long): List<Act.Send> {
        if (state != State.READY || ownNode == null || refuseAdmin || changes.isEmpty()) return emptyList()
        expect.clear(); expectOrig.clear(); cancelReadbackRequests(); commitSentMs = 0
        for (c in changes) {
            val a = Pb.read(c)
            fun inner(f: Int) = (a[f]?.firstOrNull() as? ByteArray)?.let(::section)
            inner(34)?.let { (sec, body) -> expect["config:$sec"] = body }
            inner(35)?.let { (sec, body) -> expect["module:$sec"] = body }
            (a[33]?.firstOrNull() as? ByteArray)?.let { ch -> expect["channel:${Pb.read(ch)[1]?.firstOrNull() as? Long ?: 0L}"] = ch }
        }
        return listOf(sendAdmin(MeshProto.Admin.beginEdit(), "admin begin_edit", now)) +
            changes.mapIndexed { i, c -> sendAdmin(c, "admin set ${i + 1}/${changes.size}", now) } +
            sendAdmin(MeshProto.Admin.commitEdit(), "admin commit_edit", now).also { expectId = it.id
                for (k in expect.keys) settings[k]?.let { expectOrig[k] = if (k.startsWith("channel")) it else section(it)?.second ?: return@let } }
    }

    /** set_config for LoRa with region (field 7) and/or modem preset (field 2) changed, every other field as the radio has it. */
    fun loraChange(region: Long? = null, preset: Long? = null): ByteArray? {
        val body = settings["config:${MeshProto.CFG_LORA}"]?.let(::section)?.second ?: return null
        val set = buildMap { region?.let { put(7, it) }; preset?.let { put(2, it) } }
        return MeshProto.Admin.setConfig(MeshProto.CFG_LORA, MeshProto.withFields(body, set))
    }

    /** Our own User from the get_owner reply (admin field 4), for node info requests. */
    private var ownUser: ByteArray? = null

    /** Internal marker: the second want_config went out, stage 2 begins. */
    private object StageTwo : Act

    /** The record of something this phone sent (§8 applies to outgoing packets too). */
    fun outRecord(bytes: ByteArray, what: String, now: Long, phoneFix: MeshProto.Fix?): JSONObject =
        JSONObject().put("dir", "out").put("kind", what).put("transport", transport).apply {
            // spec 06 §4: admin carries the passkey and whole settings: hash and length only
            if (what.startsWith("admin")) put("redacted", true).put("raw_sha256", MeshProto.sha256(bytes)).put("raw_len", bytes.size)
            else put("raw", MeshProto.b64(bytes))
        }
            .put("phone_rx_ms", now).put("stage", state.name.lowercase()).put("stale", false)
            .put("radio", ownNode?.let(MeshProto::nodeId) ?: JSONObject.NULL).put("device_time_s", JSONObject.NULL)
            .put("relayed_by", JSONObject.NULL).put("replay", false).put("gps", MeshProto.gps(radioFix, phoneFix, now))

    companion object {
        const val HEARTBEAT_MS = 30_000L
        const val SEND_TIMEOUT_MS = 30_000L
        const val QUEUE_WAIT_MS = 10_000L
        const val ADMIN_GAP_MS = 100L
        /** "2.7.15.567b8ea" compared on its first three numbers; false when missing or unparsable. */
        fun firmwareBelow(v: String?, a: Int, b: Int, c: Int): Boolean {
            val p = v?.split('.')?.take(3)?.map { it.toIntOrNull() ?: return false }?.takeIf { it.size == 3 } ?: return false
            return compareValuesBy(p, listOf(a, b, c), { it[0] }, { it[1] }, { it[2] }) < 0
        }
        const val READBACK_DELAY_MS = 2_000L
        const val READBACK_TIMEOUT_MS = 10_000L

        /** Reconnect wait after [failures] failed links: 2 s doubling to 5 min. */
        fun backoffMs(failures: Int): Long = (2_000L shl failures.coerceIn(0, 8)).coerceAtMost(300_000L)
    }
}
