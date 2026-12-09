package network.hone.app.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.birds.Places
import network.hone.app.home.HomeState
import network.hone.app.ui.theme.*

/** One-time notice after home was set automatically. Shown once; Settings can always change it. */
@Composable
fun HomeNotice(onChange: () -> Unit) {
    val ctx = LocalContext.current
    var show by remember { mutableStateOf(false) }
    var place by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(Unit) {
        while (true) {
            if (!show && HomeState.noticePending(ctx)) {
                place = withContext(Dispatchers.IO) {
                    HomeState.home(ctx)?.let { runCatching { Places.nearestName(ctx, it.first, it.second) }.getOrNull() }
                }
                show = true
            }
            delay(30_000)
        }
    }
    if (!show) return
    val nights = HomeState.nights(ctx)
    AlertDialog(
        onDismissRequest = {},
        containerColor = HoneSurface,
        title = { Text(stringResource(R.string.hm_home_title), fontWeight = FontWeight.Bold, color = HoneText) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.hm_home_think), color = HoneText)
                val p = place
                val where = when {
                    p != null && nights > 0 -> pluralStringResource(R.plurals.hm_home_where_both, nights, nights, p)
                    p != null -> stringResource(R.string.hm_home_where_place, p)
                    nights > 0 -> pluralStringResource(R.plurals.hm_home_where_nights, nights, nights)
                    else -> ""
                }
                if (where.isNotEmpty()) Text(where, color = HoneTextDim)
                Text(stringResource(R.string.hm_home_rough),
                    style = MaterialTheme.typography.bodySmall, color = HoneTextFaint)
            }
        },
        confirmButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                TextButton({ HomeState.decline(ctx); show = false }) { Text(stringResource(R.string.hm_set_not_home), color = HoneTextDim) }
                TextButton({ HomeState.noticeSeen(ctx); show = false; onChange() }) { Text(stringResource(R.string.hm_home_change), color = HoneOrange) }
                TextButton({ HomeState.noticeSeen(ctx); show = false }, Modifier) { Text(stringResource(R.string.hm_ok), fontWeight = FontWeight.Bold, color = HoneOrange) }
            }
        },
    )
}
