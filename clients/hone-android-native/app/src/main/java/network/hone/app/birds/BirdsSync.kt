package network.hone.app.birds

import android.content.Context
import android.location.Location
import android.util.Base64
import android.util.Log
import network.hone.app.sightings.Cells
import network.hone.app.sound.Perch
import network.hone.app.telemetry.Canonical
import network.hone.app.telemetry.Telemetry
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.UUID

/**
 * Sends this phone's bird sightings and shared photos to the HONE birds indexer, and reads
 * everyone's sightings back. Rules (Josh, 2026-11-03):
 *  - inside the user's home area a sighting is published at H3 res 7 (~5 km);
 *    elsewhere at the finest cell the GPS fix supports (down to res 13, ~4 m edge);
 *  - every sighting/photo is signed: by the account's posting key when it is on the phone
 *    and matches the chain, otherwise by this device's seat key (the indexer holds those
 *    back until the seat is bound to the account);
 *  - photos only after the user agreed to UFL for that photo.
 * Public internet only (honemesh.net); queued windows flush when connectivity returns.
 */
object BirdsSync {
    private const val TAG = "HoneBirds"
    const val BASE = "https://honemesh.net/api/birds"
    private const val WINDOW_MS = 900_000L
    /** Finest public block: H3 res 9 (about 170 m across). */
    const val PUBLIC_MAX_RES = 9
    private const val PUBLISH_MIN_CONF = 70.0   // percent; or heard twice in the window

    /** Tiered thresholds (off by default until Josh confirms): 60 local, 70 unknown, 85 rare. */
    fun tiered(ctx: Context) = prefs(ctx).getBoolean("publish_tiered", false)
    fun setTiered(ctx: Context, on: Boolean) = prefs(ctx).edit().putBoolean("publish_tiered", on).apply()

    /** [inRange]: true local, false out of range, null list unknown. [conf] in percent. */
    fun publishable(conf: Double, heard: Int, inRange: Boolean?, tiered: Boolean): Boolean {
        if (heard >= 2) return true
        if (!tiered) return conf >= PUBLISH_MIN_CONF
        return conf >= when (inRange) { true -> 60.0; null -> 70.0; false -> 85.0 }
    }

    /** HTTP failure the indexer gave a final answer to (4xx except 429): retrying will not help. */
    class Refused(val code: Int, msg: String) : Exception(msg)

    @Synchronized
    fun syncNow(ctx: Context) {
        runCatching { pushSightings(ctx) }.onFailure {
            Log.w(TAG, "sightings: ${it.message}"); Telemetry.upload(ctx, "birds", false, it.message)
        }
        runCatching { pushPartner(ctx) }.onFailure {
            Log.w(TAG, "partner: ${it.message}"); Telemetry.upload(ctx, "partner_heard", false, it.message)
        }
        runCatching { pushWindows(ctx) }.onFailure {
            Log.w(TAG, "windows: ${it.message}"); Telemetry.upload(ctx, "windows", false, it.message)
        }
        runCatching { pushLabels(ctx) }.onFailure { Log.w(TAG, "labels: ${it.message}") }
        runCatching { pushPhotos(ctx) }.onFailure {
            Log.w(TAG, "photos: ${it.message}"); Telemetry.upload(ctx, "photos", false, it.message)
        }
    }

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_birds", Context.MODE_PRIVATE)

    /** Account uploads are made for: sensor-node owner, else the seat account. */
    fun account(ctx: Context): String? = Telemetry.account(ctx)

