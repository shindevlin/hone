package network.hone.app.ui.screens

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.sightings.Cells
import network.hone.app.sightings.DeviceSighting
import network.hone.app.sightings.FindMy
import network.hone.app.sightings.LocalSightingIndex
import network.hone.app.sightings.SightingStore
import network.hone.app.sightings.SightingsEngine
import network.hone.app.ui.theme.*

/** Find my things, in plain words: each thing, when and roughly where it was last seen. */
@Composable
fun FindThingsScreen(onBack: () -> Unit, onAdvanced: () -> Unit) {
    val ctx = LocalContext.current
    var things by remember { mutableStateOf<List<Pair<String, DeviceSighting?>>?>(null) }
    var refresh by remember { mutableIntStateOf(0) }
    var pick by remember { mutableIntStateOf(0) }
    LaunchedEffect(refresh) {
        things = null
        things = withContext(Dispatchers.IO) {
            runCatching {
                val store = SightingsEngine.storeOrNull() ?: SightingStore(ctx.applicationContext)
                val seen = FindMy.search(ctx, store, listOf(LocalSightingIndex(store, ctx.getString(R.string.sig_src_this_phone))))
                val names = (store.ownedDevices().map { it.first } + store.sharedDevices().map { it.label }).distinct()
                names.map { n -> n to seen.firstOrNull { it.device == n } } +
                    seen.filter { s -> s.device !in names }.distinctBy { it.device }.map { it.device to it }
            }.getOrDefault(emptyList())
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HoneTitle(stringResource(R.string.sig_findmy_title), Modifier.weight(1f))
            TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
        }
        val t = things
        when {
            t == null -> Dim(stringResource(R.string.sig_things_loading))
            t.isEmpty() -> Dim(stringResource(R.string.sig_things_empty))
        }
        t?.forEachIndexed { i, (name, s) ->
            HoneBox(border = if (i == pick) HoneBlue else HoneOutline, onClick = { pick = i }) {
                Text(name, fontWeight = FontWeight.Bold, color = HoneText)
                Dim(s?.let { val t0 = ago(ctx, it.ts); it.accM?.let { a -> stringResource(R.string.sig_seen_within, t0, a) } ?: stringResource(R.string.sig_seen, t0) }
                    ?: stringResource(R.string.sig_not_seen))
                if (i == pick && s != null) {
                    val cell = s.cellf ?: s.cell
                    val ll = cell?.let { runCatching { Cells.center(it) }.getOrNull() }
                    Tech(stringResource(R.string.sig_things_cell_line, cell ?: stringResource(R.string.sig_unlocated), s.rssi, s.source))
                    if (ll != null) LineButton(stringResource(R.string.sig_show_on_map)) {
                        ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("geo:${ll.first},${ll.second}?q=${ll.first},${ll.second}(${Uri.encode(name)})")))
                    }
                }
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            LineButton(stringResource(R.string.sig_search_again), Modifier.weight(1f)) { refresh++ }
            LineButton(stringResource(R.string.sig_keys_and_sharing), Modifier.weight(1f)) { onAdvanced() }
        }
        Dim(stringResource(R.string.sig_things_privacy),
            color = HoneTextFaint)
    }
}

private fun ago(ctx: android.content.Context, ts: Long): String {
    val m = ((System.currentTimeMillis() - ts) / 60_000).coerceAtLeast(0).toInt()
    val r = ctx.resources
    return when {
        m < 2 -> ctx.getString(R.string.sig_just_now)
        m < 60 -> r.getQuantityString(R.plurals.sig_minutes_ago, m, m)
        m < 48 * 60 -> r.getQuantityString(R.plurals.sig_hours_ago, m / 60, m / 60)
        else -> r.getQuantityString(R.plurals.sig_days_ago, m / 1440, m / 1440)
    }
}
