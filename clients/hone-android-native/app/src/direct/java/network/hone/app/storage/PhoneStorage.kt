package network.hone.app.storage

import android.content.Context
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.work.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import network.hone.app.data.ChainHttp
import network.hone.app.data.LiveChain
import network.hone.app.service.AppOff
import network.hone.app.sightings.RoleKeys
import network.hone.app.telemetry.Canonical
import network.hone.app.telemetry.Telemetry
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

/**
 * Chain history kept on this phone (Josh, 16 Dec 2026), direct build only. Off until the owner turns it on.
 * The chain decides which hours of history this phone holds and, about once an hour, asks for one random 1 KB
 * piece; only a right answer earns (hone-node storage_useful.rs). Free space earns nothing. A phone cannot be
 * dialled, so it pushes pieces a server is missing. Runs only on the charger, on Wi-Fi unless the owner allows
 * mobile data, and never when the phone is short of space. Pays the account in hone-node/witness_account.
 */
object PhoneStorage {
    const val DEFAULT_GB = 10
    val CAPS_GB = listOf(1, 5, 10, 20)
    /** Always left free for the owner, whatever the cap says. */
    const val KEEP_FREE = 3_000_000_000L
    private const val WORK = "hone-storage"
    private const val MAX_FETCH = 60      // about 14 MB a run
    private const val MAX_PUSH = 4
    private const val CHUNK = 1024

    /** Byte-exact twin of the node's rule; tests/vectors/storage_proof.json pins both. */
    object Pure {
        fun sha(vararg parts: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").run { parts.forEach { update(it) }; digest() }
        fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

        /** Epoch lines end in '\n'; a chunk is up to 1 KB and never spans two lines. */
        fun chunks(seg: ByteArray): List<ByteArray> {
            val out = ArrayList<ByteArray>()
            var start = 0
            for (i in seg.indices) if (seg[i] == '\n'.code.toByte() || i == seg.size - 1 || i - start == CHUNK - 1) {
                out += seg.copyOfRange(start, i + 1); start = i + 1
            }
            return out
        }

        private fun levels(seg: ByteArray): List<List<ByteArray>> {
            var cur = chunks(seg).mapIndexed { i, c ->
                sha("leaf:".toByteArray(), java.nio.ByteBuffer.allocate(8).putLong(i.toLong()).array(), "=".toByteArray(), c) }
            val all = arrayListOf(cur)
            while (cur.size > 1) {
                cur = cur.chunked(2).map { sha("node:".toByteArray(), it[0], it.last()) }
                all += cur
            }
            return all
        }

        fun root(seg: ByteArray): String = if (seg.isEmpty()) "" else hex(levels(seg).last()[0])

        fun path(seg: ByteArray, index: Int): List<String> {
            var i = index
            return levels(seg).dropLast(1).map { l -> hex(l.getOrElse(i xor 1) { _ -> l[i] }).also { i /= 2 } }
        }

        fun receiptLine(r: JSONObject) = "${r.getString("server")},${r.getString("requester")},${r.getLong("window")},${r.getLong("bytes")},${r.getString("sig")}"

        /** The STORAGE_PROOF signing message (tx.rs canonical_signing_message). */
        fun message(chainId: String, node: String, window: Long, cap: Long, segment: Long, index: Long,
                    chunkB64: String, path: List<String>, receipts: List<JSONObject>): String {
            val data = hex(sha("$chunkB64|${path.joinToString(",")}|${receipts.joinToString(";") { receiptLine(it) }}".toByteArray()))
            return "{\"chain_id\":${Canonical.encode(chainId)},\"type\":\"STORAGE_PROOF\",\"node_id\":${Canonical.encode(node)}," +
                "\"window\":$window,\"cap_bytes\":$cap,\"segment\":$segment,\"index\":$index,\"data\":\"$data\",\"signed_by\":${Canonical.encode(node)}}"
        }

        /** Room for one more piece: inside the owner's cap, and leaving the phone [KEEP_FREE]. */
        fun fits(used: Long, piece: Long, cap: Long, free: Long) = used + piece <= cap && free - piece >= KEEP_FREE
    }

