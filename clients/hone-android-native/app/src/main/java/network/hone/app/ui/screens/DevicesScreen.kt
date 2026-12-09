package network.hone.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.HoneChain
import network.hone.app.data.Plain
import network.hone.app.ui.theme.*
import org.json.JSONObject
import java.net.URL

/** Your devices: this phone, your other HONE devices (from the status index), things you own, and the node card. */
@Composable
fun DevicesScreen(vm: NodeViewModel = viewModel(), onNode: () -> Unit, onSensors: () -> Unit, onRoles: () -> Unit, onFindMy: () -> Unit, onFlipper: () -> Unit = {}) {
    val ctx = LocalContext.current
    val s by vm.state.collectAsStateWithLifecycle()
    val acct = remember { runCatching { java.io.File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("") }
    val myDevice = remember { runCatching { network.hone.app.telemetry.Telemetry.deviceId(ctx) }.getOrDefault("") }
    var others by remember { mutableStateOf<List<Pair<String, Boolean>>?>(null) }
    var things by remember { mutableStateOf<List<Pair<String, String>>>(emptyList()) }
    var myRoles by remember { mutableStateOf<List<String>?>(null) }
    LaunchedEffect(acct) {
        while (true) {
            withContext(Dispatchers.IO) {
                if (acct.isNotEmpty()) {
                    others = runCatching {
                        val a = JSONObject(URL("https://honemesh.net/api/devices/status/$acct").readText()).getJSONArray("devices")
                        (0 until a.length()).map { a.getJSONObject(it) }.filter { it.optString("device") != myDevice }
                            .map { it.optString("device") to it.optBoolean("online") }
                    }.getOrNull() ?: others
                    myRoles = HoneChain.positions(acct)?.filter { HoneChain.isMine(acct, it.node) }?.map { it.role }?.distinct() ?: myRoles
                }
                things = runCatching { (network.hone.app.sightings.SightingsEngine.storeOrNull()
                    ?: network.hone.app.sightings.SightingStore(ctx.applicationContext)).ownedDevices() }.getOrDefault(things)
            }
            delay(60_000)
        }
    }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        HoneTitle(stringResource(R.string.dev_your_devices))
        val roles = myRoles.orEmpty().map { Plain.role(ctx, it).lowercase() }.sorted()
        Section(stringResource(R.string.dev_open))
        NavRow(Icons.Filled.Sensors, stringResource(R.string.dev_sensors_phone), stringResource(R.string.dev_sensors_phone_sub), onSensors)
        NavRow(Icons.Filled.Dashboard, stringResource(R.string.dev_node), stringResource(R.string.dev_node_sub), onNode)
        NavRow(Icons.Filled.TravelExplore, stringResource(R.string.dev_find_things), stringResource(R.string.dev_find_things_sub), onFindMy)
        NavRow(Icons.Filled.Groups, stringResource(R.string.dev_help_run),
            if (roles.isEmpty()) stringResource(R.string.dev_help_run_sub) else stringResource(R.string.dev_your_jobs, roles.joinToString(", ")), onRoles)
        Spacer(Modifier.height(6.dp))
        FlipperDevicesCard(onOpen = onFlipper, title = "Flipper")
        Spacer(Modifier.height(6.dp))
        Section(stringResource(R.string.dev_status))
        DeviceCard(stringResource(R.string.dev_this_phone), stringResource(if (s.running) R.string.dev_running else R.string.dev_stopped), if (s.running) HoneGreen else HoneAmber,
            sub = stringResource(if (!s.running) R.string.dev_not_helping else if (s.seat != null) R.string.dev_helping_seat else R.string.dev_helping),
            detail = stringResource(R.string.dev_phone_detail),
            tech = stringResource(R.string.dev_phone_tech, s.seat ?: stringResource(R.string.dev_no_seat), myDevice.take(8)))
        others?.forEach { (d, on) ->
            DeviceCard(if (d.startsWith("pc") || d.contains("listener")) stringResource(R.string.dev_pc_listener) else stringResource(R.string.dev_device_id, d.take(6)),
                stringResource(if (on) R.string.dev_online else R.string.dev_quiet), if (on) HoneGreen else HoneAmber,
                sub = stringResource(if (on) R.string.dev_reported else R.string.dev_no_report),
                detail = stringResource(if (on) R.string.dev_reporting else R.string.dev_asleep),
                tech = stringResource(R.string.dev_tech_device, d))
        }
        things.forEach { (label, pub) ->
            DeviceCard(label, stringResource(R.string.dev_yours), HoneBlue, sub = stringResource(R.string.dev_spotted),
                detail = stringResource(R.string.dev_relayed_any),
                tech = stringResource(R.string.dev_owned_tech, pub.take(16))) { LineButton(stringResource(R.string.dev_find_it)) { onFindMy() } }
        }
        if (others == null && acct.isNotEmpty()) Dim(stringResource(R.string.dev_asking_others))
        NodeCard(s, onToggle = { vm.toggleNode(s) }, onNode = onNode)
    }
}

