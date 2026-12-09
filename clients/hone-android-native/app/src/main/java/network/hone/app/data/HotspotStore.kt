package network.hone.app.data

import android.bluetooth.BluetoothManager
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.provider.Settings
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * "This phone's hotspot": the SSID and password of this phone's own hotspot, so the owner's Flipper(s) can
 * upload over it when Bluetooth pickup fails. Saved once, wrapped by a non-exportable AndroidKeyStore key
 * (files/hone-node/hotspot.wrapped), and sent to every Flipper of the owner, tagged as a hotspot: by hand with
 * one tap, and by itself the first time this phone hears a new Flipper of the same owner.
 * Never uploaded, logged or put on chain.
 */
object HotspotStore {
    private const val TAG = "HoneHotspot"
    private const val ALIAS = "hone.hotspot.wrap"
    private const val RETRY_MS = 30 * 60_000L
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val lastTry = HashMap<String, Long>()

    data class Hotspot(val ssid: String, val pass: String)

    private fun file(ctx: Context) = File(ctx.filesDir, "hone-node/hotspot.wrapped")
    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_hotspot", Context.MODE_PRIVATE)

    private fun wrapKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256).build())
            generateKey()
        }
    }

    @Synchronized
    fun get(ctx: Context): Hotspot? = runCatching {
        val f = file(ctx)
        if (!f.exists()) return null
        val b = f.readBytes()
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, wrapKey(), GCMParameterSpec(128, b.copyOfRange(0, 12)))
        val j = JSONObject(String(c.doFinal(b, 12, b.size - 12)))
        Hotspot(j.getString("s"), j.getString("p"))
    }.onFailure { Log.w(TAG, "hotspot unwrap failed") }.getOrNull()

    @Synchronized
    fun save(ctx: Context, h: Hotspot) {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, wrapKey())
        val ct = c.doFinal(JSONObject().put("s", h.ssid).put("p", h.pass).toString().toByteArray())
        file(ctx).apply { parentFile?.mkdirs() }.writeBytes(c.iv + ct)
        prefs(ctx).edit().remove("sent").apply()   // a changed hotspot goes to every Flipper again
    }

    @Synchronized
    fun forget(ctx: Context) {
        file(ctx).delete()
        prefs(ctx).edit().remove("sent").apply()
    }

    /** Short fingerprint of the saved hotspot, so a change is sent again. Not reversible, never shown. */
    private fun version(h: Hotspot): String =
        MessageDigest.getInstance("SHA-256").digest((h.ssid + "\u0000" + h.pass).toByteArray()).take(4).joinToString("") { "%02x".format(it) }

    fun sentTo(ctx: Context, devId: String): Boolean {
        val h = get(ctx) ?: return false
        return "$devId:${version(h)}" in (prefs(ctx).getStringSet("sent", emptySet()) ?: emptySet())
    }

    /** Sends the saved hotspot to one Flipper now. */
    suspend fun send(ctx: Context, devicePubHex: String): FlipperWifi.Outcome {
        val h = get(ctx) ?: return FlipperWifi.Outcome.Failed(ctx.getString(network.hone.app.R.string.dev_wf_no_hotspot))
        val out = FlipperWifi.call(ctx, devicePubHex, FlipperWifi.OP_ADD, h.ssid, h.pass, FlipperWifi.NF_HOTSPOT)
        if (out is FlipperWifi.Outcome.Done && out.reply.result == FlipperWifi.Result.OK) {
            val p = prefs(ctx)
            val set = (p.getStringSet("sent", emptySet()) ?: emptySet()).filterNot { it.startsWith(devicePubHex.take(16) + ":") }.toSet()
            p.edit().putStringSet("sent", set + "${devicePubHex.take(16)}:${version(h)}").apply()
        }
        return out
    }

    /** Owner's Flipper heard (FlipperSync.onAnnounce): send the hotspot once if it does not have it yet. */
    fun maybeSend(ctx: Context, d: HoneDevice) {
        if (d.pubkey.length != 64 || get(ctx) == null || sentTo(ctx, d.deviceId)) return
        val now = System.currentTimeMillis()
        synchronized(lastTry) {
            if (now - (lastTry[d.deviceId] ?: 0L) < RETRY_MS) return
            lastTry[d.deviceId] = now
        }
        val app = ctx.applicationContext
        scope.launch {
            val r = runCatching { send(app, d.pubkey) }.getOrNull()
            Log.i(TAG, "hotspot to flipper ${d.deviceId.take(6)}: " +
                if (r is FlipperWifi.Outcome.Done) r.reply.result.name else (r as? FlipperWifi.Outcome.Failed)?.why ?: "error")
        }
    }

    // ── filling the form ─────────────────────────────────────────────────────────────────────

    /**
     * The hotspot settings, when the phone lets an app read them. Stock Android does not (the API needs a
     * system permission and throws or returns nothing); a few OEM builds answer. Never logged.
     */
    fun readSystem(ctx: Context): Hotspot? {
        val wm = ctx.applicationContext.getSystemService(WifiManager::class.java) ?: return null
        runCatching {   // Android 11+: SoftApConfiguration (system API)
            val cfg = WifiManager::class.java.getMethod("getSoftApConfiguration").invoke(wm) ?: return@runCatching null
            val ssid = (cfg.javaClass.getMethod("getSsid").invoke(cfg) as? String)?.trim('"')
            val pass = cfg.javaClass.getMethod("getPassphrase").invoke(cfg) as? String
            if (!ssid.isNullOrEmpty() && pass != null) return Hotspot(ssid, pass)
        }
        runCatching {   // before Android 11: WifiConfiguration
            val cfg = WifiManager::class.java.getMethod("getWifiApConfiguration").invoke(wm) as? android.net.wifi.WifiConfiguration
            @Suppress("DEPRECATION")
            val ssid = cfg?.SSID?.trim('"')
            @Suppress("DEPRECATION")
            val pass = cfg?.preSharedKey?.trim('"')
            if (!ssid.isNullOrEmpty() && pass != null) return Hotspot(ssid, pass)
        }
        return null
    }

    /** Most phones name their hotspot after the device name. Editable in the form. */
    fun likelyName(ctx: Context): String =
        runCatching { Settings.Global.getString(ctx.contentResolver, "device_name") }.getOrNull()?.takeIf { it.isNotBlank() }
            ?: runCatching { ctx.getSystemService(BluetoothManager::class.java)?.adapter?.name }.getOrNull()?.takeIf { it.isNotBlank() }
            ?: android.os.Build.MODEL

    /** Opens the phone's hotspot settings so the owner can copy the password (falls back to network settings). */
    fun openSettings(ctx: Context) {
        val tries = listOf(
            Intent().setClassName("com.android.settings", "com.android.settings.TetherSettings"),
            Intent("android.settings.TETHER_SETTINGS"),
            Intent(Settings.ACTION_WIRELESS_SETTINGS),
        )
        for (i in tries) {
            if (runCatching { ctx.startActivity(i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.isSuccess) return
        }
    }
}
