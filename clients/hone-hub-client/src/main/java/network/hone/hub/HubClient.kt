package network.hone.hub

import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/** The partner owns the bound Ed25519 seat key. Implementations must never export the private key. */
interface SeatSigner {
    /** 32-byte Ed25519 public key, encoded as 64 lowercase hexadecimal characters. */
    val publicKeyHex: String
    /** Sign these exact UTF-8 bytes with the seat's Ed25519 private key. */
    fun sign(message: ByteArray): ByteArray
}

/** A row must remain in the partner's durable queue until the result says it was taken. */
data class BirdRow(val id: String, val timeMs: Long, val name: String, val cell: String,
                   val confidence: Int, val source: String, val level: String = "species")

sealed class SubmitResult {
    data class Taken(val response: String) : SubmitResult()
    data class Retry(val reason: String) : SubmitResult()
    data class Refused(val code: Int, val response: String) : SubmitResult()
}

/**
 * The partner's bridge to Hone (hone-hub-1123). When Hone is installed it is primary: rows are
 * handed to Hone's `.hub` provider (`.heard` kept as an alias) and Hone uploads them under the
 * player's Hone account. When Hone is absent, rows are signed with the partner's own bound seat
 * key and posted straight to the Hone network. Calls are synchronous: invoke on an I/O thread.
 * No key or raw coordinates are stored here.
 */
class HubClient(private val context: Context, private val partner: String) {
    init { require(partner == "birderlands" || partner == "fieldwork_scout") }

    private val packageName = "network.hone.app"
    private val hub = "$packageName.hub"
    private val heard = "$packageName.heard"
    private val pm get() = context.packageManager

    /** Package visibility is declared in the library manifest. */
    fun honeInstalled(): Boolean = try {
        @Suppress("DEPRECATION")
        pm.getPackageInfo(packageName, 0)
        true
    } catch (_: PackageManager.NameNotFoundException) { false }

    private fun authority(): String? = listOf(hub, heard).firstOrNull {
        @Suppress("DEPRECATION")
        pm.resolveContentProvider(it, 0)?.packageName == packageName
    }

    /** When Hone is present but unavailable or permission is missing, retain the row for retry. */
    fun submitBird(row: BirdRow, account: String, signer: SeatSigner): SubmitResult {
        require(row.id.isNotBlank() && row.id.length <= 60 && row.timeMs > 0 && row.name.isNotBlank())
        require(row.cell.isNotBlank() && row.confidence in 0..100 && row.source in setOf("active", "passive", "photo"))
        require(row.level in setOf("species", "genus", "group"))
        if (honeInstalled()) {
            val a = authority() ?: return SubmitResult.Retry("Hone provider unavailable")
            val values = ContentValues().apply {
                put("t", row.timeMs); put("name", row.name); put("cell", row.cell)
                put("conf", row.confidence); put("src", row.source); put("level", row.level); put("via", partner)
            }
            return try {
                val uri = context.contentResolver.insert(Uri.parse("content://$a/register"), values)
                when {
                    uri == null -> SubmitResult.Retry("Hone did not take row")
                    uri.lastPathSegment == "rejected" -> SubmitResult.Refused(0, "Hone rejected row")
                    else -> SubmitResult.Taken(uri.toString())
                }
            } catch (_: SecurityException) { SubmitResult.Retry("Hone permission or partner authorization required") }
              catch (_: RuntimeException) { SubmitResult.Retry("Hone provider unavailable") }
        }
        return postBird(row, account, signer)
    }

    /** Caller must close the returned cursor. A null cursor means unavailable, not an empty result. */
    fun readBirds(sinceMs: Long): Cursor? {
        val a = authority() ?: return null
        val path = if (a == heard) "heard" else "read/birds"
        return context.contentResolver.query(Uri.parse("content://$a/$path").buildUpon()
            .appendQueryParameter("since", sinceMs.toString()).build(), null, null, null, null)
    }

    /** Hone's finds read: columns t, name, conf, cell. Null when Hone is not present or not readable. */
    fun readFinds(sinceMs: Long): Cursor? = readBirds(sinceMs)

    /** Which sensors Hone is running: columns account, sound, listening, sensors, gps, ble. */
    fun readStatus(): Cursor? {
        val a = authority() ?: return null
        return query(Uri.parse("content://$a/read/status"))
    }

