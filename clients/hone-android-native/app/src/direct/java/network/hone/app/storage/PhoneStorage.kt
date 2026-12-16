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
    private const val MAX_FETCH = 60            // pieces a run, about 14 MB
    private const val RUN_BYTES = 40_000_000L   // and never more than this, whatever a server says
    private const val MAX_PIECE = 8_000_000L
    private const val RUN_MS = 8 * 60_000L      // WorkManager ends a run at 10 minutes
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

        fun seenLine(r: JSONObject) = "${r.getString("observer")},${r.getString("node")},${r.getLong("window")},${r.getString("tag")},${r.getString("sig")}"

        private fun hexOf(s: String, n: Int) = s.takeIf { it.length == n && it.all { c -> c in '0'..'9' || c in 'a'..'f' } }
        /** A server's word about which connection it saw, rebuilt from checked fields, or null: a bad one must never spoil a proof. */
        fun seen(r: JSONObject?, node: String, window: Long): JSONObject? = runCatching {
            JSONObject().put("observer", r!!.getString("observer")).put("node", node).put("window", window)
                .put("tag", hexOf(r.getString("tag"), 32)!!).put("sig", hexOf(r.getString("sig"), 128)!!)
                .takeIf { r.getString("node") == node && r.getLong("window") == window }
        }.getOrNull()

        /** Oldest pieces to delete so that the rest fit the cap and [KEEP_FREE] stays free. Names sort by age. */
        fun evict(held: List<Pair<String, Long>>, cap: Long, free: Long): List<String> {
            var over = maxOf(held.sumOf { it.second } - cap, KEEP_FREE - free)
            return held.sortedBy { it.first }.takeWhile { (over > 0).also { _ -> over -= it.second } }.map { it.first }
        }

        /** The STORAGE_PROOF signing message (tx.rs canonical_signing_message). */
        fun message(chainId: String, node: String, window: Long, cap: Long, segment: Long, index: Long,
                    chunkB64: String, path: List<String>, seen: List<JSONObject>, epoch: Long): String {
            val data = hex(sha("$chunkB64|${path.joinToString(",")}|${seen.joinToString(";") { seenLine(it) }}".toByteArray()))
            return "{\"chain_id\":${Canonical.encode(chainId)},\"type\":\"STORAGE_PROOF\",\"node_id\":${Canonical.encode(node)}," +
                "\"window\":$window,\"cap_bytes\":$cap,\"segment\":$segment,\"index\":$index,\"data\":\"$data\",\"epoch\":$epoch,\"signed_by\":${Canonical.encode(node)}}"
        }

        /** Room for one more piece: inside the owner's cap, and leaving the phone [KEEP_FREE]. */
        fun fits(used: Long, piece: Long, cap: Long, free: Long) = used + piece <= cap && free - piece >= KEEP_FREE
    }

    private fun p(c: Context) = c.getSharedPreferences("hone_storage", Context.MODE_PRIVATE)
    fun on(c: Context) = p(c).getBoolean("on", false)
    fun mobile(c: Context) = p(c).getBoolean("mobile", false)
    fun capGb(c: Context) = p(c).getInt("cap_gb", DEFAULT_GB)
    /** The seat this phone joined with: it stays the same until that seat has left, even if the account changes. */
    private fun joined(c: Context) = p(c).getString("node", "") ?: ""
    fun status(c: Context): String = p(c).getString("status", "") ?: ""
    private fun say(c: Context, s: String) = p(c).edit().putString("status", s).apply()
    private fun dir(c: Context) = File(c.filesDir, "chain-history").apply { mkdirs() }
    private fun pieces(c: Context) = dir(c).listFiles { f -> f.name.endsWith(".jsonl") || f.name.endsWith(".part") }.orEmpty().toList()
    fun usedBytes(c: Context) = pieces(c).sumOf { it.length() }
    fun owner(c: Context) = runCatching { File(c.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("")

    fun set(c: Context, on: Boolean = on(c), mobile: Boolean = mobile(c), capGb: Int = capGb(c)) {
        p(c).edit().putBoolean("on", on).putBoolean("mobile", mobile).putInt("cap_gb", capGb).apply()
        if (on) kotlin.concurrent.thread { runCatching { trim(c) } }   // a lower cap gives space back now, not at the next charge
        schedule(c)
    }

    fun schedule(c: Context) {
        val wm = WorkManager.getInstance(c)
        if (!on(c)) {
            wm.cancelUniqueWork(WORK)
            // Tell the chain when there is a network, then give the space back.
            if (joined(c).isNotEmpty() || pieces(c).isNotEmpty()) wm.enqueueUniqueWork("$WORK-leave", ExistingWorkPolicy.REPLACE,
                OneTimeWorkRequestBuilder<StorageWorker>().setConstraints(
                    Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()).build())
            return
        }
        wm.cancelUniqueWork("$WORK-leave")
        wm.enqueueUniquePeriodicWork(WORK, ExistingPeriodicWorkPolicy.UPDATE,
            PeriodicWorkRequestBuilder<StorageWorker>(20, TimeUnit.MINUTES).setConstraints(Constraints.Builder()
                // Not "storage not low": that is when this must run, to give space back.
                .setRequiresCharging(true)
                .setRequiredNetworkType(if (mobile(c)) NetworkType.CONNECTED else NetworkType.UNMETERED).build()).build())
    }

    private class Ask(val c: Context, val node: String, val window: Long, val epoch: Long, val seen: List<JSONObject>)

    private fun submit(a: Ask, cap: Long, segment: Long = 0, index: Long = 0,
                       chunkB64: String = "", path: List<String> = emptyList()): String? {
        val msg = Pure.message(LiveChain.CHAIN_ID, a.node, a.window, cap, segment, index, chunkB64, path, a.seen, a.epoch)
        val sig = Pure.hex(Canonical.sign(RoleKeys.seatSeed(a.c), msg))
        val body = JSONObject().put("node_id", a.node).put("window", a.window).put("cap_bytes", cap).put("segment", segment)
            .put("index", index).put("chunk_b64", chunkB64).put("path", JSONArray(path))
            .put("seen", JSONArray(a.seen)).put("epoch", a.epoch).put("signed_by", a.node).put("signature", sig)
        val (code, text) = ChainHttp.postJson("/api/storage/proof", body.toString()) ?: return "no HONE node reachable"
        val o = runCatching { JSONObject(text) }.getOrNull() ?: return "HTTP $code"
        return if (o.optBoolean("accepted")) null else o.optString("error", "refused")
    }

    /** What the chain says about this seat, or null when no node could be reached. */
    private fun ask(c: Context, node: String): Pair<JSONObject, Ask>? = runCatching {
        val i = JSONObject(String(get("/api/storage/useful/$node", MAX_PIECE, 60_000)!!))
        val w = i.getLong("window")
        i to Ask(c, node, w, i.getLong("epoch"), listOfNotNull(Pure.seen(i.optJSONObject("seen"), node, w)))
    }.getOrNull()

    /** Tell the chain this phone stopped. True when there is nothing left to tell. */
    private fun leave(c: Context, node: String): Boolean {
        if (node.isEmpty()) return true
        val (info, a) = ask(c, node) ?: return false
        if (!info.isNull("enrolled_cap_bytes") && submit(a, 0) != null) return false
        p(c).edit().remove("node").apply()
        return true
    }

    private fun trim(c: Context) {
        val held = pieces(c).map { it.name to it.length() }
        Pure.evict(held, capGb(c) * 1_000_000_000L, dir(c).usableSpace).forEach { File(dir(c), it).delete() }
    }

    /** One pass: give back space, join, answer the challenge, fetch assigned pieces, hand over what a server is
     *  missing. Returns false when it should be tried again soon. */
    @Synchronized
    fun sync(c: Context, stopped: () -> Boolean = { false }): Boolean {
        if (!on(c)) {   // first, so that nothing below can stop the space being given back
            pieces(c).forEach { it.delete() }
            say(c, "")
            return leave(c, joined(c))
        }
        dir(c).listFiles { f -> f.name.endsWith(".part") }.orEmpty().forEach { it.delete() }
        trim(c)
        val owner = owner(c)
        if (owner.isEmpty()) { say(c, "Set this phone's HONE account first"); return true }
        val node = "$owner@${Pure.hex(RoleKeys.devicePub(c))}"
        val old = joined(c)
        if (old.isNotEmpty() && old != node && !leave(c, old)) { say(c, "Moving to the new account: no HONE node reachable"); return true }
        val (info, a) = ask(c, node) ?: run { say(c, "No HONE node reachable, trying again later"); return true }
        if (!info.optBoolean("active")) { say(c, "Waiting: the network has not switched this on yet"); return true }
        if (info.optLong("stake") < info.optLong("min_stake")) {
            say(c, "Needs ${info.optLong("min_stake") / 10_000_000_000L} HONE set aside for storage on this phone"); return true }
        val cap = capGb(c) * 1_000_000_000L
        if (info.isNull("enrolled_cap_bytes")) {
            p(c).edit().putString("node", node).apply()   // before sending: a lost answer must not hide a joined seat
            val err = submit(a, cap)
            say(c, if (err == null) "Joined. Keep the phone charging for a few hours so it can pass its first check" else "Could not join: $err")
            return true
        }
        p(c).edit().putString("node", node).apply()

        // Null means the server cannot say right now; only a real list may delete anything.
        val mine = info.optJSONArray("segments")?.let { l -> (0 until l.length()).map { l.getJSONObject(it) } }
        val end = System.currentTimeMillis() + RUN_MS
        val stop = { stopped() || System.currentTimeMillis() > end }
        var budget = RUN_BYTES
        fun fetch(s: JSONObject): Boolean {
            val size = s.getLong("bytes")
            if (size > MAX_PIECE || size > budget || !Pure.fits(usedBytes(c), size, cap, dir(c).usableSpace)) return false
            budget -= size
            val b = get("/api/storage/segment/${s.getLong("seg")}", size, 60_000) ?: return false
            if (b.size.toLong() != size || Pure.root(b) != s.getString("root")) return false
            val tmp = File(dir(c), name(s.getLong("seg")) + ".part")
            tmp.writeBytes(b)
            return tmp.renameTo(file(c, s.getLong("seg")))
        }

        // The challenge first: it has a deadline, the rest does not.
        val ch = info.optJSONObject("challenge")
        var err: String? = null
        if (ch != null && !info.optBoolean("passed") && info.optLong("epochs_left") > 5 && !stop()) {
            val seg = ch.getLong("segment"); val i = ch.getInt("index")
            var b = file(c, seg).takeIf { it.exists() }?.readBytes()
            if (b != null && Pure.root(b) != ch.getString("root")) { file(c, seg).delete(); b = null }   // damaged
            if (b == null && mine?.firstOrNull { it.getLong("seg") == seg }?.let { fetch(it) } == true) b = file(c, seg).readBytes()
            val chunks = b?.let { Pure.chunks(it) }
            err = if (chunks == null || i !in chunks.indices) "asked for a piece this phone does not have"
                else if (stop()) "stopped"
                else submit(a, cap, seg, i.toLong(), java.util.Base64.getEncoder().encodeToString(chunks[i]), Pure.path(b!!, i))
            if (err == null) p(c).edit().putLong("last_ok", System.currentTimeMillis()).apply()
        }

        // Not asked anything: check in once a day, or the chain forgets which connection this phone is on.
        if ((ch == null || info.optBoolean("passed")) && !info.optBoolean("noted", true) && !info.isNull("seen") && !stop()) submit(a, cap)

        if (mine != null) {
            val want = mine.map { name(it.getLong("seg")) }.toSet()
            pieces(c).filter { it.name !in want }.forEach { it.delete() }
            // Newest first, and the older ones in a random order, so pieces no server has cannot block the rest.
            val missing = mine.filter { !file(c, it.getLong("seg")).exists() }
            for (s in missing.take(MAX_FETCH / 2) + missing.drop(MAX_FETCH / 2).shuffled().take(MAX_FETCH / 2)) { if (stop()) break; fetch(s) }
        }

        val wanted = info.optJSONArray("wanted") ?: JSONArray()
        (0 until wanted.length()).map { wanted.getLong(it) }.filter { file(c, it).exists() }.take(MAX_PUSH).forEach { seg ->
            if (stop()) return@forEach
            ChainHttp.postJson("/api/storage/segment/$seg", file(c, seg).readText())
        }
        val held = "Holding ${pieces(c).size} of ${mine?.size ?: "?"} pieces, ${usedBytes(c) / 1_000_000} MB"
        val last = p(c).getLong("last_ok", 0).takeIf { it > 0 }?.let {
            ". Last check passed " + java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.SHORT, java.text.DateFormat.SHORT).format(it) } ?: ". No check passed yet"
        say(c, (err?.let { "Not answered: $it. " } ?: "") + held + last)
        return true
    }

    private fun name(seg: Long) = "%010d.jsonl".format(java.util.Locale.ROOT, seg)
    private fun file(c: Context, seg: Long) = File(dir(c), name(seg))

    /** GET with a hard limit on size and total time: the shared helper trusts the server on both. */
    private fun get(path: String, max: Long, ms: Long): ByteArray? = runCatching {
        val end = System.currentTimeMillis() + ms
        val h = java.net.URL(ChainHttp.NODES.first() + path).openConnection() as java.net.HttpURLConnection
        h.connectTimeout = 5_000; h.readTimeout = 10_000
        try {
            if (h.responseCode != 200) return@runCatching null
            val out = java.io.ByteArrayOutputStream(); val buf = ByteArray(16_384)
            h.inputStream.use { while (true) {
                val n = it.read(buf); if (n < 0) break
                out.write(buf, 0, n)
                if (out.size() > max || System.currentTimeMillis() > end) return@runCatching null
            } }
            out.toByteArray()
        } finally { h.disconnect() }
    }.getOrNull()

}

class StorageWorker(ctx: Context, params: WorkerParameters) : CoroutineWorker(ctx, params) {
    override suspend fun doWork(): Result {
        val c = applicationContext
        // "Turn app off" means off, also in the middle of a run; the leave run still goes, it only frees space.
        if (AppOff.isOff(c) && PhoneStorage.on(c)) return Result.success()
        val leaving = !PhoneStorage.on(c)
        val net = c.getSystemService(android.net.ConnectivityManager::class.java)
        val stop = { isStopped || leaving == PhoneStorage.on(c) || (!leaving && (AppOff.isOff(c) || (net.isActiveNetworkMetered && !PhoneStorage.mobile(c)))) }
        val done = withContext(Dispatchers.IO) {
            runCatching { PhoneStorage.sync(c, stop) }.onFailure { Telemetry.error(c, "worker storage", it) }.getOrDefault(!leaving)
        }
        return if (done) Result.success() else Result.retry()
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
        else "Earns for @$owner when the phone proves it still has its pieces. Empty space earns nothing. Phones on the same internet connection count as one copy. Runs on the charger only. Switching off before the first check has passed means waiting two days to join again.",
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
