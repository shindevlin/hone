package network.hone.app.raw

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.net.wifi.ScanResult
import android.os.BatteryManager
import android.os.Build
import android.util.Log
import java.io.ByteArrayOutputStream
import java.io.File
import java.security.MessageDigest
import java.time.LocalDate
import java.time.temporal.IsoFields
import java.util.zip.GZIPOutputStream

/**
 * "Send everything" (Josh 2026-11-10): the device's full raw record per 15-minute window, as
 * change-based hone.raw records ([RawFmt]). Public content: identifiers are tokens (BSSID/SSID
 * hashed with the res-7 area and ISO week, BLE MACs with a per-device daily salt), location is
 * the coarse area, human speech is never recorded (only a gap marker that speech was deleted).
 * One gzip JSONL blob per window goes to the upload queue (filesDir/hone-node/raw-queue); its
 * sha256 is the window's SENSOR_SUMMARY batch_hash ([shaFor]).
 */
object RawRecorder {
    private const val TAG = "HoneRaw"
    private val lock = Any()
    private lateinit var enc: ChangeEncoder
    @Volatile private var app: Context? = null
    private var started = false
    private var day = ""
    private val ble = HashMap<String, Pair<Double, Map<String, Any?>>>()
    private val full = ArrayList<Map<String, Any?>>()          // full-scan log, only to measure the saving
    private var speechFromMs = 0L
    private var speechToMs = 0L
    private val sensorsFound = LinkedHashMap<String, String>()       // key -> description (header)
    private val sensorIds = linkedMapOf(                              // key or family -> sensor id (every record's "sen")
        "wifi" to "android-wifi-scan", "ble" to "android-ble-scan", "flipper" to "hone-flipper-ble",
        "bird" to "perch-v2", "audio" to "mic-speech-gate", "dev.temp_c" to "battery-thermistor", "cell" to "android-telephony")
    private val near = LinkedHashMap<String, MutableMap<String, Any?>>()   // Flipper heard close this window
    private val lastAnnounce = HashMap<String, Long>()

    fun qdir(ctx: Context) = File(ctx.filesDir, "hone-node/raw-queue")
    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_raw", Context.MODE_PRIVATE)

    /** Start once per process (boot keyframe; climate sensors; device temperature). */
    fun start(ctx: Context) = synchronized(lock) {
        if (started) return
        val c = ctx.applicationContext; app = c
        val now = System.currentTimeMillis()
        if (network.hone.app.sightings.SensorSwitches.on(c, network.hone.app.sightings.SensorSwitches.CLIMATE)) startClimate(c)
        phoneCaps = runCatching { Capabilities.phone(c) }.getOrDefault(emptySet())
        enc = ChangeEncoder(network.hone.app.telemetry.Telemetry.deviceId(c), "phone", sensorIds,
            if (AreaLocator.salt(c) != "none") "last_verified" else "none", caps = phoneCaps)
        started = true
        day = utcDay(now)
        val lastW = prefs(c).getLong("last_window", -1)
        val w = now / 900_000
        if (lastW in 0 until w - 1) {
            // App or phone was off: an explicit gap for every family, then a keyframe.
            for (f in listOf("wifi", "ble", "env", "audio", "flipper")) enc.gap((lastW + 1) * 900_000, now, f, "app_stopped")
        }
        enc.keyframe(now, "boot")
    }

    private fun utcDay(ms: Long) = LocalDate.ofEpochDay(Math.floorDiv(ms, 86_400_000L)).toString()
    private fun isoWeek(ms: Long): String {
        val d = LocalDate.ofEpochDay(Math.floorDiv(ms, 86_400_000L))
        return "%04d-W%02d".format(d.get(IsoFields.WEEK_BASED_YEAR), d.get(IsoFields.WEEK_OF_WEEK_BASED_YEAR))
    }
    private fun bleSalt(c: Context, ms: Long): String {
        val d = utcDay(ms); val p = prefs(c)
        if (p.getString("ble_day", "") != d) {
            val b = ByteArray(16).also { java.security.SecureRandom().nextBytes(it) }
            p.edit().putString("ble_day", d).putString("ble_salt", b.joinToString("") { "%02x".format(it) }).apply()
        }
        return p.getString("ble_salt", "")!!
    }

