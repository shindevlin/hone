package network.hone.app.data

import android.content.Context
import android.util.Log
import org.json.JSONObject
import java.io.File

/**
 * The one path by which this phone submits a reading signed by a Hone board it heard (Q16, Josh 6 Dec: any Hone
 * Flipper or mesh radio submits through any nearby phone running Hone, no pairing to the owner).
 *
 * - The board's SENSOR_DATA_COMMIT and its signature go to POST /api/sensor/commit unchanged; the phone never re-signs.
 * - The phone adds only the relayer stamp: gateway_account (this phone's account, if any) and heard_at (signed by this
 *   phone: received_at, relaying device, transport, GPS cell or no_fix). A phone with no account signs heard_at with
 *   its anonymous relay key (AnonRelayKey) and sends no gateway_account; a reading is never held for another phone.
 * - Only verified readings leave: the signature must check against the device key the chain has enrolled for the
 *   sensor, under the same owner. No key enrolled = record-only (the raw packet is already in the radio record).
 * - No drop: a reading waits in board_held.jsonl while no node answers the key lookup or the board is over
 *   [BOARD_RATE_LIMIT] readings per [BOARD_RATE_WINDOW_MS],
 *   then goes to CommitQueue (durable). De-duplicated by sensor + batch hash.
 *
 * Callers: MeshRadio (port 256). The Flipper relay can hand its verified-message form in through [offer] too.
 */
object BoardRelay {
    private const val TAG = "HoneBoardRelay"
    /** Readings one board may submit through this phone per [BOARD_RATE_WINDOW_MS] (Q26, default 30 per 10 min). */
    const val BOARD_RATE_LIMIT = 30
    const val BOARD_RATE_WINDOW_MS = 10 * 60_000L
    const val HELD_CAP_BYTES = 5L * 1024 * 1024
    /** Unknown or unverified third-party sensors only: held readings per sensor and in all, key lookups per drain. */
    const val HELD_PER_UNKNOWN_SENSOR = 500
    const val HELD_UNKNOWN_TOTAL = 5_000
    const val LOOKUPS_PER_RUN = 16
    /** A sensor heard again after this long is "fresh": its key lookup back-off restarts. */
    const val FRESH_AFTER_MS = 10 * 60_000L

    /** One reading as the board signed it: its SENSOR_DATA_COMMIT fields and signature (the message is rebuilt from
     *  these fields, so what is checked is exactly what the node checks). */
    data class Signed(val sensorId: String, val owner: String, val batchHash: String, val count: Long,
                      val sensorType: String, val sigHex: String, val seq: Long? = null, val prevHead: String? = null) {
        fun message(chainId: String = "hone") =
            SensorWire.sensorDataCommit(chainId, SensorReadingBatch(sensorId, owner, batchHash, count, sensorType), seq, prevHead)
    }

    /** The chain's enrolled key for a sensor: (device_pubkey hex, owner). */
    data class Key(val pubkey: String, val owner: String)

    object Pure {
        enum class Verdict { SUBMIT, HOLD, RECORD_ONLY }

        /** [lookup]: null = no node answered (or a lookup is backing off); Key("", "") = no device key enrolled yet:
         *  held too (6 Dec: unregistered devices are queued, not dropped; lookups back off, see RelayGuard.KeyCache). */
        fun verdict(s: Signed, lookup: Key?): Verdict {
            val k = lookup ?: return Verdict.HOLD
            if (k.pubkey.isEmpty()) return Verdict.HOLD
            if (k.pubkey.length != 64 || k.owner != s.owner) return Verdict.RECORD_ONLY
            val ok = runCatching { FlipperFrames.verify(FlipperSync.unhex(k.pubkey), s.message().toByteArray(), FlipperSync.unhex(s.sigHex)) }
                .getOrDefault(false)
            return if (ok) Verdict.SUBMIT else Verdict.RECORD_ONLY
        }

        /** Per-board sliding window. */
        class Rate(private val limit: Int = BOARD_RATE_LIMIT, private val windowMs: Long = BOARD_RATE_WINDOW_MS) {
            private val seen = HashMap<String, ArrayDeque<Long>>()
            @Synchronized fun take(id: String, now: Long): Boolean {
                val q = seen.getOrPut(id) { ArrayDeque() }
                while (q.isNotEmpty() && now - q.first() >= windowMs) q.removeFirst()
                if (q.size >= limit) return false
                q.addLast(now); return true
            }
        }

