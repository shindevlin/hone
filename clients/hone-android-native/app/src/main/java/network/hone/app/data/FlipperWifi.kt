package network.hone.app.data

import android.content.Context
import android.util.Log
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import network.hone.app.fw.RpcSession
import network.hone.app.sightings.FindMy
import network.hone.app.sightings.IdKeys
import network.hone.app.sightings.RoleKeys
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Wi-Fi networks for the owner's HONE Flipper (firmware >= 2.4.0, hone_uplink.h). The Flipper uploads its
 * own signed commits over a saved network when no phone carries them.
 *
 * Only the owner's apps can talk to it: K_owner = HKDF(id_seed, "hone-wifi-owner-v1"), where
 * id_seed = HKDF(hide, "hone-id-seed" || device pubkey) is the seed the owner provisions at claim. Every app
 * holding the owner's hide key derives the same K_owner; nobody else can. Requests and replies are AES-256-GCM
 * files written and read over the Flipper RPC (bonded Bluetooth or USB):
 *   wifi.in  = "HWF2" | nonce12 | ct(104) | tag16, AAD "HWF2" | devid8
 *   wifi.out = "HWO2" | nonce12 | ct(584) | tag16, AAD "HWO2" | devid8
 *
 * Passwords go to the Flipper once and never come back: replies carry network names only. Nothing here is
 * ever uploaded, logged or put on chain.
 */
object FlipperWifi {
    private const val TAG = "HoneFlipperWifi"
    const val IN_PATH = "/ext/apps_data/hone/wifi.in"
    const val OUT_PATH = "/ext/apps_data/hone/wifi.out"
    const val SEED_PATH = "/ext/apps_data/hone/id_seed.sealed"
    const val REQ_LEN = 104
    const val REP_LEN = 584
    const val SSID_MAX = 32
    const val PASS_MAX = 64
    const val SAVED_MAX = 8

    const val OP_ADD = 1
    const val OP_DEL = 2
    const val OP_CLR = 3
    const val OP_LIST = 4
    const val OP_SCAN = 5
    const val NF_HOTSPOT = 1

    enum class Result(val code: Int, val text: String) {
        OK(0, "done"), BAD(1, "the Flipper did not accept the request"), REPLAY(2, "out of order, try again"),
        FULL(3, "the Flipper already has 8 networks; remove one first"), NOT_FOUND(4, "not saved on the Flipper"),
        NO_BOARD(5, "the Flipper's Wi-Fi board did not answer (it needs hone-esp 0.4.0)");
        companion object { fun of(c: Int) = values().firstOrNull { it.code == c } ?: BAD }
    }

    /** A network as the Flipper reports it: saved (LIST) or heard (SCAN). Never a password. */
    data class Net(val ssid: String, val rssi: Int, val secured: Boolean, val saved: Boolean, val hotspot: Boolean)

    data class Reply(val ts: Long, val op: Int, val result: Result, val nets: List<Net>)

    // ── pure protocol (unit tested) ──────────────────────────────────────────────────────────

    fun ownerKey(idSeed: ByteArray): ByteArray = IdKeys.hkdf(idSeed, ByteArray(0), "hone-wifi-owner-v1".toByteArray())

    /** Request plaintext. ssid/password as UTF-8 bytes; WPA needs 8..63 characters or 64 hex, "" = open. */
    fun request(ts: Long, op: Int, ssid: ByteArray = ByteArray(0), pass: ByteArray = ByteArray(0), flags: Int = 0): ByteArray {
        require(ssid.size <= SSID_MAX && pass.size <= PASS_MAX)
        val b = ByteBuffer.allocate(REQ_LEN).order(ByteOrder.LITTLE_ENDIAN)
        b.putInt(ts.toInt()).put(op.toByte()).put(ssid.size.toByte()).put(pass.size.toByte()).put(flags.toByte())
        b.put(ssid); b.position(8 + SSID_MAX); b.put(pass)
        return b.array()
    }

    fun validPassword(p: String): Boolean {
        val n = p.toByteArray().size
        return n == 0 || n in 8..63 || (n == 64 && p.all { it.isDigit() || it.lowercaseChar() in 'a'..'f' })
    }

