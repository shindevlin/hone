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

    /** This phone as the relaying device. */
    fun device(ctx: Context, transport: String) =
        Observation.Device(Telemetry.deviceId(ctx), android.os.Build.MODEL ?: "android", transport)

    /** The phone's fix now (fresh = under 10 min old), as an Observation.Fix with its public grid cell. */
    private fun fixNow(ctx: Context): Pair<Observation.Fix?, Observation.Fix?> {
        val loc = SightingsEngine.lastFix() ?: return null to null
        val ageNs = SystemClock.elapsedRealtimeNanos() - loc.elapsedRealtimeNanos
        val acc = if (loc.hasAccuracy()) loc.accuracy else 9999f
        val res = minOf(if (atHome(ctx, loc)) HOME_RES else AWAY_RES, Cells.resFor(acc) ?: HOME_RES)
        val f = Observation.Fix(loc.latitude, loc.longitude, acc, ageNs / 1_000_000_000L, "phone_gnss",
            Cells.cell(loc.latitude, loc.longitude, res))
        return if (ageNs in 0..MAX_FIX_AGE_NS && loc.hasAccuracy()) f to f else null to f
    }

    /** Inside the owner's private home zone (centre + radius from Home, default 1 km)? */
    private fun atHome(ctx: Context, loc: Location): Boolean {
        val home = HomeState.home(ctx) ?: return false
        val r = if (home.third > 0f) home.third else Observation.DEFAULT_HOME_RADIUS_M
        return FloatArray(1).also { Location.distanceBetween(loc.latitude, loc.longitude, home.first, home.second, it) }[0] <= r
    }

    /**
     * Observation fields for a reading kept inside a batch on this phone (only the batch hash leaves it):
     * the exact fix in the clear, or no_fix with the last fix. Throws Observation.Missing like [stamp].
     */
    fun plain(ctx: Context, device: Observation.Device, observedAtMs: Long = System.currentTimeMillis(),
              clockId: String? = null, deviceTimeMs: Long? = null): Map<String, Any?> {
        if (observedAtMs <= 0) throw Observation.Missing("observed_at")
        if (device.id.isBlank() || device.model.isBlank() || device.transport.isBlank()) throw Observation.Missing("relaying device")
        val (fresh, last) = fixNow(ctx)
        fun m(f: Observation.Fix) = mapOf("lat" to f.lat, "lon" to f.lon, "acc_m" to f.accM.toInt(), "fix_age_s" to f.ageS, "src" to f.src)
        return linkedMapOf("observed_at" to observedAtMs,
            "device" to mapOf("id" to device.id, "model" to device.model, "transport" to device.transport),
            "relay" to mapOf("id" to Telemetry.deviceId(ctx), "model" to (android.os.Build.MODEL ?: "android")),
        ) + (if (fresh != null) mapOf("fix" to m(fresh)) else mapOf("no_fix" to true, "last_fix" to last?.let { m(it) })) +
            DeviceClock.fields(ctx, clockId, deviceTimeMs, System.currentTimeMillis())
    }

    /**
     * The signed envelope for a relayed record: when it was heard (observed_at), by which device, and where
     * (exact fix encrypted, grid cell public, or no_fix plus the last fix's age). Always made: a reading is
     * never relayed without them. A phone with no account signs with its anonymous relay key ([AnonRelayKey]) and
     * leaves gw out. Null only when signing fails.
     */
    fun stamp(ctx: Context, sensorId: String, batchHash: String, seq: Long?, rssi: Int?,
              transport: String = "ble", observedAtMs: Long = System.currentTimeMillis(),
              clockId: String? = null, deviceTimeMs: Long? = null): JSONObject? = runCatching {
        val gw = Telemetry.account(ctx)
        val (fresh, last) = fixNow(ctx)
        val home = (fresh ?: last)?.let { f -> atHome(ctx, Location("").apply { latitude = f.lat; longitude = f.lon }) } ?: true
        val (obs, secret) = Observation.build(observedAtMs, device(ctx, transport), fresh, last, home)
        secret?.let { FixKeys.keep(ctx, it) }
        val payload = linkedMapOf<String, Any?>(
            "v" to 2, "kind" to "heard_at", "sensor_id" to sensorId, "batch_hash" to batchHash, "seq" to seq,
            "loc_src" to "phone", "t" to observedAtMs / 1000, "acc_m" to fresh?.accM?.toInt(), "rssi" to rssi, "gw" to gw,
        )
        payload.putAll(obs)
        payload.putAll(DeviceClock.fields(ctx, clockId, deviceTimeMs, System.currentTimeMillis()))
        JSONObject(envelope(payload, gw?.let { Telemetry.signer(ctx, it) } ?: Telemetry.Signer("anon", AnonRelayKey.seed(ctx))))
    }.getOrNull()

    /** The signed heard_at envelope; key "posting"/"seat" for an account's phone, "anon" for a phone without one. */
    fun envelope(payload: Map<String, Any?>, s: Telemetry.Signer): Map<String, Any> =
        Canonical.envelope(Canonical.encode(payload.filterValues { it != null }), s.keyType, s.seed)
}

/**
 * Per-install anonymous relay key (Q25, 6 Dec): lets a phone with no Hone account still sign where and when it heard a
 * board. Ed25519, made on first use, sealed by a non-exportable Keystore key (hone-node/anon_relay.sealed). Never tied
 * to an account, never logged or exported; only its public key leaves the phone, inside heard_at.
 */
object AnonRelayKey {
    private const val ALIAS = "hone.anonrelay.wrap"

    @Synchronized
    fun seed(ctx: Context): ByteArray {
        val f = java.io.File(ctx.filesDir, "hone-node/anon_relay.sealed")
        if (f.exists()) return network.hone.app.telemetry.Vault.open(ALIAS, f.readBytes()) ?: error("anonymous relay key unwrap failed")
        val sk = ByteArray(32).also { java.security.SecureRandom().nextBytes(it) }
        f.parentFile?.mkdirs()
        val tmp = java.io.File(f.parentFile, f.name + ".tmp")
        tmp.writeBytes(network.hone.app.telemetry.Vault.seal(ALIAS, sk)); tmp.renameTo(f)
        return sk
    }
}

/** Per-day relay counts, sent with device status so what each phone carried can be seen remotely. */
object RelayStats {
    private fun p(ctx: Context) = ctx.getSharedPreferences("hone_relay_stats", Context.MODE_PRIVATE)
    private fun today() = java.time.LocalDate.now().toString()

    @Synchronized fun add(ctx: Context, key: String, n: Int = 1) {
        val p = p(ctx); val d = today()
        val e = p.edit()
        if (p.getString("day", null) != d) { e.clear(); e.putString("day", d) }
        e.putInt(key, (if (p.getString("day", null) == d) p.getInt(key, 0) else 0) + n).apply()
    }

    fun snapshot(ctx: Context): Map<String, Any?> = p(ctx).let { p ->
        mapOf("day" to p.getString("day", null), "heard" to p.getInt("heard", 0), "located" to p.getInt("located", 0),
            "accepted" to p.getInt("accepted", 0), "refused" to p.getInt("refused", 0), "board" to p.getInt("board", 0),
            "board_dropped" to p.getInt("board_dropped", 0), "unverified_dropped" to p.getInt("unverified_dropped", 0))
    }
}