    /** Cell to publish for a fix: ~5 km at home, otherwise as fine as the accuracy allows. */
    fun publicCell(ctx: Context, lat: Double, lon: Double, acc: Float, maxRes: Int = 13): String? {
        val p = prefs(ctx)
        // Without a saved home we can't tell home from away, so nothing finer than res 7 goes out.
        if (!p.contains("home_lat")) return Cells.cell(lat, lon, minOf(7, maxRes))
        if (network.hone.app.home.HomeState.onHomeWifi(ctx)) return Cells.cell(lat, lon, minOf(7, maxRes))
        val d = FloatArray(1)
        Location.distanceBetween(lat, lon, p.getFloat("home_lat", 0f).toDouble(), p.getFloat("home_lon", 0f).toDouble(), d)
        if (d[0] <= p.getFloat("home_radius_m", 500f) + acc) return Cells.cell(lat, lon, minOf(7, maxRes))
        // Away from home: a block (res 9) at most, never a house.
        val res = (13 downTo 5).firstOrNull { Cells.EDGE_M[it] >= acc } ?: return null
        return Cells.cell(lat, lon, minOf(res, maxRes, PUBLIC_MAX_RES))
    }

    private fun pushSightings(ctx: Context) {
        val det = File(ctx.filesDir, "hone-node/sound/detections.jsonl")
        if (!det.exists()) { Telemetry.skipped(ctx, "birds", "no detections yet"); return }
        val current = System.currentTimeMillis() / WINDOW_MS
        // First run: start from the install of this feature (older plays/tests stay private).
        if (!prefs(ctx).contains("sent_window")) prefs(ctx).edit().putLong("sent_window", current - 1).apply()
        val last = prefs(ctx).getLong("sent_window", current - 1)
        if (last >= current - 1) return
        val acct = account(ctx) ?: run { Telemetry.skipped(ctx, "birds", "no account"); return }
        // window -> cell -> species -> (best conf, count)
        val byWin = sortedMapOf<Long, HashMap<String, HashMap<String, Pair<Double, Int>>>>()
        // "window|cell|species" -> (first heard ms, highest speaker score or -1): hard-birds broadcast checks
        val firstPb = HashMap<String, Pair<Long, Double>>()
        val labels = Birds.labels(ctx)
        val rejected = labels.filterValues { !it }.keys
        var unlocated = 0
        det.forEachLine { l ->
            val j = runCatching { JSONObject(l) }.getOrNull() ?: return@forEachLine
            if ("${j.getLong("t")}|${j.getString("name")}" in rejected) return@forEachLine  // user said wrong
            val w = j.getLong("t") / WINDOW_MS
            if (w <= last || w >= current) return@forEachLine
            if (!j.has("lat")) { unlocated++; return@forEachLine }
            val cell = publicCell(ctx, j.getDouble("lat"), j.getDouble("lon"), j.optDouble("acc", 50.0).toFloat())
                ?: return@forEachLine
            // Unlikely here (not recorded in this area): kept on the phone for review; uploaded only
            // once the user confirms it. The indexer still needs a second listener or a photo to publish.
            if ((Range.current(ctx)?.contains(j.getString("name")) == false || j.optBoolean("rare")) &&
                labels["${j.getLong("t")}|${j.getString("name")}"] != true) return@forEachLine
            val sp = byWin.getOrPut(w) { HashMap() }.getOrPut(cell) { HashMap() }
            val prev = sp[j.getString("name")]
            sp[j.getString("name")] = Pair(maxOf(prev?.first ?: 0.0, j.getDouble("conf")), (prev?.second ?: 0) + 1)
            val fk = "$w|$cell|${j.getString("name")}"
            val fp = firstPb[fk]
            firstPb[fk] = Pair(minOf(fp?.first ?: Long.MAX_VALUE, j.getLong("t")), maxOf(fp?.second ?: -1.0, j.optDouble("pb", -1.0)))
        }
        if (unlocated > 0) Telemetry.skipped(ctx, "birds", "$unlocated detections without a location fix")
        val show = prefs(ctx).getBoolean("show_name", false)
        val tier = tiered(ctx)
        val range = Range.current(ctx)
        for ((w, cells) in byWin) {
            for ((cell, spAll) in cells) {
                // Publish only confident or repeated detections; weak one-offs stay private.
                val sp = spAll.filter { (name, v) -> publishable(v.first, v.second, range?.contains(name), tier) }
                if (sp.isEmpty()) continue
                val payload = JSONObject().put("v", 1).put("sid", UUID.randomUUID().toString())
                    .put("window", w).put("cell", cell).put("model", Perch.MODEL_ID)
                    .put("species", JSONArray().apply {
                        sp.forEach { (name, v) ->
                            val o = JSONObject().put("name", name).put("conf_q8", (v.first * 2.55).toInt().coerceIn(0, 255)).put("frames", v.second)
                            firstPb["$w|$cell|$name"]?.let { (t0, pb) ->
                                o.put("t", t0 / 1000)
                                if (pb >= 0) o.put("playback_q8", (pb * 255).toInt().coerceIn(0, 255))
                            }
                            put(o)
                        }
                    })
                payload.put("account", acct).put("show_name", show).put("occ", 1)
                    .put("home_set", prefs(ctx).contains("home_lat"))   // the indexer shows res 7 only until a home is saved   // scores come from windows
                try {
                    val res = post("$BASE/sightings", signed(ctx, acct, payload.toString()))
                    res.optJSONArray("first_in_area")?.let { a ->
                        for (i in 0 until a.length()) network.hone.app.engage.Engagement.firstInArea(ctx, a.getString(i))
                    }
                    Telemetry.upload(ctx, "birds", true)
                } catch (e: Refused) {
                    // A final 4xx for this window (bad cell, key refused...): record it and move on,
                    // so one bad window never blocks every later one.
                    Telemetry.upload(ctx, "birds", false, e.message)
                }
            }
            prefs(ctx).edit().putLong("sent_window", w).apply()
        }
        if (last < current - 1) prefs(ctx).edit().putLong("sent_window", current - 1).apply()
    }

