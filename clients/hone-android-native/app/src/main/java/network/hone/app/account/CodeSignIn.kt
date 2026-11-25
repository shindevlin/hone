package network.hone.app.account

import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL

/**
 * Sign in with an emailed 6-digit code (no password). Self-contained so a game can copy this one file
 * until hone-hub-client exists; it needs only org.json and the Hone accounts API address.
 *
 *   CodeSignIn.start(api, email, lang)                         // always succeeds: never says whether the email has an account
 *   val r = CodeSignIn.finish(api, email, code, seat, extra)   // {token, user, new}
 *
 * `seat` is the device-key proof {"payload","key":"seat","pub","sig"} (payload kind "seat_link"; see AccountStore.seatProof).
 * `extra` carries what a NEW account needs: consent=true, consent_text, ref, name, kind/business, and the optional
 * "chain" proof. Failures throw Failure with a message that is safe to show.
 */
object CodeSignIn {
    class Failure(message: String) : Exception(message)

    fun start(api: String, email: String, lang: String) {
        post("$api/code/start", JSONObject().put("email", email.trim()).put("lang", lang))
    }

    fun finish(api: String, email: String, code: String, seat: JSONObject, extra: JSONObject = JSONObject()): JSONObject {
        val body = JSONObject(extra.toString()).put("email", email.trim()).put("code", code.filter(Char::isDigit)).put("seat", seat)
        return post("$api/code/finish", body)
    }

    private fun post(url: String, body: JSONObject): JSONObject {
        val c = (URL(url).openConnection() as HttpURLConnection).apply {
            requestMethod = "POST"; connectTimeout = 10_000; readTimeout = 20_000; doOutput = true
            setRequestProperty("Content-Type", "application/json"); setRequestProperty("User-Agent", "HONE-app/1.0")
        }
        try {
            c.outputStream.use { it.write(body.toString().toByteArray()) }
            val code = c.responseCode
            val text = (if (code < 400) c.inputStream else c.errorStream)?.bufferedReader()?.use { it.readText() }.orEmpty()
            val j = runCatching { JSONObject(text) }.getOrDefault(JSONObject())
            if (code >= 400) throw Failure(j.optString("error").ifEmpty { "Something went wrong ($code). Try again." })
            return j
        } catch (e: java.io.IOException) {
            throw Failure("No connection. Check your internet and try again.")
        } finally { c.disconnect() }
    }
}
