package network.hone.app.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import network.hone.app.data.ChainHttp
import org.json.JSONObject

/**
 * Store build: a read-only view of the public HONE network (store plan section 7). Height, peers and your recent
 * commits, read from public nodes. Nothing here starts, stops or runs anything on the phone.
 */
@Composable
fun NetworkScreen() {
    val ctx = LocalContext.current
    val acct = remember { runCatching { java.io.File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("") }
    var info by remember { mutableStateOf<JSONObject?>(null) }
    var recent by remember { mutableStateOf<List<String>?>(null) }
    LaunchedEffect(acct) {
        while (true) {
            withContext(Dispatchers.IO) {
                info = ChainHttp.get("/api/node/info")?.let { runCatching { JSONObject(it) }.getOrNull() }
                if (acct.isNotEmpty()) recent = ChainHttp.get("/api/account/$acct/history?limit=10")?.let { b ->
                    runCatching {
                        val a = JSONObject(b).getJSONArray("entries")
                        (0 until a.length()).map { i -> a.getJSONObject(i).let { e ->
                            e.optString("type").ifEmpty { "entry" } + (e.optLong("epoch", -1).takeIf { it >= 0 }?.let { " · round %,d".format(it) } ?: "")
                        } }
                    }.getOrNull()
                }
            }
            network.hone.app.data.ChainFreshness.waitOrRetry(30_000)
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text("Network", style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold, color = MaterialTheme.colorScheme.primary)
        Text("Public HONE network, read only.", style = MaterialTheme.typography.bodyMedium)
        val i = info
        if (i == null) Text("Asking the public network…")
        else Column(Modifier.alpha(network.hone.app.ui.components.chainAlpha())) {
            Text("Height: round %,d".format(i.optLong("epoch")))
            Text("Peers of the public node: ${i.optInt("peer_count")}")
            Text("Chain: ${i.optString("chain_id")}")
        }
        network.hone.app.ui.components.ChainFreshLine()
        Text("Your recent commits", fontWeight = FontWeight.Bold)
        when {
            acct.isEmpty() -> Text("No account on this phone yet.")
            recent == null -> Text("Loading…")
            recent!!.isEmpty() -> Text("Nothing yet.")
            else -> recent!!.forEach { Text(it) }
        }
    }
}