    /**
     * Birds a partner (Birderlands or Fieldwork Scout) heard with its own mic (PartnerHeard), as sightings of this
     * phone's Hone account. Same rules as Hone's own: home area at res 7, weak one-offs and unlikely-here species
     * stay on the phone, and only closed windows go. Each species carries via/src (and level for genus or group) so
     * the indexer can tell them apart; a window is grouped per collector so a mixed window keeps both vias.
     */
    private fun pushPartner(ctx: Context) {
        val rows = PartnerHeard.pending(ctx)
        if (rows.isEmpty()) return
        val acct = account(ctx) ?: return
        val current = System.currentTimeMillis() / WINDOW_MS
        val range = Range.current(ctx)
        val tier = tiered(ctx)
        val show = prefs(ctx).getBoolean("show_name", false)
        val held = HashSet<String>()
        // (window, public cell, collector via) -> name -> rows. Grouping per collector keeps a window that
        // mixes Birderlands and Fieldwork Scout rows honest: each upload names the app that heard it.
        val by = sortedMapOf<Triple<Long, String, String>, HashMap<String, MutableList<JSONObject>>>(compareBy({ it.first }, { it.second }, { it.third }))
        for (r in rows) {
            val w = r.getLong("t") / WINDOW_MS
            if (w >= current) continue                                  // window still open
            // Never finer than the cell Birderlands sent: a protected bird arrives at res 7, 5 or 3, and its
            // centre must not come back out as a res-9 block.
            val got = r.getString("cell")
            val c = Cells.center(got)
            val cell = c?.let { publicCell(ctx, it.first, it.second, 0f, minOf(PUBLIC_MAX_RES, Cells.res(got))) }
            if (cell == null) { held += r.getString("id"); continue }
            if (r.optString("level", "species") == "species" && range?.contains(r.getString("name")) == false) {
                held += r.getString("id"); continue                     // unlikely here: kept on the phone, like Hone's own
            }
            val via = r.optString("via").takeIf { it.isNotBlank() } ?: "birderlands"
            by.getOrPut(Triple(w, cell, via)) { HashMap() }.getOrPut(r.getString("name")) { ArrayList() } += r
        }
        PartnerHeard.mark(ctx, held, "held")
        if (held.isNotEmpty()) Log.i(TAG, "partner held rows=${held.size} (unlikely here, or no usable cell)")
        for ((key, names) in by) {
            val (w, cell, via) = key
            val keep = names.filter { (name, rs) -> publishable(rs.maxOf { it.getDouble("conf") }, rs.size, range?.contains(name), tier) }
            val weak = names.keys - keep.keys
            PartnerHeard.mark(ctx, weak.flatMap { names.getValue(it) }.map { it.getString("id") }.toSet(), "private")
            for (chunk in keep.entries.chunked(20)) pushPartnerWindow(ctx, acct, w, cell, via, chunk.associate { it.key to it.value }, show)
        }
    }

