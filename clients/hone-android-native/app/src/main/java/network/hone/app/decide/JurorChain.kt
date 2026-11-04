package network.hone.app.decide

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.PowerManager
import android.util.Log
import network.hone.app.data.ChainHttp
import network.hone.app.data.LiveChain
import org.bouncycastle.crypto.params.Ed25519PrivateKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/**
 * The phone's side of the decide jury on chain (see rust/hone-decide/docs/JURY.md).
 *
 * The phone is a light seat with no ledger, so a full node computes its sample:
 *   GET  /api/decide/work/{node}  -> {"epoch":E,"capacity_in_force":c,"items":[{entry_hash,task,features}]}
 *   GET  /api/decide/due/{node}?epoch=E -> {"due":[{"vote_epoch","entry_hash"}]}
 *   POST /api/decide/commit, POST /api/decide/reveal
 * Votes are cast and sealed by the local hone-decide sidecar; this class signs the
 * DECIDE_COMMIT / DECIDE_REVEAL canonical text with the seat key (hone-node/witness.key,
 * node id "<owner>@<seat pubkey>") and nothing else. No owner key is used or needed.
 *
 * Ineligible (not charging / metered / thermal >= MODERATE): declare capacity 0 with an
 * empty commit (zero root) and cast nothing. A commit is also sent whenever the declared
 * capacity changes, and in every epoch where the phone was sampled.
 */
class JurorChain(private val ctx: Context, private val port: Int, private val cfgModelHash: String) {
    private val tag = "HoneJuror"
    private val dir = File(ctx.filesDir, "hone-decide")
    private val stateFile = File(dir, "chain_state.json")
    private val logFile = File(dir, "juror_log.jsonl")
    private var lastEpoch = -1L
    private var declared = -1L     // capacity_per_100 last committed on chain (-1 = never)
    private var pendingHash = ""   // capacity commit submitted, not yet committed or rejected
    private var pendingCap = -1L
    private var pendingTicks = 0
    private var retryAfter = -1L   // after a rejected capacity commit, wait 20 epochs

    init {
        runCatching { JSONObject(stateFile.readText()) }.getOrNull()?.let {
            lastEpoch = it.optLong("last_epoch", -1); declared = it.optLong("declared", -1)
            pendingHash = it.optString("pending_hash", ""); pendingCap = it.optLong("pending_cap", -1)
        }
    }

    private fun seat(): Pair<String, ByteArray>? {
        val nd = File(ctx.filesDir, "hone-node")
        val owner = runCatching { File(nd, "witness_account").readText().trim() }.getOrDefault("")
        val sk = runCatching { File(nd, "witness.key").readText().trim().unhex() }.getOrNull()
        if (owner.isEmpty() || sk == null || sk.size != 32) return null
        val pub = Ed25519PrivateKeyParameters(sk, 0).generatePublicKey().encoded
        return "$owner@${pub.hex()}" to sk
    }

    /** One pass; call every ~15 s. [eligible] is the gate JurorEngine just wrote. */
    fun tick(eligible: Boolean, sidecarUp: Boolean) {
        val (node, sk) = seat() ?: return
        checkPending(lastEpoch)
        val work = ChainHttp.get("/api/decide/work/$node")?.let { runCatching { JSONObject(it) }.getOrNull() } ?: return
        val e = work.optLong("epoch", -1)
        if (e <= lastEpoch) return
        val items = work.optJSONArray("items") ?: JSONArray()
        val voting = eligible && sidecarUp
        val cap = if (voting) local("GET", "/capacity", null, 120_000)?.optLong("votes_per_100_epochs", 0) ?: 0 else 0L

        var root = "0".repeat(64); var nVotes = 0L; var mh = cfgModelHash
        var sealed = false
        val needCommit = items.length() > 0 || (cap != declared && pendingHash.isEmpty() && e >= retryAfter)
        if (voting && items.length() > 0) {
            val t0 = System.nanoTime(); val b0 = battery()
            val r = local("POST", "/vote", JSONObject().put("epoch", e).put("items", items).toString(), 30_000L * items.length() + 30_000)
            val ms = (System.nanoTime() - t0) / 1e6
            log(JSONObject().put("kind", "vote").put("epoch", e).put("items", items.length())
                .put("ms", ms).put("errors", r?.optJSONArray("errors")?.length() ?: -1).put("bat0", b0).put("bat1", battery()))
        }
        if (sidecarUp && needCommit) {
            local("POST", "/commit/$e", null, 10_000)?.let {
                root = it.optString("root", root); nVotes = it.optLong("n_votes", 0); mh = it.optString("model_hash", mh); sealed = true
            }
        }
        if (needCommit && (sealed || !sidecarUp) && mh.isNotEmpty()) {
            val canon = "{\"chain_id\":${q(LiveChain.CHAIN_ID)},\"type\":\"DECIDE_COMMIT\",\"node\":${q(node)},\"epoch\":$e," +
                "\"root\":${q(root)},\"n_votes\":$nVotes,\"model_hash\":${q(mh)},\"capacity_per_100\":$cap}"
            val body = JSONObject().put("node", node).put("epoch", e).put("root", root).put("n_votes", nVotes)
                .put("model_hash", mh).put("capacity_per_100", cap).put("signature", sign(sk, canon)).toString()
            val res = ChainHttp.postJson("/api/decide/commit", body)
            val ok = res?.second?.contains("\"accepted\":true") == true
            // Accepted only means queued: the seal can still reject it, so the capacity
            // counts as declared once /api/entry/{hash}/status says committed.
            if (ok) runCatching { JSONObject(res!!.second).optString("hash") }.getOrNull()?.takeIf { it.isNotEmpty() }?.let {
                pendingHash = it; pendingCap = cap; pendingTicks = 0
            }
            log(JSONObject().put("kind", "commit").put("epoch", e).put("n_votes", nVotes).put("cap", cap)
                .put("eligible", eligible).put("http", res?.first ?: 0).put("accepted", ok)
                .put("resp", res?.second?.take(200) ?: ""))
        }
        if (sidecarUp) reveals(node, sk, e)
        lastEpoch = e
        runCatching { stateFile.writeText(JSONObject().put("last_epoch", lastEpoch).put("declared", declared)
            .put("pending_hash", pendingHash).put("pending_cap", pendingCap).toString()) }
    }

