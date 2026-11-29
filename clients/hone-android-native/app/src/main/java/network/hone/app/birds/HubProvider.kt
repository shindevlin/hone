package network.hone.app.birds

import android.Manifest
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import network.hone.app.account.AccountStore
import network.hone.app.service.NodeService
import network.hone.app.sightings.Cells
import network.hone.app.sound.SoundSensing
import network.hone.app.telemetry.Telemetry

/**
 * The Hone hub provider. Partners (Birderlands and Fieldwork Scout, per the cross-collection
 * design) draw from Hone and hand it what the player collects on screen, so only Hone holds the
 * mic, GPS, Bluetooth scan and sensors. Guarded by network.hone.permission.READ_HEARD, which the
 * player grants from an Android prompt; writes also check the caller's package and release
 * certificate against the HubPartners allowlist.
 *
 *   content://<applicationId>.hub/read/birds?since=<epoch ms>  -> t, name, conf (0..100), cell (res 9 or null)
 *   content://<applicationId>.hub/read/status                   -> account, sound, listening, sensors, gps, ble
 *   insert content://<applicationId>.hub/register               <- what the partner collected (PartnerHeard)
 *
 * The old .heard authority stays as an alias (heard, account, register) so existing partner
 * builds keep working. Raw coordinates never leave Hone (positions go out as res-9 cells).
 * No audio, no keys.
 */
class HubProvider : ContentProvider() {
    override fun onCreate() = true

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, args: Array<out String>?, sort: String?): Cursor? {
        val ctx = context ?: return null
        val segs = uri.pathSegments
        return when {
            segs.size >= 2 && segs[0] == "read" && segs[1] == "birds" -> heard(ctx, uri.getQueryParameter("since")?.toLongOrNull() ?: 0L)
            segs.size >= 2 && segs[0] == "read" && segs[1] == "status" -> status(ctx)
            segs.size >= 1 && segs[0] == "heard" -> heard(ctx, uri.getQueryParameter("since")?.toLongOrNull() ?: 0L)
            segs.size >= 1 && segs[0] == "account" -> MatrixCursor(arrayOf("account", "handle", "referrer")).apply {
                addRow(arrayOf<Any?>(Telemetry.account(ctx), AccountStore.handle(ctx), AccountStore.referrer(ctx)))
            }
            else -> null
        }
    }

    private fun heard(ctx: Context, since: Long): Cursor =
        MatrixCursor(arrayOf("t", "name", "conf", "cell")).apply {
            Birds.heard(ctx).asSequence().filter { it.t > since }.take(5000).forEach { h ->
                val cell = if (h.lat != null && h.lon != null) Cells.cell(h.lat, h.lon, 9) else null
                addRow(arrayOf<Any?>(h.t, h.name, h.conf, cell))
            }
        }

    /** Which sensors Hone is running: mic sensing, the sensor node, GPS and Bluetooth-scan permission. */
    private fun status(ctx: Context): Cursor =
        MatrixCursor(arrayOf("account", "sound", "listening", "sensors", "gps", "ble")).apply {
            val granted = { p: String -> ctx.checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED }
            addRow(arrayOf<Any?>(
                Telemetry.account(ctx),
                if (SoundSensing.isEnabled(ctx)) 1 else 0,
                if (SoundSensing.live.value.listening) 1 else 0,
                if (NodeService.running) 1 else 0,
                if (granted(Manifest.permission.ACCESS_FINE_LOCATION)) 1 else 0,
                if (granted(Manifest.permission.BLUETOOTH_SCAN)) 1 else 0,
            ))
        }

    override fun getType(uri: Uri) = "vnd.android.cursor.dir/vnd.hone.${uri.lastPathSegment}"

    /**
     * content://<applicationId>.hub/register: one row the partner collected while it held the
     * microphone. Only an allowlisted partner (package + release certificate). A Uri means Hone
     * took the row (kept, held or rejected) and the partner may delete it; null means not now
     * (no Hone account yet), so it retries later.
     */
    override fun insert(uri: Uri, values: ContentValues?): Uri? {
        val ctx = context ?: return null
        if (uri.lastPathSegment != "register" || values == null) return null
        val partner = PartnerHeard.authorized(ctx, android.os.Binder.getCallingUid())
            ?: throw SecurityException("partner not allowlisted")
        return when (val r = PartnerHeard.take(ctx, values, partner.via)) {
            is PartnerHeard.Result.Taken -> uri.buildUpon().appendPath(Uri.encode(r.id)).build()
            PartnerHeard.Result.Later -> null
        }
    }
    override fun delete(uri: Uri, selection: String?, args: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<out String>?) = 0
}