@Composable
private fun DeviceCard(name: String, status: String, color: Color, sub: String, detail: String, tech: String,
                       action: (@Composable () -> Unit)? = null) {
    var open by remember { mutableStateOf(false) }
    HoneBox(border = if (open) HoneOrange else HoneOutline, onClick = { open = !open }) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Dot(color); Spacer(Modifier.width(10.dp))
            Text(name, fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText, modifier = Modifier.weight(1f))
            Text(status, fontSize = 12.sp, fontWeight = FontWeight.Bold, color = color)
            Icon(if (open) Icons.Filled.ExpandLess else Icons.Filled.ExpandMore,
                contentDescription = stringResource(if (open) R.string.dev_less else R.string.dev_more), tint = HoneTextDim)
        }
        Dim(sub)
        if (open) { Dim(detail); Tech(tech) }
        action?.invoke()
    }
}

/** The node card: dark in both palettes, like the design. Start/stop stays here. */
@Composable
private fun NodeCard(s: network.hone.app.data.NodeSnapshot, onToggle: () -> Unit, onNode: () -> Unit) {
    val ink = Color(0xFFF4F2ED); val dim = Color(0xFFC9CDD2)
    Column(Modifier.fillMaxWidth().background(Color(0xFF16191D), RoundedCornerShape(18.dp)).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Dot(if (s.running) Color(0xFF7ED37A) else Color(0xFFE0B860)); Spacer(Modifier.width(8.dp))
            Text(stringResource(if (s.running) R.string.dev_helper_connected else R.string.dev_helper_stopped), fontWeight = FontWeight.Bold, color = ink)
        }
        Text(listOfNotNull(
            pluralStringResource(R.plurals.dev_talking, s.peers, s.peers),
            s.epoch?.let { stringResource(R.string.dev_round, "%,d".format(it.toLong())) },
            s.sealedToday?.let { stringResource(R.string.dev_sealed_today, it) },
        ).joinToString(" · "), fontSize = 13.sp, color = dim)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onToggle, Modifier.weight(1f).height(44.dp), shape = RoundedCornerShape(22.dp)) {
                Text(stringResource(if (s.running) R.string.dev_stop_helper else R.string.dev_start_helper), color = ink, fontWeight = FontWeight.Bold)
            }
            OutlinedButton(onNode, Modifier.weight(1f).height(44.dp), shape = RoundedCornerShape(22.dp)) {
                Text(stringResource(R.string.dev_node_details), color = Color(0xFFFFB677), fontWeight = FontWeight.Bold)
            }
        }
    }
}

@Composable
private fun Section(label: String) =
    Text(label.uppercase(), fontSize = 12.sp, fontWeight = FontWeight.Bold, letterSpacing = 1.sp, color = HoneTextDim)

/** A place you can open: icon, name, one line, and an arrow. */
@Composable
private fun NavRow(icon: androidx.compose.ui.graphics.vector.ImageVector, title: String, sub: String, onClick: () -> Unit) {
    HoneBox(onClick = onClick) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(icon, contentDescription = null, tint = HoneOrange, modifier = Modifier.size(24.dp))
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(title, fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText)
                Dim(sub)
            }
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = stringResource(R.string.dev_open), tint = HoneTextDim)
        }
    }
}