    private fun checkPending(epoch: Long) {
        if (pendingHash.isEmpty()) return
        val st = ChainHttp.get("/api/entry/$pendingHash/status")?.let { runCatching { JSONObject(it) }.getOrNull() }
        val s = st?.optString("status") ?: ""
        pendingTicks++
        when {
            s == "committed" -> { declared = pendingCap; pendingHash = "" }
            s == "rejected" || pendingTicks > 40 -> {
                log(JSONObject().put("kind", "commit_rejected").put("hash", pendingHash).put("error", st?.optString("error") ?: "timeout"))
                pendingHash = ""; retryAfter = epoch + 20
            }
        }
    }

    private fun reveals(node: String, sk: ByteArray, e: Long) {
        val due = ChainHttp.get("/api/decide/due/$node?epoch=$e")?.let { runCatching { JSONObject(it).optJSONArray("due") }.getOrNull() } ?: return
        for (i in 0 until due.length()) {
            val d = due.getJSONObject(i)
            val ve = d.optLong("vote_epoch"); val eh = d.optString("entry_hash")
            val r = local("GET", "/reveal/$ve/$eh", null, 10_000) ?: continue
            val v = r.optJSONObject("vote") ?: continue
            val proof = r.optJSONArray("proof") ?: JSONArray()
            val proofCanon = (0 until proof.length()).joinToString(",", "[", "]") {
                val p = proof.getJSONObject(it); "{\"side\":${q(p.optString("side"))},\"hash\":${q(p.optString("hash"))}}"
            }
            val task = v.optString("task"); val option = v.optString("option", "abstain")
            val conf = v.optInt("conf_q8", 0); val t95 = v.optInt("t95_q8", 255); val salt = r.optString("salt")
            val canon = "{\"chain_id\":${q(LiveChain.CHAIN_ID)},\"type\":\"DECIDE_REVEAL\",\"entry_hash\":${q(eh)}," +
                "\"vote_epoch\":$ve,\"juror\":${q(node)},\"task\":${q(task)},\"option\":${q(option)},\"conf_q8\":$conf," +
                "\"t95_q8\":$t95,\"salt\":${q(salt)},\"proof\":$proofCanon,\"epoch\":$e}"
            val body = JSONObject().put("entry_hash", eh).put("vote_epoch", ve).put("juror", node).put("task", task)
                .put("option", option).put("conf_q8", conf).put("t95_q8", t95).put("salt", salt)
                .put("proof", JSONArray(proofCanon)).put("epoch", e).put("signature", sign(sk, canon)).toString()
            val res = ChainHttp.postJson("/api/decide/reveal", body)
            log(JSONObject().put("kind", "reveal").put("epoch", e).put("vote_epoch", ve).put("entry_hash", eh)
                .put("http", res?.first ?: 0).put("accepted", res?.second?.contains("\"accepted\":true") == true))
        }
    }

    private fun local(method: String, path: String, json: String?, timeoutMs: Long): JSONObject? = runCatching {
        val c = URL("http://127.0.0.1:$port$path").openConnection() as HttpURLConnection
        c.connectTimeout = 2_000; c.readTimeout = timeoutMs.coerceAtMost(Int.MAX_VALUE.toLong()).toInt(); c.requestMethod = method
        try {
            if (json != null) {
                c.doOutput = true; c.setRequestProperty("content-type", "application/json")
                c.outputStream.use { it.write(json.toByteArray()) }
            }
            if (c.responseCode !in 200..299) { Log.w(tag, "$method $path: HTTP ${c.responseCode}"); null }
            else JSONObject(c.inputStream.bufferedReader().readText())
        } finally { c.disconnect() }
    }.getOrNull()

    private fun battery(): JSONObject {
        val b = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val bm = ctx.getSystemService(BatteryManager::class.java)
        return JSONObject().put("pct", b?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1)
            .put("temp_dC", b?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1) ?: -1)
            .put("charge_uAh", bm?.getLongProperty(BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER) ?: -1)
            .put("thermal", ctx.getSystemService(PowerManager::class.java)?.currentThermalStatus ?: -1)
    }

    private fun log(j: JSONObject) {
        runCatching {
            if (logFile.length() > 2_000_000) logFile.delete()
            logFile.appendText(j.put("ts", System.currentTimeMillis()).toString() + "\n")
        }
    }

    private fun sign(sk: ByteArray, msg: String): String = Ed25519Signer().run {
        init(true, Ed25519PrivateKeyParameters(sk, 0)); val b = msg.toByteArray(); update(b, 0, b.size); generateSignature().hex()
    }

    private fun q(v: String): String = buildString {
        append('"')
        v.forEach { c -> when (c) {
            '"' -> append("\\\""); '\\' -> append("\\\\"); '\n' -> append("\\n"); '\r' -> append("\\r"); '\t' -> append("\\t")
            else -> if (c.code < 0x20) append("\\u%04x".format(c.code)) else append(c)
        } }
        append('"')
    }
}

private fun ByteArray.hex() = joinToString("") { "%02x".format(it.toInt() and 0xff) }
private fun String.unhex(): ByteArray = ByteArray(length / 2) { substring(it * 2, it * 2 + 2).toInt(16).toByte() }
