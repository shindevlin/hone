package network.hone.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Sensors
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.scale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import network.hone.app.R
import network.hone.app.raw.EventMode
import network.hone.app.sightings.SightingsEngine
import network.hone.app.ui.theme.*

/** Crowd mode (EventMode in code and prefs), always at the top of every main screen: one line, tap anywhere to turn it on (4 h) or off. */
@Composable
fun EventModeBar() {
    val ctx = LocalContext.current
    var until by remember { mutableLongStateOf(EventMode.until(ctx)) }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    // Re-read every 30 s: keeps time left current and picks up a change made in Settings.
    LaunchedEffect(Unit) { while (true) { kotlinx.coroutines.delay(30_000); now = System.currentTimeMillis(); until = EventMode.until(ctx) } }
    val live by SightingsEngine.live.collectAsStateWithLifecycle()
    val on = now < until
    val toggle = { v: Boolean ->
        if (v) EventMode.start(ctx, 4) else EventMode.stop(ctx)
        now = System.currentTimeMillis(); until = EventMode.until(ctx)
    }
    val tint = if (on) HoneOrange else HoneTextDim
    Row(
        Modifier.fillMaxWidth().background(if (on) HoneOrange.copy(alpha = 0.14f) else HoneSurface)
            .clickable { toggle(!on) }.padding(start = 16.dp, end = 8.dp).height(40.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Filled.Sensors, contentDescription = null, tint = tint, modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(8.dp))
        Text(
            if (on) stringResource(R.string.crowd_on, eventLeftMinutes(until - now).let { m -> if (m >= 60) stringResource(R.string.crowd_left_hm, m / 60, m % 60) else stringResource(R.string.crowd_left_m, m) }, live.apCount, live.bleCrowd) else stringResource(R.string.crowd_off),
            Modifier.weight(1f), color = if (on) HoneText else HoneTextDim, fontSize = 13.sp,
            fontWeight = if (on) FontWeight.Bold else FontWeight.Normal, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        Switch(on, toggle, Modifier.scale(0.7f), colors = SwitchDefaults.colors(checkedTrackColor = HoneOrange))
    }
}

/** Whole minutes left, rounded up, never negative. */
fun eventLeftMinutes(ms: Long): Long = (ms.coerceAtLeast(0) + 59_999) / 60_000
