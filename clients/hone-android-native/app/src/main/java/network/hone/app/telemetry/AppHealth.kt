package network.hone.app.telemetry

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.PowerManager
import android.util.Log
import network.hone.app.BuildConfig
import network.hone.app.data.ChainHttp
import network.hone.app.data.CommitQueue
import network.hone.app.data.DeviceClock
import network.hone.app.data.FlipperEnroll
import network.hone.app.data.FlipperSync
import network.hone.app.data.HoneAnnounceScanner
import network.hone.app.data.MeshRadio
import network.hone.app.data.PhoneSensorId
import org.json.JSONObject

/**
 * Remote debugging from afar, without adb or Tailscale (Josh, 5 Dec 2026).
 *
 * [summary] is the carried-devices health: app version and commit, service uptime, the Flipper and
 * radio links, every queue, the last answer from each chain route and the last result per sensor.
 * No location, no message text, no keys, no tokens.
 *  - It rides in the signed device status (DeviceStatus "carry"), every 15 min, to honemesh.net.
 *  - When the owner turns it on (Settings, off by default), it is also committed to the chain every
 *    15 min as sensor <owner>/app-health-<phone prefix>: the summary is the batch (kept on the phone),
 *    its hash goes on chain signed by this phone's device key, value = readings waiting to be sent.
 *    Commits go through the durable queue, so a heartbeat written offline still lands later.
 */
object AppHealth {
    private const val TAG = "HoneHealth"
    private const val PERIOD_MS = 15 * 60_000L
    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_health", Context.MODE_PRIVATE)

    fun chainOn(ctx: Context) = prefs(ctx).getBoolean("chain", false)
    fun setChainOn(ctx: Context, on: Boolean) = prefs(ctx).edit().putBoolean("chain", on).apply()

    private fun ageS(ms: Long, now: Long): Long? = if (ms <= 0) null else (now - ms) / 1000
    private fun granted(ctx: Context, p: String) = ctx.checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    fun summary(ctx: Context, now: Long = System.currentTimeMillis()): Map<String, Any?> {
        val bt = runCatching { ctx.getSystemService(android.bluetooth.BluetoothManager::class.java)?.adapter?.isEnabled == true }.getOrDefault(false)
        val (relayPending, relayHeld) = HoneAnnounceScanner.queueCounts()
        val radio = MeshRadio.status
        val flippers = HoneAnnounceScanner.devices.value.values
        return linkedMapOf(
            "v" to 1, "kind" to "app_health", "ts" to now / 1000,
            "app" to mapOf("version" to BuildConfig.VERSION_NAME, "code" to BuildConfig.VERSION_CODE, "commit" to BuildConfig.GIT_COMMIT),
            "service_uptime_s" to ageS(Telemetry.serviceStartedMs, now),
            "bluetooth_on" to bt,
            "phone_time" to DeviceClock.phoneTime(ctx),
            "device_clocks" to DeviceClock.all(ctx),
            "permissions" to mapOf(
                "bluetooth_scan" to (Build.VERSION.SDK_INT < 31 || granted(ctx, Manifest.permission.BLUETOOTH_SCAN)),
                "bluetooth_connect" to (Build.VERSION.SDK_INT < 31 || granted(ctx, Manifest.permission.BLUETOOTH_CONNECT)),
                "notifications" to (Build.VERSION.SDK_INT < 33 || granted(ctx, Manifest.permission.POST_NOTIFICATIONS))),
            "battery_opt_exempt" to (ctx.getSystemService(PowerManager::class.java)?.isIgnoringBatteryOptimizations(ctx.packageName) == true),
            "flipper" to mapOf("scanning" to HoneAnnounceScanner.scanning, "head_sync" to FlipperSync.lastResult.take(80),
                "devices" to flippers.map { d -> mapOf("id" to d.deviceId.takeLast(4), "seen_s" to ageS(d.lastSeenMs, now),
                    "battery" to d.batteryPct, "relayed" to d.relayed, "queued" to d.queued, "mismatch" to d.historyMismatch) }),
            "radio" to mapOf("paired" to (MeshRadio.savedAddress(ctx) != null), "mac" to MeshRadio.savedAddress(ctx)?.takeLast(5),
                "node" to radio.node, "link" to radio.link, "connected_s" to ageS(radio.lastConnectMs, now),
                "packet_s" to ageS(radio.lastPacketMs, now), "packets" to radio.packets, "errors" to radio.errors,
                "error" to radio.lastError.ifEmpty { null }, "batch_s" to ageS(radio.lastBatchMs, now)),
            "queues" to mapOf("flipper_pending" to relayPending, "flipper_held" to relayHeld, "flipper_unverified" to HoneAnnounceScanner.parkedCount(), "relay_nearby" to HoneAnnounceScanner.relayNearby(ctx),
                "commits" to CommitQueue.depth(ctx), "commits_oldest_s" to CommitQueue.oldestAgeS(ctx),
                "commits_held" to CommitQueue.heldCount(ctx), "commits_rejected" to CommitQueue.rejectedCount(ctx),
                "commits_dropped" to CommitQueue.dropped),
            "routes" to ChainHttp.routes.map { (base, r) ->
                mapOf("route" to base, "status" to r.first, "error" to r.second.ifEmpty { null }, "age_s" to ageS(r.third, now)) },
            "sensors" to CommitQueue.last.map { (sid, l) ->
                mapOf("sensor" to sid, "status" to l.status, "error" to l.error.ifEmpty { null }, "age_s" to ageS(l.atMs, now)) },
        )
    }

    /** Commits waiting anywhere on this phone (the heartbeat's value). */
    fun waiting(ctx: Context): Int {
        val (p, h) = HoneAnnounceScanner.queueCounts()
        return p + h + CommitQueue.depth(ctx) + CommitQueue.heldCount(ctx)
    }

    @Volatile private var lastMs = 0L

    /** Service loop: the opt-in chain heartbeat, every 15 min. */
    fun maybeCommit(ctx: Context) {
        if (!chainOn(ctx) || Build.VERSION.SDK_INT < 33) return
        val now = System.currentTimeMillis()
        if (now - lastMs < PERIOD_MS) return
        val owner = Telemetry.account(ctx) ?: return
        lastMs = now
        val sid = "$owner/app-health-${PhoneSensorId.forThisPhone(ctx, null)}"
        if (!prefs(ctx).getBoolean("enrolled:$sid", false)) {
            // Turned on by the owner in Settings: register the sensor with the posting key on this phone.
            val pk = CommitQueue.devicePubkey(sid) ?: return
            if (FlipperEnroll.enrollRawIfMissing(ctx, sid, owner, "device_health", pk) || CommitQueue.deviceKeyOnChain(sid, pk) == true)
                prefs(ctx).edit().putBoolean("enrolled:$sid", true).apply()
        }
        val batch = JSONObject(Canonical.encode(summary(ctx, now) +
            network.hone.app.data.HeardAt.plain(ctx, network.hone.app.data.HeardAt.device(ctx, "internal"), now)))
        CommitQueue.commitBatch(ctx, sid, owner, batch, 1, value = waiting(ctx).toDouble())
        Log.i(TAG, "$sid: heartbeat queued")
    }
}
