package network.hone.app.data

import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * What every reading this phone relays or makes must say (Josh, 5 Dec 2026, mandatory):
 *  - observed_at: when it was taken (UTC ms), not when it was posted, so a backlog never looks live;
 *  - device: which device heard it (id, model) and over what (ble, usb, mesh);
 *  - where: a GPS fix taken at that time, or no_fix:true plus the last known fix and its age.
 * [build] refuses (throws) when any of the three is missing.
 *
 * Privacy (Josh, 5 Dec): the public part carries only the grid cell. The exact fix is encrypted with a
 * fresh key per reading (fix_enc, AES-GCM). Outside the owner's home zone the key is released 24 h after
 * observed_at (reveal_after); inside it the key is never released, so the place stays blurred for good.
 */
object Observation {
    const val REVEAL_DELAY_MS = 24 * 3600_000L
    const val DEFAULT_HOME_RADIUS_M = 1000f

    data class Device(val id: String, val model: String, val transport: String)
    data class Fix(val lat: Double, val lon: Double, val accM: Float, val ageS: Long, val src: String, val cell: String?)
    /** The secret half of a reading: the key that opens fix_enc, and when (if ever) it may be published. */
    data class Secret(val keyId: String, val key: ByteArray, val revealAfterMs: Long?)

    class Missing(what: String) : IllegalArgumentException("reading refused: no $what")

    fun keyId(key: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(key).joinToString("") { "%02x".format(it) }.take(32)

    fun encrypt(key: ByteArray, plain: String, iv: ByteArray = ByteArray(12).also { SecureRandom().nextBytes(it) }): String {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, iv))
        return Base64.getEncoder().encodeToString(iv + c.doFinal(plain.toByteArray()))
    }

    fun decrypt(key: ByteArray, enc: String): String {
        val b = Base64.getDecoder().decode(enc)
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, b.copyOfRange(0, 12)))
        return String(c.doFinal(b.copyOfRange(12, b.size)))
    }

    /**
     * The observation fields to sign into a reading (merged into the heard_at payload or a batch reading),
     * plus the secret to keep on the phone. [fix] null = no fresh fix: [lastFix] (may be null too) is used.
     */
    fun build(observedAtMs: Long, device: Device?, fix: Fix?, lastFix: Fix?, atHome: Boolean,
              key: ByteArray = ByteArray(32).also { SecureRandom().nextBytes(it) }): Pair<Map<String, Any?>, Secret?> {
        if (observedAtMs <= 0) throw Missing("observed_at")
        if (device == null || device.id.isBlank() || device.model.isBlank() || device.transport.isBlank()) throw Missing("relaying device")
        val out = linkedMapOf<String, Any?>(
            "observed_at" to observedAtMs,
            "device" to mapOf("id" to device.id, "model" to device.model, "transport" to device.transport),
        )
        val f = fix ?: lastFix
        if (fix == null) {
            out["no_fix"] = true
            out["last_fix_age_s"] = lastFix?.ageS
        }
        if (f == null) return out to null     // no fix ever: said plainly, nothing to encrypt
        f.cell?.let { out["cell"] = it }
        val plain = org.json.JSONObject(mapOf("lat" to f.lat, "lon" to f.lon, "acc_m" to f.accM.toDouble(),
            "fix_age_s" to f.ageS, "src" to f.src, "observed_at" to observedAtMs)).toString()
        val id = keyId(key)
        out["fix_enc"] = encrypt(key, plain)
        out["fix_key_id"] = id
        val reveal = if (atHome) null else observedAtMs + REVEAL_DELAY_MS
        out["reveal_after"] = reveal
        return out to Secret(id, key, reveal)
    }
}
