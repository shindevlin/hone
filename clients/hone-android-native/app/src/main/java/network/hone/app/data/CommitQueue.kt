package network.hone.app.data

import android.content.Context
import android.os.Build
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest

/**
 * Durable FIFO of signed chain posts (path + JSON body) for readings this phone makes itself
 * (Meshtastic radio, app-health heartbeat). Nothing is dropped for being offline:
 *  - files/hone-node/commit_queue.jsonl, one {"path","body","t"} per line, append-only;
 *  - capped at [CAP_BYTES]; only past the cap is the oldest line dropped, and that is logged;
 *  - offline, 5xx and 429 keep the item and back off (1 min doubling to 15 min);
 *  - any other 4xx is permanent: moved to commit_rejected.jsonl with the answer, never retried;
 *  - a commit for a sensor whose device key is not enrolled yet waits in commit_held.jsonl and
 *    goes back to the queue once GET /api/sensor shows the key.
 * [Pure] holds the decisions so they are unit-tested without Android.
 */
object CommitQueue {
    private const val TAG = "HoneQueue"
    const val CAP_BYTES = 50L * 1024 * 1024

    object Pure {
        enum class Verdict { DONE, RETRY, REJECT }

        /**
         * HTTP status (null = no node answered) and answer -> what to do with the item. A batch the chain already
         * holds is done; a node with no peers or mid-rebase refuses with 400 but the item is fine: retry.
         */
        fun verdict(status: Int?, answer: String = ""): Verdict = when {
            status == null -> Verdict.RETRY
            status in 200..299 -> Verdict.DONE
            "already committed" in answer -> Verdict.DONE
            "not connected to network" in answer || "retry shortly" in answer -> Verdict.RETRY
            status == 429 || status >= 500 -> Verdict.RETRY
            else -> Verdict.REJECT
        }

        /** Lines to keep so the total stays within [cap]: the newest that fit. */
        fun trim(lines: List<String>, cap: Long): List<String> {
            var total = 0L
            val keep = ArrayList<String>()
            for (l in lines.asReversed()) {
                total += l.length + 1
                if (total > cap) break
                keep.add(l)
            }
            return keep.asReversed()
        }

        fun backoffMs(failures: Int): Long = (60_000L shl failures.coerceIn(0, 4)).coerceAtMost(15 * 60_000L)
    }

    data class Last(val status: Int?, val error: String, val atMs: Long)

    /** Last post result per sensor id (for the health report). */
    val last = java.util.concurrent.ConcurrentHashMap<String, Last>()
    @Volatile private var failures = 0
    @Volatile private var nextTryMs = 0L
    @Volatile var dropped = 0L
        private set

    private fun dir(ctx: Context) = File(ctx.filesDir, "hone-node").apply { mkdirs() }
    private fun file(ctx: Context) = File(dir(ctx), "commit_queue.jsonl")
    private fun rejectedFile(ctx: Context) = File(dir(ctx), "commit_rejected.jsonl")
    private fun heldFile(ctx: Context) = File(dir(ctx), "commit_held.jsonl")

    private fun item(path: String, body: String) =
        JSONObject().put("path", path).put("body", body).put("t", System.currentTimeMillis()).toString()

    @Synchronized
    fun add(ctx: Context, path: String, body: String) {
        val f = file(ctx)
        f.appendText(item(path, body) + "\n")
        if (f.length() > CAP_BYTES) {
            val lines = f.readLines()
            val keep = Pure.trim(lines, CAP_BYTES)
            dropped += lines.size - keep.size
            Log.w(TAG, "queue over ${CAP_BYTES / 1_048_576} MB: dropped the ${lines.size - keep.size} oldest")
            writeLines(f, keep)
        }
        nextTryMs = 0L
    }

    private fun count(f: File): Int = runCatching { f.useLines { s -> s.count { it.isNotBlank() } } }.getOrDefault(0)
    @Synchronized fun depth(ctx: Context): Int = count(file(ctx))
    @Synchronized fun heldCount(ctx: Context): Int = count(heldFile(ctx))
    @Synchronized fun rejectedCount(ctx: Context): Int = count(rejectedFile(ctx))

    @Synchronized
    fun oldestAgeS(ctx: Context): Long? = runCatching {
        file(ctx).useLines { s -> s.firstOrNull { it.isNotBlank() } }?.let { (System.currentTimeMillis() - JSONObject(it).optLong("t")) / 1000 }
    }.getOrNull()

    /** Network came back: try at once. */
    fun kick() { nextTryMs = 0L }

    /** Posts queued items in order until one must wait. Call from the service loop (IO thread). */
    fun drain(ctx: Context, post: (String, String) -> Pair<Int, String>? = ChainHttp::postJson) {
        runCatching { releaseHeld(ctx) }
        if (System.currentTimeMillis() < nextTryMs) return
        while (true) {
            val line = synchronized(this) { runCatching { file(ctx).useLines { s -> s.firstOrNull { it.isNotBlank() } } }.getOrNull() } ?: break
            val item = runCatching { JSONObject(line) }.getOrNull()
            if (item == null) { pop(ctx, line); continue }
            val body = item.optString("body")
            val sid = runCatching { JSONObject(body).optString("sensor_id") }.getOrDefault("")
            val res = runCatching { post(item.optString("path"), body) }.getOrNull()
            last[sid] = Last(res?.first, if (res == null) "offline" else if (res.first in 200..299) "" else res.second.take(200), System.currentTimeMillis())
            when (Pure.verdict(res?.first, res?.second.orEmpty())) {
                Pure.Verdict.DONE -> { pop(ctx, line); failures = 0 }
                Pure.Verdict.REJECT -> {
                    Log.w(TAG, "$sid refused ${res?.first}: ${res?.second?.take(160)} (kept in commit_rejected.jsonl)")
                    synchronized(this) {
                        rejectedFile(ctx).appendText(item.put("status", res?.first).put("answer", res?.second?.take(400)).toString() + "\n")
                    }
                    pop(ctx, line)
                }
                Pure.Verdict.RETRY -> {
                    failures++
                    nextTryMs = System.currentTimeMillis() + Pure.backoffMs(failures)
                    Log.i(TAG, "$sid not sent (${res?.first ?: "offline"}); retry in ${Pure.backoffMs(failures) / 1000} s")
                    return
                }
            }
        }
    }