    fun seal(key: ByteArray, magic: String, devId: ByteArray, pt: ByteArray, nonce: ByteArray = ByteArray(12).also { SecureRandom().nextBytes(it) }): ByteArray {
        val m = magic.toByteArray(Charsets.US_ASCII)
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, nonce))
        c.updateAAD(m + devId)
        return m + nonce + c.doFinal(pt)   // ct || tag16
    }

    fun open(key: ByteArray, magic: String, devId: ByteArray, box: ByteArray): ByteArray? = runCatching {
        val m = magic.toByteArray(Charsets.US_ASCII)
        require(box.size > 32 && box.copyOfRange(0, 4).contentEquals(m))
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, box.copyOfRange(4, 16)))
        c.updateAAD(m + devId)
        c.doFinal(box, 16, box.size - 16)
    }.getOrNull()

    fun parseReply(pt: ByteArray): Reply? {
        if (pt.size != REP_LEN) return null
        val b = ByteBuffer.wrap(pt).order(ByteOrder.LITTLE_ENDIAN)
        val ts = b.getInt(0).toLong() and 0xFFFFFFFFL
        val op = pt[4].toInt() and 0xFF
        val n = (pt[6].toInt() and 0xFF).coerceAtMost(16)
        val nets = (0 until n).mapNotNull { i ->
            val o = 8 + i * 36
            val sl = (pt[o].toInt() and 0xFF).coerceAtMost(SSID_MAX)
            if (sl == 0) return@mapNotNull null
            val f = pt[o + 2].toInt()
            Net(String(pt, o + 4, sl, Charsets.UTF_8), pt[o + 1].toInt(), f and 1 != 0, f and 2 != 0, f and 4 != 0)
        }
        return Reply(ts, op, Result.of(pt[5].toInt() and 0xFF), nets)
    }

    /** Android's Wi-Fi share text (the QR code payload), e.g. WIFI:S:Home;T:WPA;P:secret;; -> (ssid, password). */
    fun parseShare(text: String): Pair<String, String>? {
        val t = text.trim()
        if (!t.startsWith("WIFI:", ignoreCase = true)) return null
        val fields = HashMap<Char, String>()
        var i = 5
        while (i < t.length) {
            if (t[i] == ';') { i++; continue }
            if (i + 1 >= t.length || t[i + 1] != ':') break
            val k = t[i].uppercaseChar(); i += 2
            val v = StringBuilder()
            while (i < t.length && t[i] != ';') { if (t[i] == '\\' && i + 1 < t.length) i++; v.append(t[i]); i++ }
            fields[k] = v.toString()
        }
        val ssid = fields['S']?.takeIf { it.isNotEmpty() } ?: return null
        return ssid to (if (fields['T'].equals("nopass", true)) "" else fields['P'] ?: "")
    }

    // ── talking to the Flipper ───────────────────────────────────────────────────────────────

    private val tsLock = Any()

    /** A ts above every one this phone used; the Flipper answers REPLAY with its last one, and we go above. */
    private fun nextTs(ctx: Context, floor: Long = 0): Long = synchronized(tsLock) {
        val p = ctx.getSharedPreferences("hone_flipper_wifi", Context.MODE_PRIVATE)
        val t = maxOf(System.currentTimeMillis() / 1000, p.getLong("ts", 0) + 1, floor + 1)
        p.edit().putLong("ts", t).apply()
        t
    }

    sealed class Outcome {
        data class Done(val reply: Reply) : Outcome()
        data class Failed(val why: String) : Outcome()
    }

    /**
     * One request: makes sure the Flipper has the owner's seed, writes wifi.in, waits for wifi.out.
     * [devicePubHex] is the Flipper's ed25519 public key (from its verified announce).
     */
    suspend fun call(ctx: Context, devicePubHex: String, op: Int, ssid: String = "", pass: String = "", flags: Int = 0,
                     timeoutMs: Long = if (op == OP_SCAN) 120_000 else 30_000): Outcome =
        FlipperSync.linkLock.withLock { callLocked(ctx, devicePubHex, op, ssid, pass, flags, timeoutMs) }

    private suspend fun callLocked(ctx: Context, devicePubHex: String, op: Int, ssid: String, pass: String, flags: Int,
                                   timeoutMs: Long): Outcome {
        val pub = runCatching { FlipperSync.unhex(devicePubHex) }.getOrDefault(ByteArray(0))
        if (pub.size != 32) return Outcome.Failed("unknown Flipper key")
        val devId = pub.copyOfRange(0, 8)
        val s = RoleKeys.seedFor(ctx, pub) ?: return Outcome.Failed("this phone has no hide key; import it under Keys first")
        val key = ownerKey(s)
        s.fill(0)
        val ssidB = ssid.toByteArray(Charsets.UTF_8)
        val passB = pass.toByteArray(Charsets.UTF_8)
        if (ssidB.size > SSID_MAX || passB.size > PASS_MAX) return Outcome.Failed("name or password too long")
        val t = FlipperSync.connect(ctx, FlipperSync.hex(devId))
            ?: return Outcome.Failed("no link to the Flipper (pair it over Bluetooth or plug in USB)")
        try {
            val rpc = RpcSession(t)
            // The seed is derived, so writing it again changes nothing; a Flipper claimed before seeds existed needs it.
            FindMy.provisionBlob(ctx, pub)?.let { blob -> withTimeout(20_000) { rpc.writeFile(SEED_PATH, blob) { } } }
            var floor = 0L
            for (attempt in 0 until 2) {
                val pt = request(nextTs(ctx, floor), op, ssidB, passB, flags)
                val box = seal(key, "HWF2", devId, pt)
                pt.fill(0)
                runCatching { rpc.delete(OUT_PATH) }
                if (!withTimeout(20_000) { rpc.writeFile(IN_PATH, box) { } }) return Outcome.Failed("the Flipper refused the write")
                val deadline = System.currentTimeMillis() + timeoutMs
                var reply: Reply? = null
                while (reply == null && System.currentTimeMillis() < deadline) {
                    delay(1500)
                    val out = runCatching { rpc.readFile(OUT_PATH) }.getOrNull() ?: continue
                    runCatching { rpc.delete(OUT_PATH) }
                    reply = open(key, "HWO2", devId, out)?.let { parseReply(it) }
                        ?: return Outcome.Failed("the Flipper's answer did not open (is this your Flipper?)")
                }
                val r = reply ?: return Outcome.Failed(
                    if (op == OP_SCAN) "the Flipper did not answer (Wi-Fi board busy or missing)"
                    else "the Flipper did not answer (it needs firmware 2.4.0 or newer)")
                if (r.result == Result.REPLAY) { floor = r.ts; continue }
                return Outcome.Done(r)
            }
            return Outcome.Failed("out of order twice, try again")
        } catch (e: Exception) {
            Log.w(TAG, "wifi request failed: ${e.javaClass.simpleName}")   // never the network or the password
            return Outcome.Failed("link failed: ${e.message ?: e.javaClass.simpleName}")
        } finally {
            key.fill(0)
            passB.fill(0)
            runCatching { t.close() }
        }
    }
}
