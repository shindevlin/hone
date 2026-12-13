package network.hone.app.data

import android.content.Context
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL

/**
 * HTTP view of the live chain. Tries each known node in order and sticks with the
 * first that answers: the public API at honemesh.net/chain first, then home LAN
 * nodes as optional fallbacks. Nothing depends on the LAN.
 */
object ChainHttp {
    const val PUBLIC_BASE = "https://honemesh.net/chain"
    // Public routes only (Josh, 5 Dec 2026): a phone reaches the chain the way any outside user's
    // phone does, never through home LAN or tailnet addresses. Only one public node API exists today;
    // add more public bases here as they come up.
    val NODES = listOf(
        // Public node API (ferryvps, allowlisted): works for anyone, anywhere.
        PUBLIC_BASE,
    )
    @Volatile private var preferred = 0

    /** Last answer per route: base -> (HTTP status or 0 = no answer, error text, at ms). For the health report. */
    val routes = java.util.concurrent.ConcurrentHashMap<String, Triple<Int, String, Long>>()
    private fun note(base: String, code: Int, err: String) { routes[base] = Triple(code, err.take(160), System.currentTimeMillis()) }

    fun get(path: String): String? {
        for (i in NODES.indices) {
            val idx = (preferred + i) % NODES.size
            var answered = false
            val body = runCatching {
                val c = URL(NODES[idx] + path).openConnection() as HttpURLConnection
                c.connectTimeout = 3_000
                c.readTimeout = 8_000
                try {
                    val code = c.responseCode
                    answered = code < 500
                    if (code !in 200..299) null
                    else c.inputStream.bufferedReader().use { it.readText() }
                } finally { c.disconnect() }
            }.getOrNull()
            if (answered) ChainFreshness.ok()
            if (body != null) { preferred = idx; return body }
            if (answered) return null   // the chain answered (e.g. 404); another node would say the same
        }
        ChainFreshness.fail()
        return null
    }

    /** POST JSON to the first node that answers. Returns (code, body) or null if none answered. */
    fun postJson(path: String, json: String): Pair<Int, String>? {
        for (i in NODES.indices) {
            val idx = (preferred + i) % NODES.size
            val res = runCatching {
                val c = URL(NODES[idx] + path).openConnection() as HttpURLConnection
                c.connectTimeout = 3_000
                c.readTimeout = 10_000
                c.requestMethod = "POST"
                c.doOutput = true
                c.setRequestProperty("content-type", "application/json")
                try {
                    c.outputStream.use { it.write(json.toByteArray()) }
                    val code = c.responseCode
                    val stream = if (code in 200..299) c.inputStream else c.errorStream
                    code to (stream?.bufferedReader()?.use { it.readText() } ?: "")
                } finally { c.disconnect() }
            }.onFailure { note(NODES[idx], 0, "POST $path: ${it.javaClass.simpleName} ${it.message ?: ""}") }.getOrNull()
            if (res != null) note(NODES[idx], res.first, if (res.first in 200..299) "" else "POST $path: ${res.second}")
            if (res != null && res.first < 500) { preferred = idx; return res }
        }
        return null
    }

    /** DELETE with a JSON body (MemoryDelete) to the first node that answers. */
    fun deleteJson(path: String, json: String): Pair<Int, String>? {
        for (i in NODES.indices) {
            val idx = (preferred + i) % NODES.size
            val res = runCatching {
                val c = URL(NODES[idx] + path).openConnection() as HttpURLConnection
                c.connectTimeout = 3_000
                c.readTimeout = 10_000
                c.requestMethod = "DELETE"
                c.doOutput = true
                c.setRequestProperty("content-type", "application/json")
                try {
                    c.outputStream.use { it.write(json.toByteArray()) }
                    val code = c.responseCode
                    val stream = if (code in 200..299) c.inputStream else c.errorStream
                    code to (stream?.bufferedReader()?.use { it.readText() } ?: "")
                } finally { c.disconnect() }
            }.getOrNull()
            if (res != null && res.first < 500) { preferred = idx; return res }
        }
        return null
    }

    /** Like [get] but also returns 4xx answers (e.g. 404 = "not on chain"). Null when no node answers. */
    fun getWithCode(path: String): Pair<Int, String?>? {
        for (i in NODES.indices) {
            val idx = (preferred + i) % NODES.size
            val res = runCatching {
                val c = URL(NODES[idx] + path).openConnection() as HttpURLConnection
                c.connectTimeout = 3_000
                c.readTimeout = 8_000
                try {
                    val code = c.responseCode
                    code to (if (code in 200..299) c.inputStream.bufferedReader().use { it.readText() } else null)
                } finally { c.disconnect() }
            }.onFailure { note(NODES[idx], 0, "GET: ${it.javaClass.simpleName} ${it.message ?: ""}") }.getOrNull()
            if (res != null && res.first >= 500) note(NODES[idx], res.first, "GET: HTTP ${res.first}")
            if (res != null && res.first < 500) { preferred = idx; ChainFreshness.ok(); return res }
        }
        ChainFreshness.fail()
        return null
    }