        /** The stamp belongs to this reading (same sensor and batch); a stamp for another record is not sent. */
        fun stampFits(stamp: JSONObject?, s: Signed): Boolean = stamp != null && runCatching {
            val p = JSONObject(stamp.getString("payload"))
            p.optString("sensor_id") == s.sensorId && p.optString("batch_hash") == s.batchHash
        }.getOrDefault(false)

        /** The commit body: the board's fields and signature as signed, plus the relayer stamp. */
        fun body(s: Signed, gateway: String?, heardAt: JSONObject?): String =
            JSONObject(SensorWire.commitBody(SensorReadingBatch(s.sensorId, s.owner, s.batchHash, s.count, s.sensorType),
                s.sigHex, s.seq, s.prevHead)).apply {
                if (!gateway.isNullOrEmpty()) put("gateway_account", gateway)
                heardAt?.let { put("heard_at", it) }
            }.toString()

        /** A mesh board's port-256 reading in [Signed] form; null when unsigned. */
        fun fromMesh(r: MeshProto.HoneReading): Signed? {
            val sig = r.sig ?: return null
            return Signed(r.sensorId, r.owner, r.batchHash, r.count, r.sensorType, sig.joinToString("") { "%02x".format(it) })
        }
    }

    private val rate = Pure.Rate()
    // ponytail: in-memory de-dup (mesh repeats arrive within seconds); the chain also counts a batch once.
    private val seen = LinkedHashSet<String>()
    private val keys = RelayGuard.KeyCache()
    private val lastOffer = HashMap<String, Long>()

    /** A board was just enrolled, or announced itself after a silence: look its key up again on the next drain
     *  instead of waiting out the back-off. [prefix]: a sensor id, or "flipper-<devId>-" for all of a Flipper's. */
    fun fresh(ctx: Context, prefix: String) {
        keys.forget(prefix)
        runCatching { drain(ctx) }
    }

    private fun heldFile(ctx: Context) = File(File(ctx.filesDir, "hone-node").apply { mkdirs() }, "board_held.jsonl")

    /** A reading heard from a board: stamped now (where and when this phone heard it), then verified and queued. */
    fun offer(ctx: Context, s: Signed, transport: String, rssi: Int? = null, receivedAtMs: Long = System.currentTimeMillis(),
              heardAt: JSONObject? = null) {
        synchronized(seen) {
            if (!seen.add("${s.sensorId}/${s.batchHash}")) return
            while (seen.size > 4096) seen.remove(seen.first())
        }
        val back = synchronized(lastOffer) { lastOffer.put(s.sensorId, receivedAtMs).let { it != null && receivedAtMs - it > FRESH_AFTER_MS } }
        if (back) keys.forget(s.sensorId)
        // [heardAt]: a stamp made when the reading was heard (the Flipper relay parks frames whose key is not known yet).
        val stamp = heardAt?.takeIf { Pure.stampFits(it, s) } ?: runCatching { HeardAt.stamp(ctx, s.sensorId, s.batchHash, s.seq, rssi, transport, receivedAtMs) }.getOrNull()
        val body = Pure.body(s, network.hone.app.telemetry.Telemetry.account(ctx), stamp)
        val item = JSONObject().put("signed", JSONObject().put("sensor_id", s.sensorId).put("owner", s.owner)
            .put("batch_hash", s.batchHash).put("count", s.count).put("type", s.sensorType)
            .put("sig", s.sigHex).put("seq", s.seq).put("prev_head", s.prevHead)).put("body", body).put("t", receivedAtMs).toString()
        synchronized(this) { heldFile(ctx).appendText(item + "\n") }
        runCatching { drain(ctx) }
    }

