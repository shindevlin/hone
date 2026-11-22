package network.hone.app.data

import android.content.Context
import android.location.Location
import android.os.SystemClock
import network.hone.app.home.HomeState
import network.hone.app.sightings.Cells
import network.hone.app.sightings.SightingsEngine
import network.hone.app.telemetry.Canonical
import network.hone.app.telemetry.Telemetry
import org.json.JSONObject

/**
 * Where this phone heard a relayed record (Josh 2026-11-22: "the phones gps should be the location,
 * that's why we tie them together"). A signed envelope from the relaying phone: the device's own
 * signature is untouched, the phone vouches for the place. Precise (res 9) away from home, res 7 at
 * home, never finer than the fix accuracy. No fresh fix, no stamp: a place is never invented.
 */
object HeardAt {
    private const val MAX_FIX_AGE_NS = 600_000_000_000L // 10 min
    private const val AWAY_RES = 9
    private const val HOME_RES = 7

    fun stamp(ctx: Context, sensorId: String, batchHash: String, seq: Long?, rssi: Int?): JSONObject? = runCatching {
        val fix = SightingsEngine.lastFix() ?: return null
        val age = SystemClock.elapsedRealtimeNanos() - fix.elapsedRealtimeNanos
        if (age < 0 || age > MAX_FIX_AGE_NS) return null
        val acc = if (fix.hasAccuracy()) fix.accuracy else return null
        val finest = Cells.resFor(acc) ?: return null
        val home = HomeState.home(ctx)
        val atHome = home != null && FloatArray(1).also {
            Location.distanceBetween(fix.latitude, fix.longitude, home.first, home.second, it)
        }[0] <= home.third
        val res = minOf(if (atHome) HOME_RES else AWAY_RES, finest)
        val cell = Cells.cell(fix.latitude, fix.longitude, res) ?: return null
        val gw = Telemetry.account(ctx) ?: return null
        val payload = linkedMapOf<String, Any?>(
            "v" to 1, "kind" to "heard_at", "sensor_id" to sensorId, "batch_hash" to batchHash, "seq" to seq,
            "cell" to cell, "loc_src" to "phone", "t" to fix.time / 1000, "acc_m" to acc.toInt(), "rssi" to rssi,
            "gw" to gw,
        ).filterValues { it != null }
        val s = Telemetry.signer(ctx, gw)
        JSONObject(Canonical.envelope(Canonical.encode(payload), s.keyType, s.seed))
    }.getOrNull()
}

/** Per-day relay counts, sent with device status so what each phone carried can be seen remotely. */
object RelayStats {
    private fun p(ctx: Context) = ctx.getSharedPreferences("hone_relay_stats", Context.MODE_PRIVATE)
    private fun today() = java.time.LocalDate.now().toString()

    @Synchronized fun add(ctx: Context, key: String) {
        val p = p(ctx); val d = today()
        val e = p.edit()
        if (p.getString("day", null) != d) { e.clear(); e.putString("day", d) }
        e.putInt(key, (if (p.getString("day", null) == d) p.getInt(key, 0) else 0) + 1).apply()
    }

    fun snapshot(ctx: Context): Map<String, Any?> = p(ctx).let { p ->
        mapOf("day" to p.getString("day", null), "heard" to p.getInt("heard", 0), "located" to p.getInt("located", 0),
            "accepted" to p.getInt("accepted", 0), "refused" to p.getInt("refused", 0))
    }
}