    /** One sighting upload: up to 20 names (the indexer reads no more per payload), all from one collector. */
    private fun pushPartnerWindow(ctx: Context, acct: String, w: Long, cell: String, via: String, keep: Map<String, List<JSONObject>>, show: Boolean) {
        run {
            val ids = keep.values.flatten().map { it.getString("id") }.toSet()
            // Same rows give the same sid, so a retry after a network error is not stored twice.
            val sid = "bl-" + java.security.MessageDigest.getInstance("SHA-256").digest(ids.sorted().joinToString("\n").toByteArray())
                .joinToString("") { "%02x".format(it) }.take(24)
            val payload = JSONObject().put("v", 1).put("sid", sid).put("window", w).put("cell", cell)
                .put("model", via).put("source", "phone")
                .put("species", JSONArray().apply {
                    keep.forEach { (name, rs) ->
                        val best = rs.maxBy { it.getDouble("conf") }
                        put(JSONObject().put("name", name).put("conf_q8", (best.getDouble("conf") * 2.55).toInt().coerceIn(0, 255))
                            .put("frames", rs.size).put("t", rs.minOf { it.getLong("t") } / 1000)
                            .put("via", via).put("src", best.getString("src"))
                            .apply { if (best.optString("level", "species") != "species") put("level", best.getString("level")) })
                    }
                })
                .put("account", acct).put("show_name", show).put("home_set", prefs(ctx).contains("home_lat"))
            try {
                post("$BASE/sightings", signed(ctx, acct, payload.toString()))
                PartnerHeard.mark(ctx, ids, "sent")
                Telemetry.upload(ctx, "partner_heard", true)
                Log.i(TAG, "partner sent rows=${ids.size} names=${keep.size} res=${Cells.res(cell)}")
            } catch (e: Refused) {
                Log.i(TAG, "partner refused rows=${ids.size} ${e.message?.take(80)}")
                PartnerHeard.mark(ctx, ids, "refused")                   // a final answer: never blocks later rows
                Telemetry.upload(ctx, "partner_heard", false, e.message)
            }
        }
    }