    fun balanceHunits(account: String): ULong? =
        get("/api/balance/$account")?.let { runCatching { JSONObject(it).getLong("hunits").toULong() }.getOrNull() }

    fun stakedHunits(account: String): ULong? =
        get("/api/staking/account/$account/positions")?.let { body ->
            runCatching {
                val arr = JSONObject(body).getJSONArray("positions")
                var sum = 0UL
                for (i in 0 until arr.length()) {
                    val p = arr.getJSONObject(i)
                    if (p.optString("staker") == account) sum += p.optLong("amount").toULong()
                }
                sum
            }.getOrNull()
        }

    fun history(account: String, limit: Int = 50): List<Tx>? =
        get("/api/account/$account/history?limit=$limit")?.let { body ->
            runCatching {
                val arr: JSONArray = JSONObject(body).getJSONArray("entries")
                (0 until arr.length()).map { i ->
                    val e = arr.getJSONObject(i)
                    val entry = e.optJSONObject("entry") ?: JSONObject()
                    val type = e.optString("type")
                    val from = entry.optString("from", "")
                    val to = entry.optString("to", "")
                    val out = from == account && to != account
                    val amount = listOf("amount", "sensor_amount", "gateway_amount")
                        .map { entry.optLong(it, 0) }.firstOrNull { it > 0 } ?: 0L
                    Tx(
                        id = "${e.optLong("epoch")}-$type-$i",
                        direction = if (out) TxDirection.OUT else TxDirection.IN,
                        counterparty = when {
                            out -> "@$to"
                            from.isNotEmpty() -> "@$from"
                            else -> type.lowercase().replace('_', '-')
                        },
                        amountHunits = amount.toULong(),
                        epoch = e.optLong("epoch").toULong(),
                        status = TxStatus.CONFIRMED,
                        memo = entry.optString("memo", "").takeIf { it.isNotBlank() && it != "null" },
                    )
                }
            }.getOrNull()
        }
}

/**
 * The phone's wallet, read from the chain. The account is the one this phone's
 * clock seat belongs to (hone-node/witness_account, e.g. "josh"): the seat's
 * rewards are paid to that account.
 *
 * Sending is NOT wired: the owner's keys do not live on this phone (the seat
 * signs with its own device key, which can only seal). A send has to be a
 * sign-request to the owner's wallet.
 */
class ChainWalletRepository(context: Context) : WalletRepository {
    init { ChainFreshness.init(context) }

    private val account: String = runCatching {
        context.filesDir.resolve("hone-node/witness_account").readText().trim()
    }.getOrDefault("")

    private val _identity = MutableStateFlow(
        WalletIdentity(
            name = if (account.isEmpty()) "(no account)" else "@$account",
            address = account,
            balanceHunits = 0UL,
            delegatedHunits = 0UL,
            balanceKnown = false,
        )
    )
    override val identity: StateFlow<WalletIdentity> = _identity.asStateFlow()

    private val _history = MutableStateFlow<List<Tx>>(emptyList())
    override val history: StateFlow<List<Tx>> = _history.asStateFlow()

    init {
        if (account.isNotEmpty()) {
            CoroutineScope(SupervisorJob() + Dispatchers.IO).launch {
                while (true) {
                    refresh()
                    ChainFreshness.waitOrRetry(30_000)
                }
            }
        }
    }

    private fun refresh() {
        val bal = ChainHttp.balanceHunits(account)
        val staked = ChainHttp.stakedHunits(account)
        if (bal == null) {
            Log.w("ChainWallet", "no node reachable for $account")
            return
        }
        _identity.value = _identity.value.copy(
            balanceHunits = bal,
            balanceKnown = true,
            delegatedHunits = staked ?: _identity.value.delegatedHunits,
        )
        ChainHttp.history(account)?.let { _history.value = it }
    }

    override fun isValidRecipient(recipient: String): Boolean {
        val r = recipient.trim().removePrefix("@")
        return r.length in 1..64 && r.all { it.isLetterOrDigit() || it == '-' || it == '_' || it == '.' }
    }

    override suspend fun send(recipient: String, amountHone: Double, memo: String?): SendResult =
        SendResult.Rejected("Sending from the phone is not wired yet — the owner's keys are not on this device")
}
