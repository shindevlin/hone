package network.hone.app.ui.screens

import androidx.compose.material.icons.automirrored.filled.DirectionsWalk
import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import network.hone.app.R
import network.hone.app.data.HoneAnnounceScanner
import network.hone.app.data.HoneDevice
import network.hone.app.data.SensorCapture
import network.hone.app.data.SensorChannel
import network.hone.app.service.NodeService
import network.hone.app.sightings.SightingsEngine
import network.hone.app.ui.theme.*

/**
 * The phone's sensor-node role, driven by REAL hardware. Enumerates the device's actual
 * sensors and shows live values. The master switch requests location (for GNSS) and starts
 * the foreground NodeService, which signs and submits readings continuously. A device that
 * lacks a sensor shows it greyed out — no mock values.
 */
@Composable
fun SensorsScreen() {
    val ctx = LocalContext.current
    val capture = remember { SensorCapture(ctx) }
    val channels by capture.channels.collectAsStateWithLifecycle()
    var running by remember { mutableStateOf(SightingsEngine.live.value.running) }
    var showFindMy by remember { mutableStateOf(false) }
    val coverage by SightingsEngine.live.collectAsStateWithLifecycle()

    // Location, Bluetooth scan/advertise, notifications. The node starts whatever was
    // granted: a denied permission only switches that sensing off.
    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { _ -> capture.start(); NodeService.start(ctx); running = true }

    // Live preview while the screen is open (the service keeps capturing when it's closed).
    DisposableEffect(Unit) {
        capture.start()
        SightingsEngine.uiVisible = true
        onDispose { SightingsEngine.uiVisible = false; if (!running) capture.stop() }
    }

    if (showFindMy) { FindMyScreen(onBack = { showFindMy = false }); return }

    Column(Modifier.fillMaxSize().padding(horizontal = 20.dp).padding(top = 24.dp)) {
        Text(stringResource(R.string.hm_tab_sensors), style = MaterialTheme.typography.headlineMedium,
            color = MaterialTheme.colorScheme.primary)
        Spacer(Modifier.height(8.dp))
        Text(stringResource(R.string.hm_sen_sub), style = MaterialTheme.typography.bodyMedium,
            color = HoneTextDim)
        Spacer(Modifier.height(16.dp))

        // Master control: start/stop the background sensor node.
        Row(
            Modifier.fillMaxWidth()
                .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
                .padding(16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Filled.Sensors, contentDescription = null,
                tint = if (running) HoneGreen else HoneTextFaint, modifier = Modifier.size(26.dp))
            Spacer(Modifier.width(14.dp))
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.hm_sen_node), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text(
                    when {
                        running -> network.hone.app.telemetry.Telemetry.let { t ->
                            val a = t.sensorAccepted.get(); val r = t.sensorRejected.get()
                            if (a + r == 0L) stringResource(R.string.hm_sen_running) else stringResource(R.string.hm_sen_running_stats, a, r)
                        }
                        else -> capture.availableCount().let { pluralStringResource(R.plurals.hm_sen_ready, it, it) }
                    },
                    style = MaterialTheme.typography.labelSmall,
                    color = if (running) HoneGreen else HoneTextFaint,
                )
            }
            Switch(checked = running, onCheckedChange = { on ->
                if (on) {
                    val need = nodePermissions().filter {
                        ctx.checkSelfPermission(it) != android.content.pm.PackageManager.PERMISSION_GRANTED
                    }
                    if (need.isEmpty()) {
                        capture.start(); NodeService.start(ctx); running = true
                    } else {
                        permLauncher.launch(need.toTypedArray())
                    }
                } else {
                    NodeService.stop(ctx); running = false
                }
            })
        }
        Spacer(Modifier.height(16.dp))

        val devices by HoneAnnounceScanner.devices.collectAsStateWithLifecycle()
        var bleAllowed by remember { mutableStateOf(HoneAnnounceScanner.hasPermission(ctx)) }
        val blePerm = rememberLauncherForActivityResult(
            ActivityResultContracts.RequestPermission()
        ) { granted -> bleAllowed = granted; if (granted) HoneAnnounceScanner.start(ctx) }
        LaunchedEffect(bleAllowed) { if (bleAllowed) HoneAnnounceScanner.start(ctx) }

        LazyColumn(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            item(key = "coverage") { CoverageCard(coverage, onFindMy = { showFindMy = true }) }
            item(key = "sound") { SoundCard() }
            item(key = "switches") { SensorSwitchesCard() }
            item(key = "nearby-title") {
                Text(stringResource(R.string.hm_sen_nearby_title), style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold)
            }
            if (!bleAllowed) {
                item(key = "nearby-perm") {
                    OutlinedButton(onClick = {
                        blePerm.launch(
                            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S)
                                Manifest.permission.BLUETOOTH_SCAN
                            else Manifest.permission.ACCESS_FINE_LOCATION
                        )
                    }) { Text(stringResource(R.string.hm_sen_allow_bt)) }
                }
            } else if (devices.isEmpty()) {
                item(key = "nearby-none") {
                    Text(stringResource(R.string.hm_sen_none_heard), style = MaterialTheme.typography.labelSmall,
                        color = HoneTextFaint)
                }
            }
            items(devices.values.sortedByDescending { it.lastSeenMs }, key = { "dev-" + it.deviceId }) {
                HoneDeviceCard(it)
            }
            item(key = "sensors-title") {
                Spacer(Modifier.height(4.dp))
                Text(stringResource(R.string.hm_sen_this_phone), style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold)
            }
            items(channels, key = { it.id }) { SensorCard(it) }
        }
    }
}