    /** Held readings whose key is known and whose board is within its rate go to CommitQueue. Call from the service loop.
     *  No drop for the owner's own boards or boards whose key is verified on chain (only the 5 MB storage guard);
     *  unknown third-party sensors are capped per sensor and in total, and key lookups are capped per run, so made-up
     *  sensor ids on the mesh cannot push genuine readings out. */
    @Synchronized
    fun drain(ctx: Context, lookup: (String) -> Key? = ::chainKey) {
        val f = heldFile(ctx)
        val lines = runCatching { f.readLines().filter { it.isNotBlank() } }.getOrDefault(emptyList())
        if (lines.isEmpty()) return
        val me = network.hone.app.telemetry.Telemetry.account(ctx)
        val keep = ArrayList<Pair<String, Signed>>()
        val now = System.currentTimeMillis()
        val known = HashMap<String, Key?>()
        val refetched = HashSet<String>()
        var budget = LOOKUPS_PER_RUN
        fun key(id: String, again: Boolean = false): Key? {
            if (!again) { if (id in known) return known[id]; keys.get(id)?.let { return Key(it.first, it.second).also { k -> known[id] = k } } }
            if (budget <= 0) return null                                       // next run; not remembered
            budget--
            return lookup(id).also { known[id] = it }
        }
        for (l in lines) {
            val j = runCatching { JSONObject(l) }.getOrNull() ?: continue
            val g = j.getJSONObject("signed")
            val s = Signed(g.getString("sensor_id"), g.getString("owner"), g.getString("batch_hash"), g.getLong("count"),
                g.getString("type"), g.getString("sig"),
                if (g.has("seq")) g.getLong("seq") else null, g.optString("prev_head").ifEmpty { null })
            var v = Pure.verdict(s, key(s.sensorId))
            if (v == Pure.Verdict.RECORD_ONLY && known[s.sensorId] != null && refetched.add(s.sensorId)) {
                keys.forget(s.sensorId)                                        // key rotated? ask once before deciding
                v = Pure.verdict(s, key(s.sensorId, again = true))
            }
            when (v) {
                Pure.Verdict.HOLD -> keep += l to s
                Pure.Verdict.RECORD_ONLY -> Log.i(TAG, "${s.sensorId} ${s.batchHash.take(12)}: not verified, record only")
                Pure.Verdict.SUBMIT ->
                    if (rate.take(s.sensorId, now)) CommitQueue.add(ctx, "/api/sensor/commit", j.getString("body")).also { RelayStats.add(ctx, "board") }
                    else keep += l to s
            }
        }
        val verified = { s: Signed -> known[s.sensorId]?.let { it.pubkey.length == 64 && it.owner == s.owner } == true }
        val dropped = RelayGuard.capUnprotected(keep, { it.second.sensorId }, { (_, s) -> s.owner == me || verified(s) },
            HELD_PER_UNKNOWN_SENSOR, HELD_UNKNOWN_TOTAL)
        if (dropped > 0) { Log.w(TAG, "held: dropped $dropped oldest from unknown sensors"); RelayStats.add(ctx, "board_dropped", dropped) }
        // Storage guard last; unknown sensors' readings go first.
        val ordered = keep.filterNot { (_, s) -> s.owner == me || verified(s) }.map { it.first } +
            keep.filter { (_, s) -> s.owner == me || verified(s) }.map { it.first }
        val trimmed = CommitQueue.Pure.trim(ordered, HELD_CAP_BYTES)
        if (trimmed.size < ordered.size) {
            Log.w(TAG, "held over ${HELD_CAP_BYTES / 1_048_576} MB: dropped the ${ordered.size - trimmed.size} oldest")
            RelayStats.add(ctx, "board_dropped", ordered.size - trimmed.size)
        }
        val tmp = File(f.parentFile, f.name + ".tmp")
        tmp.writeText(if (trimmed.isEmpty()) "" else trimmed.joinToString("\n", postfix = "\n"))
        tmp.renameTo(f)
    }

    /** GET /api/sensor/:id: the enrolled device key and owner. Found keys cached 6 h; a sensor without one backs off
     *  10 min doubling to 6 h; no node answering retries after 2 min. null = no answer (or backing off). */
    private fun chainKey(sensorId: String): Key? {
        keys.get(sensorId)?.let { return Key(it.first, it.second) }
        if (!keys.due(sensorId)) return null
        val (code, body) = ChainHttp.getWithCode("/api/sensor/" + java.net.URLEncoder.encode(sensorId, "UTF-8"))
            ?: run { keys.missing(sensorId, offline = true); return null }
        if (code >= 500 || code == 429) { keys.missing(sensorId, offline = true); return null }
        val j = if (code in 200..299) runCatching { JSONObject(body ?: "") }.getOrNull() else null
        val k = Key(j?.optString("device_pubkey", "").orEmpty(), j?.optString("owner", "").orEmpty())
        if (k.pubkey.length == 64 && k.owner.isNotEmpty()) keys.found(sensorId, k.pubkey, k.owner) else keys.missing(sensorId, offline = false)
        return k
    }
}