    private fun p(c: Context) = c.getSharedPreferences("hone_storage", Context.MODE_PRIVATE)
    fun on(c: Context) = p(c).getBoolean("on", false)
    fun mobile(c: Context) = p(c).getBoolean("mobile", false)
    fun capGb(c: Context) = p(c).getInt("cap_gb", DEFAULT_GB)
    fun status(c: Context): String = p(c).getString("status", "") ?: ""
    private fun say(c: Context, s: String) = p(c).edit().putString("status", s).apply()
    private fun dir(c: Context) = File(c.filesDir, "chain-history").apply { mkdirs() }
    private fun pieces(c: Context) = dir(c).listFiles { f -> f.name.endsWith(".jsonl") }.orEmpty().toList()
    fun usedBytes(c: Context) = pieces(c).sumOf { it.length() }
    fun owner(c: Context) = runCatching { File(c.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("")

    fun set(c: Context, on: Boolean = on(c), mobile: Boolean = mobile(c), capGb: Int = capGb(c)) {
        p(c).edit().putBoolean("on", on).putBoolean("mobile", mobile).putInt("cap_gb", capGb).apply()
        schedule(c)
    }

    fun schedule(c: Context) {
        val wm = WorkManager.getInstance(c)
        if (!on(c)) {
            wm.cancelUniqueWork(WORK)
            // Tell the chain when there is a network, then give the space back.
            if (p(c).getBoolean("joined", false) || pieces(c).isNotEmpty()) wm.enqueueUniqueWork("$WORK-leave", ExistingWorkPolicy.REPLACE,
                OneTimeWorkRequestBuilder<StorageWorker>().setConstraints(
                    Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()).build())
            return
        }
        wm.cancelUniqueWork("$WORK-leave")
        wm.enqueueUniquePeriodicWork(WORK, ExistingPeriodicWorkPolicy.UPDATE,
            PeriodicWorkRequestBuilder<StorageWorker>(20, TimeUnit.MINUTES).setConstraints(Constraints.Builder()
                .setRequiresCharging(true).setRequiresStorageNotLow(true)
                .setRequiredNetworkType(if (mobile(c)) NetworkType.CONNECTED else NetworkType.UNMETERED).build()).build())
    }

    private fun submit(c: Context, node: String, window: Long, cap: Long, segment: Long = 0, index: Long = 0,
                       chunkB64: String = "", path: List<String> = emptyList(), receipts: List<JSONObject> = emptyList()): String? {
        val msg = Pure.message(LiveChain.CHAIN_ID, node, window, cap, segment, index, chunkB64, path, receipts)
        val sig = Pure.hex(Canonical.sign(RoleKeys.seatSeed(c), msg))
        val body = JSONObject().put("node_id", node).put("window", window).put("cap_bytes", cap).put("segment", segment)
            .put("index", index).put("chunk_b64", chunkB64).put("path", JSONArray(path)).put("receipts", JSONArray(receipts))
            .put("signed_by", node).put("signature", sig)
        val (code, text) = ChainHttp.postJson("/api/storage/proof", body.toString()) ?: return "no HONE node reachable"
        val o = runCatching { JSONObject(text) }.getOrNull() ?: return "HTTP $code"
        return if (o.optBoolean("accepted")) null else o.optString("error", "refused")
    }

    /** One pass: join, fetch assigned pieces, answer the challenge, hand over what a server is missing. */
    @Synchronized
    fun sync(c: Context, stopped: () -> Boolean = { false }) {
        val owner = owner(c)
        if (owner.isEmpty()) return say(c, "Set this phone's HONE account first")
        val node = "$owner@${Pure.hex(RoleKeys.devicePub(c))}"
        val info = ChainHttp.get("/api/storage/useful/$node")?.let { runCatching { JSONObject(it) }.getOrNull() }
        if (!on(c)) {
            if (info != null && !info.isNull("enrolled_cap_bytes")) submit(c, node, info.getLong("window"), 0)
            pieces(c).forEach { it.delete() }
            p(c).edit().putBoolean("joined", false).remove("receipts").apply()
            return say(c, "")
        }
        if (info == null || !info.optBoolean("active")) return say(c, "Waiting: the network has not switched this on yet")
        if (info.optLong("stake") < info.optLong("min_stake"))
            return say(c, "Needs ${info.optLong("min_stake") / 10_000_000_000L} HONE set aside for storage on this phone")
        val window = info.getLong("window")
        val cap = capGb(c) * 1_000_000_000L
        if (info.isNull("enrolled_cap_bytes")) {
            val err = submit(c, node, window, cap)
            if (err == null) p(c).edit().putBoolean("joined", true).apply()
            return say(c, if (err == null) "Joined. Pieces arrive within the hour" else "Could not join: $err")
        }

        // Pieces: drop what is no longer ours, fetch what is, newest first.
        val mine = info.getJSONArray("segments").let { a -> (0 until a.length()).map { a.getJSONObject(it) } }
        val want = mine.associateBy { "%010d.jsonl".format(it.getLong("seg")) }
        pieces(c).filter { it.name !in want }.forEach { it.delete() }
        var used = usedBytes(c)
        var fetched = 0
        for ((name, s) in want) {
            val f = File(dir(c), name)
            if (f.exists()) continue
            if (stopped() || fetched >= MAX_FETCH || !Pure.fits(used, s.getLong("bytes"), cap, dir(c).usableSpace)) break
            fetched++
            val b = fetch(s) ?: continue
            val tmp = File(dir(c), "$name.part"); tmp.writeBytes(b); tmp.renameTo(f)
            used += b.size
        }

        val ch = info.optJSONObject("challenge")
        var err: String? = null
        if (ch != null && !info.optBoolean("passed") && info.optLong("epochs_left") > 5) {
            val b = File(dir(c), "%010d.jsonl".format(ch.getLong("segment"))).takeIf { it.exists() }?.readBytes()
            val i = ch.getLong("index").toInt()
            if (b == null) err = "asked for a piece this phone does not have yet"
            else if (Pure.root(b) != ch.getString("root")) {   // damaged on disk: fetch it again next time
                File(dir(c), "%010d.jsonl".format(ch.getLong("segment"))).delete(); err = "a piece was damaged and is being replaced"
            } else err = submit(c, node, window, cap, ch.getLong("segment"), i.toLong(),
                java.util.Base64.getEncoder().encodeToString(Pure.chunks(b)[i]), Pure.path(b, i), receipts(c).filter { it.getLong("window") == window - 1 }.take(16))
            if (err == null) p(c).edit().putLong("last_ok", System.currentTimeMillis()).apply()
        }

        val wanted = info.optJSONArray("wanted") ?: JSONArray()
        (0 until wanted.length()).map { wanted.getLong(it) }.map { it to File(dir(c), "%010d.jsonl".format(it)) }
            .filter { it.second.exists() }.take(MAX_PUSH).forEach { (seg, f) ->
                if (stopped()) return@forEach
                val r = ChainHttp.postJson("/api/storage/segment/$seg?from=$node", f.readText()) ?: return@forEach
                runCatching { JSONObject(r.second).optJSONObject("receipt") }.getOrNull()?.let { keep(c, it, window) }
            }
        say(c, err?.let { "Not answered: $it" } ?: "Holding ${pieces(c).size} of ${mine.size} pieces, ${used / 1_000_000} MB")
    }

    private fun fetch(s: JSONObject): ByteArray? = ChainHttp.get("/api/storage/segment/${s.getLong("seg")}")?.toByteArray()
        ?.takeIf { it.size.toLong() == s.getLong("bytes") && Pure.root(it) == s.getString("root") }

    private fun receipts(c: Context): List<JSONObject> = runCatching {
        JSONArray(p(c).getString("receipts", "[]")).let { a -> (0 until a.length()).map { a.getJSONObject(it) } } }.getOrDefault(emptyList())
    /** A receipt carries a running total, so the newest replaces the older one from the same server and hour. */
    private fun keep(c: Context, r: JSONObject, window: Long) {
        val rest = receipts(c).filter { it.getLong("window") >= window - 1 &&
            !(it.getString("requester") == r.getString("requester") && it.getLong("window") == r.getLong("window")) }
        p(c).edit().putString("receipts", JSONArray(rest + r).toString()).apply()
    }
}

class StorageWorker(ctx: Context, params: WorkerParameters) : CoroutineWorker(ctx, params) {
    override suspend fun doWork(): Result {
        // "Turn app off" means off; the leave run still goes, it only frees space.
        if (AppOff.isOff(applicationContext) && PhoneStorage.on(applicationContext)) return Result.success()
        withContext(Dispatchers.IO) {
            runCatching { PhoneStorage.sync(applicationContext) { isStopped } }
                .onFailure { Telemetry.error(applicationContext, "worker storage", it) }
        }
        return Result.success()
    }
}

/** The Settings section for phone storage (direct builds only). */
@Composable
fun ColumnScope.StorageSettings() {
    val ctx = LocalContext.current
    var on by remember { mutableStateOf(PhoneStorage.on(ctx)) }
    var mobile by remember { mutableStateOf(PhoneStorage.mobile(ctx)) }
    var cap by remember { mutableIntStateOf(PhoneStorage.capGb(ctx)) }
    val owner = remember { PhoneStorage.owner(ctx) }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Keep chain history on this phone", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
        Switch(on, { on = it; PhoneStorage.set(ctx, on = it) }, enabled = owner.isNotEmpty() || on)
    }
    Text(if (owner.isEmpty()) "Set this phone's HONE account first."
        else "Earns for @$owner when the phone proves it still has its pieces. Empty space earns nothing. Runs on the charger only.",
        style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
    if (!on) return
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        PhoneStorage.CAPS_GB.forEach { g -> FilterChip(cap == g, { cap = g; PhoneStorage.set(ctx, capGb = g) }, label = { Text("$g GB") }) }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Also use mobile data", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
        Switch(mobile, { mobile = it; PhoneStorage.set(ctx, mobile = it) })
    }
    PhoneStorage.status(ctx).takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = HoneTextFaint) }
}