    /**
     * Listening windows for the shared occupancy scores: effort (frames that really listened,
     * speech-dropped and silenced counted apart) at res 7, detections at res 9 at most (the home
     * area stays at res 7). Weak detections go here too; the indexer only publishes likely ones.
     */
    private fun pushWindows(ctx: Context) {
        val rep = File(ctx.filesDir, "hone-node/sound/reports.jsonl")
        if (!rep.exists()) return
        val acct = account(ctx) ?: return
        val current = System.currentTimeMillis() / WINDOW_MS
        val p = prefs(ctx)
        if (!p.contains("occ_sent_window")) p.edit().putLong("occ_sent_window", current - 4).apply()
        val last = p.getLong("occ_sent_window", current - 1)
        if (last >= current - 1) return
        val rejected = Birds.labels(ctx).filterValues { !it }.keys
        val detCell = HashMap<Long, HashMap<String, String>>()
        File(ctx.filesDir, "hone-node/sound/detections.jsonl").takeIf { it.exists() }?.forEachLine { l ->
            val j = runCatching { JSONObject(l) }.getOrNull() ?: return@forEachLine
            val w = j.getLong("t") / WINDOW_MS
            if (w <= last || w >= current || !j.has("lat")) return@forEachLine
            if ("${j.getLong("t")}|${j.getString("name")}" in rejected) return@forEachLine
            val c = publicCell(ctx, j.getDouble("lat"), j.getDouble("lon"), j.optDouble("acc", 50.0).toFloat(), 9) ?: return@forEachLine
            detCell.getOrPut(w) { HashMap() }.putIfAbsent(j.getString("name"), c)
        }
        var sent = last
        rep.forEachLine { l ->
            val j = runCatching { JSONObject(l) }.getOrNull() ?: return@forEachLine
            val w = j.optLong("window", -1)
            if (w <= last || w >= current) return@forEachLine
            val cell9 = j.optString("cell", "").takeIf { it.isNotEmpty() && it != "null" } ?: return@forEachLine
            val cell7 = (if (Cells.res(cell9) > 7) Cells.parent(cell9, 7) else cell9) ?: return@forEachLine
            val frames = j.optInt("frames") - j.optInt("frames_discarded_human")
            val silenced = j.optInt("silenced_frames")
            if (frames <= 0 && silenced == 0) return@forEachLine
            val sp = JSONArray()
            j.optJSONArray("species")?.let { a ->
                for (i in 0 until a.length()) {
                    val s = a.getJSONObject(i); val name = s.getString("name")
                    val c = detCell[w]?.get(name) ?: continue        // rejected by the user, or no fix
                    sp.put(JSONObject().put("name", name).put("cell", c).put("conf_q8", s.optInt("conf_q8"))
                        .put("events", s.optInt("events", s.optInt("frames", 1))))
                }
            }
            val payload = JSONObject().put("v", 1).put("sid", "w$w").put("window", w).put("cell", cell7)
                .put("frames", maxOf(0, frames)).put("human", j.optInt("frames_discarded_human")).put("silenced", silenced)
                .put("tz_min", j.optInt("tz_min", 0)).put("source", "phone").put("model", Perch.MODEL_ID)
                .put("species", sp).put("account", acct)
            try {
                post("$BASE/windows", signed(ctx, acct, payload.toString()))
                Telemetry.upload(ctx, "windows", true)
            } catch (e: Refused) {
                Telemetry.upload(ctx, "windows", false, e.message)
            }
            sent = maxOf(sent, w)
        }
        p.edit().putLong("occ_sent_window", maxOf(sent, current - 1)).apply()
    }

    fun labelsOptIn(ctx: Context) = prefs(ctx).getBoolean("labels_opt_in", false)
    fun setLabelsOptIn(ctx: Context, on: Boolean) = prefs(ctx).edit().putBoolean("labels_opt_in", on).apply()

    /** Yes/no answers for calibration, only after the user opted in. Species, score and answer only. */
    private fun pushLabels(ctx: Context) {
        if (!labelsOptIn(ctx)) return
        val f = File(ctx.filesDir, "hone-node/sound/labels.jsonl")
        if (!f.exists()) return
        val acct = account(ctx) ?: return
        val since = prefs(ctx).getLong("labels_sent_at", 0)
        val out = JSONArray(); var maxAt = since
        f.forEachLine { l ->
            val j = runCatching { JSONObject(l) }.getOrNull() ?: return@forEachLine
            val at = j.optLong("at"); if (at <= since || out.length() >= 200) return@forEachLine
            out.put(JSONObject().put("latin", j.getString("name")).put("conf_q8", (j.optDouble("conf", 0.0) * 2.55).toInt().coerceIn(0, 255))
                .put("label", j.getBoolean("ok")).put("t", j.getLong("t")))
            maxAt = maxOf(maxAt, at)
        }
        if (out.length() == 0) return
        val payload = JSONObject().put("v", 1).put("opt_in", true).put("labels", out).put("account", acct)
        post("$BASE/labels", signed(ctx, acct, payload.toString()))
        prefs(ctx).edit().putLong("labels_sent_at", maxAt).apply()
    }

    data class Around(val latin: String, val status: String, val p: Double, val listeners: Int)

    /** Shared scores for the phone's res-7 area (status words). Null when offline or no fix. */
    fun around(ctx: Context): List<Around>? {
        val fix = network.hone.app.sightings.SightingsEngine.lastFix() ?: return null
        val c7 = Cells.cell(fix.latitude, fix.longitude, 7) ?: return null
        val j = runCatching { JSONObject(getJson("/occupancy?cell=$c7")) }.getOrNull() ?: return null
        val a = j.optJSONArray("species") ?: return emptyList()
        return (0 until a.length()).map { a.getJSONObject(it) }
            .map { Around(it.getString("latin"), it.getString("status"), it.optDouble("p"), it.optInt("listeners")) }
    }