    // ── observations (called by the sightings engine and sound pipeline) ────────────────
    /** A finished Wi-Fi scan ([results] may be empty: no signal). */
    @Suppress("DEPRECATION")
    fun onWifiScan(results: List<ScanResult>) {
        val c = app ?: return
        val now = System.currentTimeMillis()
        val salt = AreaLocator.salt(c); val wk = isoWeek(now)
        val seen = HashMap<String, Pair<Double, Map<String, Any?>>>()
        for (r in results) {
            val b = r.BSSID ?: continue
            val a = LinkedHashMap<String, Any?>()
            a["f"] = r.frequency
            a["b"] = when (r.frequency) { in 2400..2500 -> "2g"; in 4900..5900 -> "5g"; in 5925..7125 -> "6g"; else -> "other" }
            val ssid = r.SSID ?: ""
            if (ssid.isEmpty()) a["hid"] = 1 else a["ss"] = RawFmt.token(salt, wk, "ssid", ssid, n = 8)
            if (Build.VERSION.SDK_INT >= 30) a["std"] = r.wifiStandard
            seen["wifi:" + RawFmt.token(salt, wk, b.lowercase())] = r.level.toDouble() to a
        }
        synchronized(lock) {
            if (!started) return
            if (results.isEmpty()) enc.gap(now - 60_000, now, "wifi", "no_signal")
            enc.observeSet(now, "wifi", seen)
            full.add(mapOf("t" to now, "wifi" to seen.mapValues { listOf(it.value.first, it.value.second) }))
        }
    }

    fun wifiDenied(fromMs: Long, toMs: Long) = synchronized(lock) { if (started) enc.gap(fromMs, toMs, "wifi", "permission_denied") }

    fun onBleAdvert(mac: String, rssi: Int) {
        val c = app ?: return
        val k = "ble:" + RawFmt.token(bleSalt(c, System.currentTimeMillis()), mac.lowercase())
        synchronized(lock) { val p = ble[k]; if (p == null || rssi > p.first) ble[k] = rssi.toDouble() to emptyMap() }
    }

    /** One BLE crowd scan ended: its full set is one observation. */
    fun onBleScanDone(ok: Boolean) {
        val now = System.currentTimeMillis()
        synchronized(lock) {
            if (!started) return
            if (!ok) enc.gap(now - 10_000, now, "ble", "permission_denied")
            else { if (ble.isEmpty()) enc.gap(now - 10_000, now, "ble", "no_signal"); enc.observeSet(now, "ble", HashMap(ble)) }
            full.add(mapOf("t" to now, "ble" to ble.mapValues { it.value.first }))
            ble.clear()
        }
    }

    fun onFlipperFrame(devId: String, rssi: Int) = synchronized(lock) {
        if (!started) return
        val now = System.currentTimeMillis()
        enc.observe(now, "flipper:$devId", rssi.toDouble())
        // Phone and Flipper together: their readings corroborate each other (marked per window).
        if (rssi >= NEAR_DBM) near.getOrPut(devId) { linkedMapOf<String, Any?>("flipper" to devId, "first" to RawFmt.rfc3339(now), "rssi_max" to rssi) }.also {
            it["last"] = RawFmt.rfc3339(now); it["rssi_max"] = maxOf(it["rssi_max"] as Int, rssi)
        }
    }

    /**
     * A HONE Flipper's signed BLE frame, from ANY owner, kept unaltered (its own Ed25519 signature
     * inside) so the raw store carries it even when the owner's phone is away; this phone is the relay.
     */
    fun onFlipperSigned(devId: String, kind: String, frame: ByteArray, rssi: Int, owner: String?) = synchronized(lock) {
        if (!started) return
        val now = System.currentTimeMillis()
        if (kind == "announce" && now - (lastAnnounce[devId] ?: 0) < 60_000) return
        if (kind == "announce") lastAnnounce[devId] = now
        owner?.let { o -> near[devId]?.put("owner", o) }
        enc.obs(now, "flipper:$devId", "flipper_relay:$kind", mapOf(
            "frame" to android.util.Base64.encodeToString(frame, android.util.Base64.NO_WRAP), "kind" to kind,
            "owner" to owner, "rssi" to rssi, "relay_by" to app?.let { network.hone.app.telemetry.Telemetry.seatAccount(it) }))
    }