    // ponytail: rewrites the file per sent item; fine for hundreds a day, an index file if backlogs reach 10k+.
    @Synchronized
    private fun pop(ctx: Context, line: String) {
        val f = file(ctx)
        val lines = f.readLines().toMutableList()
        val i = lines.indexOf(line)
        if (i >= 0) lines.removeAt(i)
        writeLines(f, lines.filter { it.isNotBlank() })
    }

    private fun writeLines(f: File, lines: List<String>) {
        val tmp = File(f.parentFile, f.name + ".tmp")
        tmp.writeText(if (lines.isEmpty()) "" else lines.joinToString("\n", postfix = "\n"))
        tmp.renameTo(f)
    }

    // ── Signed batches for this phone's own sensors ───────────────────────────────────────────
    // The batch stays on the phone (files/hone-node/batches/<sha256>.json); the chain gets its hash,
    // signed by the sensor's AndroidKeyStore key (never exported).

    private val keyOnChain = java.util.concurrent.ConcurrentHashMap<String, Pair<Long, Boolean>>()

    /** Is [pubkey] the device key enrolled for [sensorId]? null = no node answered. Cached 10 min / 2 min. */
    fun deviceKeyOnChain(sensorId: String, pubkey: String): Boolean? {
        keyOnChain[sensorId]?.let { (t, v) -> if (System.currentTimeMillis() - t < (if (v) 600_000L else 120_000L)) return v }
        val (code, body) = ChainHttp.getWithCode("/api/sensor/" + java.net.URLEncoder.encode(sensorId, "UTF-8")) ?: return null
        if (code >= 500) return null
        val v = code in 200..299 && runCatching { JSONObject(body ?: "").optString("device_pubkey").equals(pubkey, true) }.getOrDefault(false)
        keyOnChain[sensorId] = System.currentTimeMillis() to v
        return v
    }

    fun devicePubkey(sensorId: String): String? =
        if (Build.VERSION.SDK_INT >= 33) runCatching { AndroidSensorKeyStore().getOrCreate(sensorId).publicKeyHex }.getOrNull() else null

    /** Stores [batch], signs its hash with the sensor's device key and queues (or holds) the commit. */
    fun commitBatch(ctx: Context, sensorId: String, owner: String, batch: JSONObject, count: Long,
                    type: String = "sampled", value: Double? = null, transport: String = "internal",
                    observedAtMs: Long = System.currentTimeMillis()): String? {
        if (Build.VERSION.SDK_INT < 33) return null
        val bytes = batch.toString().toByteArray()
        val hash = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
        File(dir(ctx), "batches").apply { mkdirs() }.resolve("$hash.json").writeBytes(bytes)
        val id = AndroidSensorKeyStore().getOrCreate(sensorId)
        val rb = SensorReadingBatch(sensorId, owner, hash, count.coerceAtLeast(1), type, value)
        val sig = id.signer.sign(SensorWire.sensorDataCommit("hone", rb).toByteArray()).joinToString("") { "%02x".format(it) }
        // when, by which device and where (signed by this phone, exact fix encrypted): never left out
        val body = JSONObject(SensorWire.commitBody(rb, sig)).apply {
            HeardAt.stamp(ctx, sensorId, hash, null, null, transport, observedAtMs)?.let { put("heard_at", it) }
        }.toString()
        if (deviceKeyOnChain(sensorId, id.publicKeyHex) == true) add(ctx, "/api/sensor/commit", body)
        else synchronized(this) { heldFile(ctx).appendText(item("/api/sensor/commit", body) + "\n") }
        return hash
    }

    @Volatile private var lastReleaseMs = 0L

    /** Held commits whose sensor now has its device key go to the queue, in order. */
    private fun releaseHeld(ctx: Context) {
        if (System.currentTimeMillis() - lastReleaseMs < 120_000L) return
        lastReleaseMs = System.currentTimeMillis()
        val lines = synchronized(this) { runCatching { heldFile(ctx).readLines().filter { it.isNotBlank() } }.getOrDefault(emptyList()) }
        if (lines.isEmpty()) return
        val ready = HashMap<String, Boolean>()
        val back = lines.filter { l ->
            val sid = runCatching { JSONObject(JSONObject(l).optString("body")).optString("sensor_id") }.getOrDefault("")
            ready.getOrPut(sid) { devicePubkey(sid)?.let { deviceKeyOnChain(sid, it) } == true }
        }
        if (back.isEmpty()) return
        synchronized(this) {
            file(ctx).appendText(back.joinToString("\n", postfix = "\n"))
            writeLines(heldFile(ctx), lines - back.toSet())
        }
        nextTryMs = 0L
        Log.i(TAG, "${back.size} held commits released: sensors now enrolled")
    }
}
