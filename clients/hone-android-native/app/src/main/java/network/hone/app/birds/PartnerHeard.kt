package network.hone.app.birds

import android.content.ContentValues
import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import network.hone.app.sightings.Cells
import network.hone.app.telemetry.Telemetry
import org.json.JSONObject
import java.io.File

/**
 * Birds heard by a partner (Birderlands or Fieldwork Scout) while it held the microphone (Hone
 * heard silence then). The partner hands each row to HubProvider (content://<applicationId>.hub/register);
 * Hone keeps it here and BirdsSync uploads it under this phone's Hone account, through the same
 * rules as its own listener. The indexer decides what earns.
 */
object PartnerHeard {
    private val LEVELS = setOf("species", "genus", "group")
    private val SRCS = setOf("active", "passive", "photo")
    private val GROUPS = setOf("ducks", "parrots", "gulls", "hummingbirds", "hawks", "owls", "herons", "doves", "woodpeckers", "flycatchers")
    private val LATIN = Regex("^[A-Z][a-z]+( [a-z-]+)?$")

    sealed class Result {
        /** Hone took responsibility for the row (kept, held or rejected): the partner deletes it. */
        data class Taken(val id: String) : Result()
        /** Not now (no account yet): the partner keeps the row and retries at its next sync. */
        object Later : Result()
    }

    /** The allowlisted partner that owns this uid, by package and release certificate. */
    fun authorized(ctx: Context, uid: Int): HubPartners.Partner? = HubPartners.partnerFor(ctx, uid)

    private fun file(ctx: Context) = File(ctx.filesDir, "birds/partner.jsonl").apply { parentFile?.mkdirs() }

    /** Pure: checks one row's fields. Null when the row can never be accepted (it is still "taken"). */
    fun parse(v: Map<String, Any?>): JSONObject? {
        val t = (v["t"] as? Number)?.toLong() ?: return null
        val name = (v["name"] as? String)?.trim() ?: return null
        val level = (v["level"] as? String) ?: "species"
        val conf = (v["conf"] as? Number)?.toDouble() ?: return null
        val src = v["src"] as? String ?: return null
        val via = v["via"] as? String
        if (!HubPartners.viaAllowed(via) || level !in LEVELS || src !in SRCS || conf !in 0.0..100.0 || t <= 0) return null
        if (level == "group" && name !in GROUPS) return null
        if (level != "group" && !LATIN.matches(name)) return null
        if (level == "species" && !name.contains(' ')) return null
        val cell = (v["cell"] as? String)?.takeIf { it.isNotBlank() }
        return JSONObject().put("t", t / 60_000 * 60_000).put("name", name).put("level", level)
            .put("conf", conf).put("src", src).put("via", via)
            .apply { if (cell != null) put("cell", cell) }
            .apply { (v["proof"] as? Number)?.let { put("proof", it.toInt()) } }
            .apply { (v["ufl"] as? Number)?.let { put("ufl", it.toLong()) } }
    }

    /** Called by HubProvider.insert after the caller check; [via] is the authorized partner's value. */
    @Synchronized
    fun take(ctx: Context, values: ContentValues, via: String): Result {
        if (Telemetry.account(ctx) == null) return Result.Later      // no Hone account on this phone yet
        val map = values.keySet().associateWith { values.get(it) } + ("via" to via)  // authorized via wins
        val row = parse(map)
        val id = "${map["t"]}|${map["name"]}|${map["src"]}|$via"
        if (row == null) {
            Telemetry.skipped(ctx, "partner_heard", "bad row from partner: ${map.keys.sorted()}")
            android.util.Log.i(TAG, "taken status=rejected keys=${map.keys.sorted()}")
            return Result.Taken("rejected")
        }
        if (row.has("cell") && Cells.center(row.getString("cell")) == null) row.remove("cell")
        val f = file(ctx)
        if (f.exists() && f.useLines { ls -> ls.any { runCatching { JSONObject(it).getString("id") == id }.getOrDefault(false) } })
            return Result.Taken(id)                                    // already have it (a retried insert)
        row.put("id", id).put("status", if (row.has("cell")) "queued" else "no_cell")
        (map["photo"] as? String)?.let { keepPhoto(ctx, row, Uri.parse(it)) }
        f.appendText(row.toString() + "\n")
        log(row)
        return Result.Taken(id)
    }

    private const val TAG = "HonePartnerHeard"

    /** One logcat line per row taken, for checking the handoff over adb: never a name, a cell or a photo. */
    private fun log(row: JSONObject) {
        val res = row.optString("cell").takeIf { it.length >= 2 }?.let { it[1].digitToIntOrNull(16) }
        android.util.Log.i(TAG, "taken status=${row.optString("status")} level=${row.optString("level")} src=${row.optString("src")} " +
            "res=${res ?: "none"} proof=${row.optInt("proof")} ufl=${row.has("ufl")} photo_held=${row.has("photo_held")}")
    }

    /** Copies the photo once (the grant may not last). It uploads only with the player's UFL agreement. */
    private fun keepPhoto(ctx: Context, row: JSONObject, uri: Uri) {
        val partner = HubPartners.ALL.firstOrNull { it.via == row.optString("via") } ?: return
        if (row.getString("level") != "species" || uri.authority?.startsWith("${partner.pkg}.") != true) return
        val bmp = runCatching { ctx.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it) } }.getOrNull() ?: return
        // proof = 1: Birderlands' in-app camera checks passed (three frames, parallax, motion).
        val ev = if (row.optInt("proof") == 1) JSONObject().put("in_app", true).put("frames", 3).put("via", row.optString("via")) else null
        val ufl = row.optLong("ufl", 0L)
        if (ufl > 0) Birds.addPhoto(ctx, row.getString("name"), bmp, ufl, ev)
        else row.put("photo_held", "no UFL agreement")
    }

    /** Rows waiting to go to the indexer. */
    fun pending(ctx: Context): List<JSONObject> = file(ctx).takeIf { it.exists() }?.readLines()
        ?.mapNotNull { runCatching { JSONObject(it) }.getOrNull() }?.filter { it.optString("status") == "queued" }.orEmpty()

    /** Marks rows by id with a new status (rewrites the small file). */
    @Synchronized
    fun mark(ctx: Context, ids: Set<String>, status: String) {
        val f = file(ctx)
        if (!f.exists() || ids.isEmpty()) return
        val out = f.readLines().joinToString("") { l ->
            val j = runCatching { JSONObject(l) }.getOrNull() ?: return@joinToString ""
            if (j.optString("id") in ids) j.put("status", status)
            j.toString() + "\n"
        }
        f.writeText(out)
    }
}