    /** Hone's account on this phone: columns account, handle, referrer. */
    fun readAccount(): Cursor? {
        val a = authority() ?: return null
        return query(Uri.parse("content://$a/account"))
    }

    private fun query(uri: Uri): Cursor? =
        context.contentResolver.query(uri, null, null, null, null)

    /**
     * The sensor endpoint (https://honemesh.net/api/devices/status): report that this device's
     * sensors are alive and where it is at a coarse cell, signed by the bound seat key. [device]
     * is the 16-hex device id (the seat pubkey prefix). [cell7] is an optional H3 cell at res <= 7.
     */
    fun submitStatus(account: String, signer: SeatSigner, device: String, cell7: String?): SubmitResult {
        require(account.isNotBlank() && signer.publicKeyHex.matches(Regex("[0-9a-f]{64}")))
        require(device.matches(Regex("[0-9a-f]{16}")))
        val ts = System.currentTimeMillis() / 1000
        val payload = JSONObject().put("kind", "device_status").put("account", account)
            .put("device", device).put("seat_pub", signer.publicKeyHex).put("ts", ts)
            .apply { cell7?.let { put("cell7", it) } }.toString()
        return post("https://honemesh.net/api/devices/status", payload, signer) { it.optBoolean("ok") }
    }

    /** Shared seat-signed POST. [accept] decides, from the JSON reply, whether the row was taken. */
    private fun post(url: String, payload: String, signer: SeatSigner, accept: (JSONObject) -> Boolean): SubmitResult {
        val signature = signer.sign(payload.toByteArray(Charsets.UTF_8))
        require(signature.size == 64) { "Ed25519 signature must be 64 bytes" }
        val envelope = JSONObject().put("payload", payload).put("key", "seat").put("pub", signer.publicKeyHex)
            .put("sig", signature.joinToString("") { "%02x".format(it.toInt() and 255) }).toString()
        return try {
            val conn = URL(url).openConnection() as HttpURLConnection
            try {
                conn.requestMethod = "POST"; conn.connectTimeout = 10_000; conn.readTimeout = 20_000
                conn.instanceFollowRedirects = false; conn.doOutput = true
                conn.setRequestProperty("Content-Type", "application/json")
                conn.outputStream.use { it.write(envelope.toByteArray(Charsets.UTF_8)) }
                val code = conn.responseCode
                val body = (if (code in 200..299) conn.inputStream else conn.errorStream)?.bufferedReader()?.use { it.readText().take(4096) } ?: ""
                when {
                    code in 200..299 -> {
                        val reply = runCatching { JSONObject(body) }.getOrNull()
                        if (reply != null && accept(reply)) SubmitResult.Taken(body)
                        else SubmitResult.Refused(code, "Indexer did not accept the row")
                    }
                    code == 429 || code >= 500 || code in 300..399 -> SubmitResult.Retry("HTTP $code")
                    else -> SubmitResult.Refused(code, body)
                }
            } finally { conn.disconnect() }
        } catch (_: java.io.IOException) { SubmitResult.Retry("Network unavailable") }
    }

    private fun postBird(row: BirdRow, account: String, signer: SeatSigner): SubmitResult {
        require(account.isNotBlank())
        require(signer.publicKeyHex.matches(Regex("[0-9a-f]{64}")))
        val species = JSONObject().put("name", row.name).put("conf_q8", row.confidence * 255 / 100)
            .put("frames", 1).put("t", row.timeMs / 1000).put("via", partner)
            .put("src", row.source).put("level", row.level)
        val sid = MessageDigest.getInstance("SHA-256").digest((signer.publicKeyHex + ":" + row.id).toByteArray(Charsets.UTF_8))
            .joinToString("") { "%02x".format(it.toInt() and 255) }
        val payload = JSONObject().put("v", 1).put("sid", sid).put("window", row.timeMs / 900_000)
            .put("cell", row.cell).put("model", partner).put("source", "phone")
            .put("species", JSONArray().put(species)).put("account", account).put("show_name", false).toString()
        // stored: a new sighting row; deduped: merged into an existing (account, minute, name,
        // cell) row and its via recorded. Either way the network took the row.
        return post("https://honemesh.net/api/birds/sightings", payload, signer) {
            it.optBoolean("ok") && (it.optInt("stored", 0) > 0 || it.optInt("deduped", 0) > 0)
        }
    }
}
