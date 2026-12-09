package network.hone.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.res.stringResource
import network.hone.app.R
import network.hone.app.sightings.SensorSwitches
import network.hone.app.ui.theme.*

/** One switch per phone sensor (the microphone's is the Sound sensing card). Off = never started. */
@Composable
fun SensorSwitchesCard() {
    val ctx = LocalContext.current
    val rows = listOf(
        SensorSwitches.LOCATION to (R.string.sw_location to R.string.sw_location_d),
        SensorSwitches.WIFI to (R.string.sw_wifi to R.string.sw_wifi_d),
        SensorSwitches.BLUETOOTH to (R.string.sw_bluetooth to R.string.sw_bluetooth_d),
        SensorSwitches.CELL to (R.string.sw_cell to R.string.sw_cell_d),
        SensorSwitches.CLIMATE to (R.string.sw_climate to R.string.sw_climate_d),
        SensorSwitches.MOTION to (R.string.sw_motion to R.string.sw_motion_d),
    )
    Column(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text(stringResource(R.string.sw_title), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        Text(stringResource(R.string.sw_note), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        rows.forEach { (key, label) ->
            var on by remember { mutableStateOf(SensorSwitches.on(ctx, key)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(stringResource(label.first), style = MaterialTheme.typography.bodyMedium)
                    Text(stringResource(label.second), style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                }
                Switch(on, { v -> on = v; SensorSwitches.set(ctx, key, v) })
            }
        }
    }
}