    private const val NEAR_DBM = -75
    private var phoneCaps: Set<String> = emptySet()

    /** This phone plus the owner's Flippers heard in the last 2 h (several allowed), with their caps. */
    private fun travelGroup(c: Context): List<Capabilities.Dev> {
        val me = network.hone.app.telemetry.Telemetry.seatAccount(c)
        val now = System.currentTimeMillis()
        val flippers = runCatching { network.hone.app.data.HoneAnnounceScanner.devices.value.values }.getOrDefault(emptyList())
            .filter { it.signatureOk && it.owner.isNotEmpty() && it.owner == me && now - it.lastSeenMs < 2 * 3_600_000L }
            .map { Capabilities.Dev(it.deviceId, "flipper", Capabilities.flipper(it.caps)) }
        return listOf(Capabilities.Dev(network.hone.app.telemetry.Telemetry.deviceId(c), "phone", phoneCaps)) + flippers
    }

    // ── cell coverage (every minute at most; deadband 6 dB; forced sample each window) ──
    @Volatile private var lastCellMs = 0L
    private var cellAbsent = false
    fun pollCell() {
        val c = app ?: return
        val now = System.currentTimeMillis()
        if (now - lastCellMs < 60_000) return
        lastCellMs = now
        val cells = runCatching { CellCoverage.read(c) }.getOrNull()
        synchronized(lock) {
            if (!started) return
            if (cells == null) { cellAbsent = true; return }
            cellAbsent = false
            if (cells.isEmpty()) enc.gap(now - 60_000, now, "cell", "no_signal")
            enc.observeSet(now, "cell", cells.associate { (k, v, a) -> k to (v to a) })
            full.add(mapOf("t" to now, "cell" to cells.associate { (k, v, a) -> k to listOf(v, a) }))
        }
    }

    /** Per-window radio environment (Wi-Fi tokens, BLE count) kept 7 days on the device for travel-group proofs. */
    private fun saveEnv(c: Context, w: Long) {
        val wifi = enc.reported.keys.filter { it.startsWith("wifi:") }.sorted()
        val ble = enc.reported.keys.count { it.startsWith("ble:") }
        runCatching {
            val f = File(c.filesDir, "hone-node/env_history.jsonl")
            f.appendText(RawFmt.json(mapOf("w" to w, "wifi" to wifi, "ble" to ble)) + "\n")
            if (f.length() > 4L shl 20) f.writeText(f.readLines().takeLast(7 * 96).joinToString("") { it + "\n" })
        }
    }

    /** Radio environment of window [w] from the on-device history, or null. */
    fun envAt(c: Context, w: Long): TravelGroup.Env? = runCatching {
        File(c.filesDir, "hone-node/env_history.jsonl").takeIf { it.exists() }?.readLines()?.lastOrNull { it.startsWith("{") && it.contains("\"w\":$w,") }
            ?.let { l -> val j = org.json.JSONObject(l); val a = j.getJSONArray("wifi")
                TravelGroup.Env((0 until a.length()).map { a.getString(it) }.toSet(), j.optInt("ble")) }
    }.getOrNull()

    /** A bird detection that passed the human-speech gate. */
    fun onBird(latin: String, conf: Float, model: String, tMs: Long) = synchronized(lock) {
        if (!started) return
        val k = "bird:" + RawFmt.token(latin, n = 10)
        enc.observe(tMs, k, Math.round(conf * 100) / 100.0, mapOf("species" to latin, "model" to model, "conf" to Math.round(conf * 100) / 100.0))
    }

    /** Audio that contained human speech was dropped on the phone: mark the span, keep nothing. */
    fun onSpeechDropped(tMs: Long) = synchronized(lock) {
        if (speechToMs > 0 && tMs - speechToMs < 60_000) speechToMs = tMs else { flushSpeech(); speechFromMs = tMs; speechToMs = tMs }
    }
    private fun flushSpeech() {
        if (speechToMs > 0 && started) enc.gap(speechFromMs, speechToMs, "audio", "speech_deleted")
        speechFromMs = 0; speechToMs = 0
    }

