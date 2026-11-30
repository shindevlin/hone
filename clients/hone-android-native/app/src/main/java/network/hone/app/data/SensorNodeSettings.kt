package network.hone.app.data

import java.net.URI

/**
 * Explicit, non-secret settings required before sensor submission may be enabled.
 *
 * There are deliberately no account, device, or node defaults. App state must obtain
 * these values from the operator and inject them into the submission flow. Owner key
 * material is not part of this object; enrollment/revocation receive only a short-lived
 * [SensorSigner] callback for the individual operation.
 */
data class SensorNodeSettings(
    val chainId: String,
    val owner: String,
    val nodeUrl: String,
    val sensorIdPrefix: String,
) {
    init {
        require(chainId.isNotBlank()) { "chainId must not be blank" }
        require(owner.isNotBlank()) { "owner must not be blank" }
        require(sensorIdPrefix.isNotBlank()) { "sensorIdPrefix must not be blank" }
        require(nodeUrl.isNotBlank()) { "nodeUrl must not be blank" }
        val uri = runCatching { URI(nodeUrl) }.getOrNull()
        require(uri != null && uri.scheme in setOf("http", "https") && !uri.host.isNullOrBlank()) {
            "nodeUrl must be an absolute HTTP(S) URL"
        }
    }

    fun sensorId(channelId: String): String {
        require(channelId.isNotBlank()) { "channelId must not be blank" }
        return "$sensorIdPrefix-${ownerTag(owner)}-$channelId"
    }

    companion object {
        /** Owner part of a raw sensor id: the account name when it is plain, else 8 hex of its sha256.
         *  A phone whose account changes then enrols fresh ids instead of colliding with the old owner's. */
        fun ownerTag(owner: String): String {
            val o = owner.trim().lowercase()
            if (Regex("[a-z0-9_-]{1,24}").matches(o)) return o
            return java.security.MessageDigest.getInstance("SHA-256").digest(o.toByteArray()).take(4)
                .joinToString("") { "%02x".format(it) }
        }

        /** The other owner named by the node's "sensor 'x' is enrolled to 'a', not 'b'" refusal, else null. */
        fun enrolledToOther(body: String): String? =
            Regex("enrolled to '([^']+)'").find(body)?.groupValues?.get(1)
    }
}
