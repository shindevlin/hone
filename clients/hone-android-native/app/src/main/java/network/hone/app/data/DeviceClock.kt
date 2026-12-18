package network.hone.app.data

import android.content.Context
import android.os.SystemClock
import android.provider.Settings
import network.hone.app.sightings.SightingsEngine
import org.json.JSONArray
import org.json.JSONObject

/**
 * How far each carried device's own clock is from this phone's (Josh 2026-12-05: "stamp the time it thinks
 * and also have the phone time ... tell us how much the flipper deviates"). Every signed device time the phone
 * hears (a Flipper announce's rtc_unix, a radio packet's rx_time) is a sample: offset = device_time - received_at.
 *
 * A frame heard late (a re-broadcast announce, a radio's stored packets on reconnect) only makes the offset more
 * negative, so the estimate is the largest offset among the recent samples (the NTP minimum-delay idea). Drift is
 * the estimate's slope against an anchor at least an hour old; a jump over a minute (clock set, reboot) restarts it.
 * Flipper RTCs keep local time: [localClock] splits the offset into a time zone (whole 15 min) and the error.
 */
object DeviceClock {
    private const val WINDOW = 20
    private const val JUMP_MS = 60_000L
    private const val MIN_SPAN_MS = 3_600_000L
    private const val DAY_MS = 86_400_000.0

    object Pure {
        /** Fold one sample into the stored state (null = first). Returns the new state. */
        fun update(prev: JSONObject?, deviceMs: Long, receivedMs: Long, localClock: Boolean): JSONObject {
            val off = deviceMs - receivedMs
            val s = prev ?: JSONObject()
            val win = s.optJSONArray("win") ?: JSONArray()
            val oldEst = if (s.has("est")) s.getLong("est") else null
            if (oldEst != null && off - oldEst > JUMP_MS) {           // clock was set forward: start over
                while (win.length() > 0) win.remove(0); s.remove("anchor_t"); s.remove("anchor_est")
            }
            win.put(off)
            while (win.length() > WINDOW) win.remove(0)
            val est = (0 until win.length()).maxOf { win.getLong(it) }
            if (oldEst != null && oldEst - est > JUMP_MS && win.length() == WINDOW) {   // set back, window full of new
                s.remove("anchor_t"); s.remove("anchor_est")
            }
            if (!s.has("anchor_t") && win.length() >= 3) { s.put("anchor_t", receivedMs); s.put("anchor_est", est) }
            s.put("win", win).put("est", est).put("n", s.optInt("n") + 1)
                .put("last_device", deviceMs).put("last_received", receivedMs)
            val span = receivedMs - s.optLong("anchor_t", receivedMs)
            if (span >= MIN_SPAN_MS) s.put("drift_ms_day", Math.round((est - s.getLong("anchor_est")) * DAY_MS / span))
            else s.remove("drift_ms_day")
            if (localClock) {
                val tz = Math.round(est / 900_000.0).toInt() * 15
                s.put("tz_min", tz).put("error_ms", est - tz * 60_000L)
            } else s.put("error_ms", est)
            return s
        }

        /** The public summary (no sample window). */
        fun summary(s: JSONObject): Map<String, Any?> = linkedMapOf(
            "offset_ms" to s.optLong("est"), "error_ms" to s.optLong("error_ms"),
            "tz_min" to (if (s.has("tz_min")) s.getInt("tz_min") else null),
            "drift_ms_day" to (if (s.has("drift_ms_day")) s.getLong("drift_ms_day") else null),
            "samples" to s.optInt("n"),
        )

        /** Device time read back as UTC with the current estimate (null if no estimate yet). */
        fun toUtc(s: JSONObject?, deviceMs: Long): Long? = s?.takeIf { it.has("est") }?.let { deviceMs - it.getLong("est") }
    }

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_clock", Context.MODE_PRIVATE)
    private fun state(ctx: Context, id: String) = prefs(ctx).getString(id, null)?.let { runCatching { JSONObject(it) }.getOrNull() }

    @Synchronized
    fun sample(ctx: Context, id: String, deviceMs: Long, receivedMs: Long = System.currentTimeMillis(), localClock: Boolean = false) {
        if (deviceMs <= 0) return
        prefs(ctx).edit().putString(id, Pure.update(state(ctx, id), deviceMs, receivedMs, localClock).toString()).apply()
    }

    fun summary(ctx: Context, id: String): Map<String, Any?>? = state(ctx, id)?.let { Pure.summary(it) }

    fun toUtc(ctx: Context, id: String, deviceMs: Long): Long? = Pure.toUtc(state(ctx, id), deviceMs)

    /** Every device's clock, for the health report. */
    fun all(ctx: Context): Map<String, Any?> = prefs(ctx).all.keys.sorted().associateWith { summary(ctx, it) }

    /**
     * This phone's own time: "network" when Android sets it automatically, else "manual", and how far it is from
     * GNSS time when there is a GPS fix under 10 minutes old (positive = phone ahead).
     */
    fun phoneTime(ctx: Context): Map<String, Any?> {
        val auto = runCatching { Settings.Global.getInt(ctx.contentResolver, Settings.Global.AUTO_TIME) == 1 }.getOrDefault(false)
        val loc = SightingsEngine.lastFix()?.takeIf { it.provider == "gps" }
        val ageMs = loc?.let { (SystemClock.elapsedRealtimeNanos() - it.elapsedRealtimeNanos) / 1_000_000 }
        val gnss = if (loc != null && ageMs != null && ageMs in 0..600_000) (System.currentTimeMillis() - ageMs) - loc.time else null
        return linkedMapOf("src" to if (auto) "network" else "manual", "gnss_offset_ms" to gnss)
    }

    /** Fields for a reading: the device's own time (if the frame had one), when the phone got it, and the clocks. */
    fun fields(ctx: Context, id: String?, deviceTimeMs: Long?, receivedAtMs: Long): Map<String, Any?> = linkedMapOf(
        "device_time" to deviceTimeMs, "received_at" to receivedAtMs,
        "clock" to id?.let { summary(ctx, it) }, "phone_time" to phoneTime(ctx),
    )
}