    // ── climate (real ambient sensors only) and device temperature ─────────────────────
    private val climate = mapOf(
        Sensor.TYPE_PRESSURE to "env.pressure_pa", Sensor.TYPE_RELATIVE_HUMIDITY to "env.rh_pct",
        Sensor.TYPE_AMBIENT_TEMPERATURE to "env.air_temp_c", Sensor.TYPE_LIGHT to "env.light_lux")
    private val lastSampleMs = HashMap<String, Long>()
    private val listener = object : SensorEventListener {
        override fun onSensorChanged(e: SensorEvent) {
            val k = climate[e.sensor.type] ?: return
            // Event time, not delivery time: the sensor hub delivers a batch at once.
            val now = System.currentTimeMillis() - (android.os.SystemClock.elapsedRealtimeNanos() - e.timestamp) / 1_000_000
            if (now - (lastSampleMs[k] ?: 0) < 10_000) return
            lastSampleMs[k] = now
            val v = e.values[0].toDouble().let { if (k == "env.pressure_pa") it * 100.0 else it }   // hPa -> Pa (SI)
            synchronized(lock) { if (started) enc.observe(now, k, Math.round(v * 100) / 100.0) }
            network.hone.app.data.SmartSensors.onEnv(k, v)
        }
        override fun onAccuracyChanged(s: Sensor, a: Int) {}
    }

    /** The climate switch changed: register or drop the ambient sensors now. */
    fun climateSwitch(c: Context) = synchronized(lock) {
        val sm = c.getSystemService(SensorManager::class.java) ?: return
        sm.unregisterListener(listener)
        if (started && network.hone.app.sightings.SensorSwitches.on(c, network.hone.app.sightings.SensorSwitches.CLIMATE)) startClimate(c)
    }

    private fun startClimate(c: Context) {
        val sm = c.getSystemService(SensorManager::class.java) ?: return
        for ((type, k) in climate) {
            val s = sm.getDefaultSensor(type)
            if (s == null) { sensorsFound[k] = "absent"; continue }
            val id = "android:" + (s.vendor + " " + s.name).lowercase().replace(Regex("[^a-z0-9]+"), "-").trim('-').take(48)
            sensorIds[k] = id
            sensorsFound[k] = "$id = ${s.vendor} ${s.name} (resolution ${s.resolution})"
            // 1 Hz, batched 60 s in the sensor hub: one sample per 10 s is all that is kept (battery, 14 Nov).
            runCatching { sm.registerListener(listener, s, 1_000_000, 60_000_000) }
        }
        sensorsFound["dev.temp_c"] = "battery thermistor (device temperature, not air)"
    }

