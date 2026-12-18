package network.hone.app.ui.components

import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import network.hone.app.data.ChainFreshness
import network.hone.app.ui.theme.HoneAmber
import network.hone.app.ui.theme.HoneOrange
import network.hone.app.ui.theme.HoneTextFaint

/** Clock for relative times; ticks every 15 s. */
@Composable
private fun rememberNow(): Long {
    val now by produceState(System.currentTimeMillis()) { while (true) { delay(15_000); value = System.currentTimeMillis() } }
    return now
}

/** True while chain numbers on screen are out of date. */
@Composable
fun rememberChainStale(): Boolean {
    val s by ChainFreshness.state.collectAsStateWithLifecycle()
    return ChainFreshness.isStale(s, maxOf(rememberNow(), s.lastOkMs))
}

/** Alpha for a chain number: dimmed while out of date. */
@Composable
fun chainAlpha(): Float = if (rememberChainStale()) 0.4f else 1f

/** "updated 2 min ago" under a chain number; once the chain stops answering, a warning with the time and Retry. */
@Composable
fun ChainFreshLine(modifier: Modifier = Modifier) {
    val s by ChainFreshness.state.collectAsStateWithLifecycle()
    val now = maxOf(rememberNow(), s.lastOkMs)
    val stale = ChainFreshness.isStale(s, now)
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        Text(ChainFreshness.label(s, now), fontSize = 12.sp, color = if (stale) HoneAmber else HoneTextFaint,
            fontWeight = if (stale) FontWeight.Bold else FontWeight.Normal, modifier = Modifier.weight(1f, fill = false))
        if (stale) TextButton(onClick = ChainFreshness::retry, contentPadding = PaddingValues(horizontal = 8.dp)) {
            Text("Retry", color = HoneOrange, fontWeight = FontWeight.Bold, fontSize = 13.sp)
        }
    }
}