    private fun pushPhotos(ctx: Context) {
        val root = File(ctx.filesDir, "birds/photos")
        val acct = account(ctx) ?: return
        val show = prefs(ctx).getBoolean("show_name", false)
        root.listFiles().orEmpty().forEach { dir ->
            dir.listFiles { f -> f.extension == "json" }.orEmpty().forEach { m ->
                val meta = JSONObject(m.readText())
                if (meta.optString("status") != "queued" || !meta.has("ufl_agreed_ms")) return@forEach
                val jpg = File(dir, m.nameWithoutExtension + ".jpg")
                val payload = JSONObject().put("v", 1).put("latin", meta.getString("latin"))
                    .put("t", meta.getLong("t")).put("license", "UFL")
                    .put("ufl_agreed_ms", meta.getLong("ufl_agreed_ms"))
                    .apply { meta.optJSONObject("evidence")?.let { put("evidence", it) } }
                payload.put("account", acct).put("show_name", show)
                val body = signed(ctx, acct, payload.toString())
                    .put("jpeg_b64", Base64.encodeToString(jpg.readBytes(), Base64.NO_WRAP))
                try {
                    val r = post("$BASE/photos", body)
                    meta.put("status", "published").put("id", r.optString("id"))
                    Telemetry.upload(ctx, "photos", true)
                } catch (e: Refused) {
                    meta.put("status", "refused").put("error", e.message?.take(160))
                    Telemetry.upload(ctx, "photos", false, e.message)
                }
                m.writeText(meta.toString())
            }
        }
    }

    /** True when the account's posting key is on this phone (UI hint; uploads also work with the seat key). */
    fun canSign(ctx: Context) = network.hone.app.sightings.RoleKeys.has(ctx, "posting")

    /** Signs the payload string (posting key, else seat key). Keys never leave the phone. */
    private fun signed(ctx: Context, account: String, payload: String): JSONObject {
        val s = Telemetry.signer(ctx, account)
        val env = Canonical.envelope(payload, s.keyType, s.seed)
        return JSONObject(env)
    }

    private fun post(url: String, body: JSONObject): JSONObject {
        val r = Telemetry.post(url, body.toString()) ?: error("offline")
        if (r.code == 429 || r.code >= 500) error("HTTP ${r.code} ${r.body.take(160)}")   // retry later
        if (r.code >= 400) throw Refused(r.code, "HTTP ${r.code} ${r.body.take(160)}")
        return runCatching { JSONObject(r.body) }.getOrDefault(JSONObject())
    }

    fun getJson(path: String, readTimeoutMs: Int = 20_000): String =
        (URL("$BASE$path").openConnection() as HttpURLConnection).apply {
            connectTimeout = 10_000; readTimeout = readTimeoutMs; setRequestProperty("User-Agent", "HONE-app/1.0")
        }.inputStream.bufferedReader().use { it.readText() }

    /** Download once, then serve from the phone (files/birds/cache). Photos are immutable by id. */
    fun cachedBytes(ctx: Context, url: String): ByteArray {
        val name = java.security.MessageDigest.getInstance("SHA-256").digest(url.toByteArray())
            .joinToString("") { "%02x".format(it) }.take(32)
        val f = File(ctx.filesDir, "birds/cache/$name").apply { parentFile?.mkdirs() }
        if (f.exists() && f.length() > 0) return f.readBytes()
        return getBytes(url).also { f.writeBytes(it) }
    }

    fun getBytes(url: String): ByteArray =
        (URL(if (url.startsWith("http")) url else "https://honemesh.net$url").openConnection() as HttpURLConnection).apply {
            connectTimeout = 10_000; readTimeout = 20_000
        }.inputStream.use { it.readBytes() }
}