    private fun deviceTemp(c: Context) {
        val i: Intent = c.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return
        val t = i.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Int.MIN_VALUE)
        if (t != Int.MIN_VALUE) enc.observe(System.currentTimeMillis(), "dev.temp_c", t / 10.0)
    }

    // ── window close ───────────────────────────────────────────────────────────────────
    /**
     * Window [w] ended: markers, gaps, header; queue the blob. Returns its sha256 (also kept for
     * [shaFor]). [area] is the window's on-device coarse area.
     */
    fun closeWindow(w: Long, area: AreaLocator.Area): String? {
        val c = app ?: return null
        val tEnd = (w + 1) * 900_000 - 1
        val recs: List<Map<String, Any?>>
        val fullLog: List<Map<String, Any?>>
        synchronized(lock) {
            if (!started) return null
            runCatching { deviceTemp(c) }
            flushSpeech()
            for ((k, v) in sensorsFound) if (v == "absent") enc.gap(w * 900_000, tEnd, k, "sensor_absent")
            if (cellAbsent) enc.gap(w * 900_000, tEnd, "cell", "sensor_absent")
            val group = travelGroup(c)
            val foot = Capabilities.best("foot_traffic", group)
            if (foot.cap == "ble") {                                  // no Wi-Fi board in the group: BLE-density estimate
                enc.observe(tEnd, "crowd.ble_estimate", enc.reported.keys.count { it.startsWith("ble:") }.toDouble(),
                    mapOf("precision" to "low", "basis" to "ble_density"))
            }
            saveEnv(c, w)
            for ((id, p) in near) enc.obs(tEnd, "flipper:$id", "pairing:flipper_near", mapOf("pair" to LinkedHashMap(p)))
            val paired = near.values.map { LinkedHashMap(it) }
            near.clear()
            enc.endWindow(tEnd, listOf("wifi", "ble", "flipper", "bird", "cell"))
            val hdr = linkedMapOf<String, Any?>(
                "s" to RawFmt.SCHEMA_HDR, "t" to RawFmt.rfc3339(w * 900_000), "win" to w,
                "dev" to network.hone.app.telemetry.Telemetry.deviceId(c),
                "owner" to (network.hone.app.telemetry.Telemetry.seatAccount(c) ?: ""),
                "cls" to "phone", "fw" to network.hone.app.BuildConfig.VERSION_NAME, "model" to "${Build.MANUFACTURER} ${Build.MODEL}",
                "sensors" to LinkedHashMap(sensorsFound), "sensor_ids" to LinkedHashMap(sensorIds), "paired" to paired.ifEmpty { null },
                "caps" to phoneCaps.sorted(), "event_mode" to EventMode.active(c),
                "group" to group.map { mapOf("dev" to it.id, "cls" to it.cls, "caps" to it.caps.sorted()) },
                "sources" to listOf("wifi_env", "foot_traffic", "location", "subghz", "pressure", "cell_coverage", "ble_density")
                    .associateWith { ot -> Capabilities.best(ot, group).let { mapOf("dev" to it.device, "cap" to it.cap, "precision" to it.precision) } },
                "area" to area.toMap(), "deadbands" to RawFmt.DEADBANDS.mapValues {
                    if (it.value.rel > 0) mapOf("rel" to it.value.rel) else mapOf("abs" to it.value.abs) })
            recs = listOf(hdr) + enc.take()
            enc.loc = area.src                                         // next window's records
            RawFmt.checkProv(recs)?.let { error("raw record without provenance: ${RawFmt.json(it).take(120)}") }
            fullLog = ArrayList(full); full.clear()
            val d = utcDay(System.currentTimeMillis())
            if (d != day) { day = d; enc.keyframe(System.currentTimeMillis(), "day") }
            prefs(c).edit().putLong("last_window", w).apply()
        }
        val body = gzip(RawFmt.jsonl(recs))
        val sha = MessageDigest.getInstance("SHA-256").digest(body).joinToString("") { "%02x".format(it) }
        val q = qdir(c); q.mkdirs()
        val base = File(q, "$w-${sha.take(16)}")
        File(base.path + ".gz.tmp").apply { writeBytes(body); renameTo(File(base.path + ".gz")) }
        File(base.path + ".json").writeText(RawFmt.json(mapOf("window" to w, "cell" to area.cell, "sha256" to sha)))
        prefs(c).edit().putString("sha_$w", sha).apply()
        // Size of the change-based blob against a full-scan log of the same window.
        runCatching {
            val fullRaw = RawFmt.jsonl(fullLog)
            val line = RawFmt.json(mapOf("win" to w, "records" to recs.size, "delta_gz" to body.size, "delta_raw" to RawFmt.jsonl(recs).size,
                "full_gz" to gzip(fullRaw).size, "full_raw" to fullRaw.size, "obs" to fullLog.size))
            File(c.filesDir, "hone-node/raw_sizes.jsonl").appendText(line + "\n")
            prefs(c).edit().putString("last_sizes", line).apply()
        }
        Log.i(TAG, "window $w: ${recs.size} records, ${body.size} B, area ${area.src}")
        return sha
    }

    /** sha256 of window [w]'s raw blob, or "" (goes into SENSOR_SUMMARY batch_hash). */
    fun shaFor(ctx: Context, w: Long): String = prefs(ctx).getString("sha_$w", "") ?: ""

    fun lastSizes(ctx: Context): String? = prefs(ctx).getString("last_sizes", null)

    fun pruneShas(ctx: Context, nowW: Long) {
        val p = prefs(ctx); val e = p.edit()
        p.all.keys.filter { it.startsWith("sha_") }.forEach { k -> if ((k.removePrefix("sha_").toLongOrNull() ?: 0) < nowW - 40 * 96) e.remove(k) }
        e.apply()
    }

    private fun gzip(b: ByteArray): ByteArray = ByteArrayOutputStream().also { o -> GZIPOutputStream(o).use { it.write(b) } }.toByteArray()

}
