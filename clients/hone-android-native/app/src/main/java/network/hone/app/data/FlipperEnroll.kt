package network.hone.app.data

import android.content.Context
import network.hone.app.sightings.RoleKeys
import org.bouncycastle.crypto.params.Ed25519PrivateKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import org.json.JSONObject

/**
 * "Enroll missing sensors": a Flipper signs commits for six sensor ids (flipper-<devid>-<group>). The chain
 * verifies a commit against the device key enrolled for that sensor id; without one it checks the owner's
 * posting key instead and refuses the Flipper's signature. This registers what is missing, signed on this
 * phone with the owner's posting key, after the owner confirms:
 *   SENSOR_REGISTER     when GET /api/sensor/:id is 404 (the node's sensor record)
 *   SENSOR_KEY_REGISTER when the record has no device key (SensorCommitClient.enrollDevice)
 */
object FlipperEnroll {
    data class Need(val group: Int, val register: Boolean, val key: Boolean)

    fun sensorId(devId: String, group: Int) = "flipper-$devId-${FlipperSync.GROUPS[group]}"

    /** Groups that need something; null if no node answered. */
    fun missing(devId: String): List<Need>? {
        val out = ArrayList<Need>()
        for (g in FlipperSync.GROUPS.indices) {
            val (code, body) = ChainHttp.getWithCode("/api/sensor/${sensorId(devId, g)}") ?: return null
            when {
                code == 404 -> out.add(Need(g, register = true, key = true))
                code in 200..299 -> {
                    val pk = runCatching { JSONObject(body ?: "").optString("device_pubkey") }.getOrDefault("")
                    if (pk.length != 64) out.add(Need(g, register = false, key = true))
                }
                else -> return null
            }
        }
        return out
    }

    /** The device key to enroll: the one already enrolled for another group, else the verified announce's. */
    fun devicePubkey(devId: String): String? {
        for (g in FlipperSync.GROUPS.indices) {
            val (code, body) = ChainHttp.getWithCode("/api/sensor/${sensorId(devId, g)}") ?: continue
            if (code !in 200..299) continue
            val pk = runCatching { JSONObject(body ?: "").optString("device_pubkey") }.getOrDefault("")
            if (pk.length == 64 && pk.startsWith(devId)) return pk
        }
        return HoneAnnounceScanner.devices.value[devId]?.takeIf { it.signatureOk }?.pubkey?.takeIf { it.startsWith(devId) }
    }

    /** The chain's SENSOR_REGISTER signing message (hone-node tx.rs canonical_signing_message; location null). */
    fun registerMessage(sensorId: String, owner: String, type: String): String =
        "{\"chain_id\":\"hone\",\"type\":\"SENSOR_REGISTER\",\"sensor_id\":\"$sensorId\",\"owner\":\"$owner\"," +
            "\"sensor_type\":\"$type\",\"location\":null,\"signed_by\":\"$owner\"}"

    internal fun signer(seed: ByteArray) = SensorSigner { msg ->
        Ed25519Signer().run { init(true, Ed25519PrivateKeyParameters(seed, 0)); update(msg, 0, msg.size); generateSignature() }
    }

    /** Runs after the owner confirmed. Returns one line per sensor. Never logs the key. */
    fun enroll(ctx: Context, devId: String, owner: String, needs: List<Need>): List<String> {
        val seed = RoleKeys.get(ctx, "posting") ?: return listOf("No posting key on this phone: import it under Keys first.")
        if (network.hone.app.telemetry.Telemetry.postingState(ctx, owner) == "mismatch")
            return listOf("This phone's posting key is not $owner's posting key on chain.")
        val pk = devicePubkey(devId) ?: return listOf("This Flipper's device key is not known yet: bring it close so its announce is heard.")
        val transport = NodeSensorTransport(ChainHttp.PUBLIC_BASE)
        val client = SensorCommitClient("hone", transport)
        val sign = signer(seed)
        val out = ArrayList<String>()
        for (n in needs) {
            val sid = sensorId(devId, n.group)
            val type = FlipperSync.TYPES[n.group]
            if (n.register) {
                val sig = sign.sign(registerMessage(sid, owner, type).toByteArray()).joinToString("") { "%02x".format(it) }
                val body = JSONObject().put("sensor_id", sid).put("owner", owner).put("sensor_type", type)
                    .put("location", JSONObject.NULL).put("metadata", JSONObject().put("device", "flipper")).put("signature", sig)
                val r = runCatching { transport.post("/api/sensor/register", body.toString()) }.getOrNull()
                if (r == null || !r.accepted) { out.add("$sid: register refused ${r?.status ?: "offline"} ${r?.body?.take(120) ?: ""}"); continue }
            }
            val r = runCatching { client.enrollDevice(sid, owner, pk, sign) }.getOrNull()
            if (r != null && r.accepted) BoardRelay.fresh(ctx, sid)
            out.add(if (r != null && r.accepted) "$sid: enrolled (lands at the next seal)" else "$sid: key refused ${r?.status ?: "offline"} ${r?.body?.take(120) ?: ""}")
        }
        return out
    }

    /**
     * Best effort, once per id: a raw phone sensor id this owner has not enrolled yet (404) is registered and its
     * device key enrolled, signed with the owner's posting key. An id that exists (any owner) is left alone:
     * another owner's key is never touched. Returns true when something was submitted.
     */
    fun enrollRawIfMissing(ctx: Context, sid: String, owner: String, type: String, devicePubkeyHex: String): Boolean {
        // ids like "josh/mesh-1ba689b0-phone" carry a slash: encode it so it stays one path segment
        val (code, _) = ChainHttp.getWithCode("/api/sensor/" + java.net.URLEncoder.encode(sid, "UTF-8")) ?: return false
        if (code != 404) return false
        val seed = RoleKeys.get(ctx, "posting") ?: return false
        if (network.hone.app.telemetry.Telemetry.postingState(ctx, owner) == "mismatch") return false
        val transport = NodeSensorTransport(ChainHttp.PUBLIC_BASE)
        val sign = signer(seed)
        val sig = sign.sign(registerMessage(sid, owner, type).toByteArray()).joinToString("") { "%02x".format(it) }
        val body = JSONObject().put("sensor_id", sid).put("owner", owner).put("sensor_type", type)
            .put("location", JSONObject.NULL).put("metadata", JSONObject().put("device", "phone")).put("signature", sig)
        val r = runCatching { transport.post("/api/sensor/register", body.toString()) }.getOrNull()
        if (r == null || !r.accepted) return false
        return (runCatching { SensorCommitClient("hone", transport).enrollDevice(sid, owner, devicePubkeyHex, sign) }.getOrNull()?.accepted == true)
            .also { if (it) BoardRelay.fresh(ctx, sid) }
    }
}
