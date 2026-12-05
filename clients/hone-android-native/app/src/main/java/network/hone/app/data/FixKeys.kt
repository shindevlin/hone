package network.hone.app.data

import android.content.Context
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.File

/**
 * The keys that open each reading's encrypted exact fix (Observation.fix_enc), kept on this phone.
 * A key whose reveal_after has passed (readings outside the home zone, 24 h after they were taken) is
 * published to the chain node (POST /api/sensor/heard/reveal {key_id, key}); home-zone keys never are.
 * The node checks sha256(key) against the reading's fix_key_id, so no signature is needed.
 * Until a node offers the endpoint (404), keys simply wait.
 */
object FixKeys {
    private const val TAG = "HoneFixKeys"
    private fun file(ctx: Context) = File(ctx.filesDir, "hone-node/fix_keys.jsonl").also { it.parentFile?.mkdirs() }

    @Synchronized
    fun keep(ctx: Context, s: Observation.Secret) {
        file(ctx).appendText(JSONObject().put("id", s.keyId).put("key", Base64.encodeToString(s.key, Base64.NO_WRAP))
            .put("reveal_after", s.revealAfterMs ?: JSONObject.NULL).put("revealed", false).toString() + "\n")
    }

    @Volatile private var lastMs = 0L

    /** Service loop: publish due keys, at most every 10 min. */
    fun revealDue(ctx: Context, post: (String, String) -> Pair<Int, String>? = ChainHttp::postJson) {
        val now = System.currentTimeMillis()
        if (now - lastMs < 600_000L) return
        lastMs = now
        val lines = synchronized(this) { runCatching { file(ctx).readLines().filter { it.isNotBlank() } }.getOrDefault(emptyList()) }
        var changed = false
        val out = lines.map { l ->
            val j = runCatching { JSONObject(l) }.getOrNull() ?: return@map l
            val due = !j.optBoolean("revealed") && !j.isNull("reveal_after") && j.optLong("reveal_after") <= now
            if (!due) return@map l
            val r = runCatching { post("/api/sensor/heard/reveal", JSONObject().put("key_id", j.optString("id")).put("key", j.optString("key")).toString()) }.getOrNull()
            if (r != null && r.first in 200..299) { changed = true; j.put("revealed", true).toString() }
            else { if (r?.first != 404) Log.i(TAG, "reveal ${j.optString("id").take(8)}: ${r?.first ?: "offline"}"); l }
        }
        if (changed) synchronized(this) { file(ctx).writeText(out.joinToString("\n", postfix = "\n")) }
    }
}