private fun nodePermissions(): List<String> = buildList {
    add(Manifest.permission.ACCESS_FINE_LOCATION)
    add(Manifest.permission.ACCESS_COARSE_LOCATION)
    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
        add(Manifest.permission.BLUETOOTH_SCAN)
        add(Manifest.permission.BLUETOOTH_ADVERTISE)
    }
    if (android.os.Build.VERSION.SDK_INT >= 33) add(Manifest.permission.POST_NOTIFICATIONS)
}

private fun iconFor(id: String): ImageVector = when (id) {
    "gnss" -> Icons.Filled.LocationOn
    "accel", "gyro" -> Icons.Filled.Vibration
    "mag" -> Icons.Filled.Explore
    "baro" -> Icons.Filled.Speed
    "light" -> Icons.Filled.LightMode
    "proximity" -> Icons.Filled.SocialDistance
    "steps" -> Icons.AutoMirrored.Filled.DirectionsWalk
    else -> Icons.Filled.Sensors
}

@Composable
private fun SensorCard(ch: SensorChannel) {
    Row(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
            .padding(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(iconFor(ch.id), contentDescription = null,
            tint = if (ch.available) MaterialTheme.colorScheme.primary else HoneTextFaint,
            modifier = Modifier.size(24.dp))
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(ch.label, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Medium)
            Text(
                when {
                    !ch.available -> stringResource(R.string.hm_sen_not_on_device)
                    ch.detail.isNotEmpty() -> ch.detail
                    else -> ch.unit
                },
                style = MaterialTheme.typography.labelSmall,
                color = if (ch.available && ch.detail.isNotEmpty()) HoneGreen else HoneTextFaint,
            )
        }
        if (ch.available && ch.samples > 0) {
            Text("${ch.samples}", style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }
    }
}

@Composable
private fun HoneDeviceCard(d: HoneDevice) {
    val ago = ((System.currentTimeMillis() - d.lastSeenMs) / 1000).coerceAtLeast(0)
    val verified = d.signatureOk && d.chainOwnerOk == true
    Row(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
            .padding(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Filled.Bluetooth, contentDescription = null,
            tint = if (verified) HoneGreen else MaterialTheme.colorScheme.primary,
            modifier = Modifier.size(24.dp))
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(stringResource(R.string.hm_sen_flipper_owner, d.deviceId.take(8), d.owner.ifEmpty { "?" }),
                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Medium)
            Text(
                when {
                    !d.signatureOk -> stringResource(R.string.hm_sen_sig_bad)
                    d.chainOwnerOk == true -> stringResource(R.string.hm_sen_owner_ok)
                    d.chainOwnerOk == false -> stringResource(R.string.hm_sen_owner_not)
                    else -> stringResource(R.string.hm_sen_checking)
                },
                style = MaterialTheme.typography.labelSmall,
                color = if (verified) HoneGreen else HoneTextFaint,
            )
            Text(
                listOfNotNull(
                    "${d.batteryPct}%${if (d.extPower) " ⚡" else ""}",
                    if (d.paused) stringResource(R.string.hm_sen_paused) else null,
                    d.caps.joinToString(" "),
                    stringResource(R.string.hm_sen_reading, d.newestReading),
                    "${d.rssi} dBm",
                    stringResource(R.string.hm_sen_ago, ago),
                    if (d.queued > 0) stringResource(R.string.hm_sen_relayed_queued, d.relayed, d.queued)
                    else stringResource(R.string.hm_sen_relayed, d.relayed),
                ).joinToString(" · "),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim,
            )
        }
    }
}
