package network.hone.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import network.hone.app.data.HoneChain
import network.hone.app.data.Plain
import network.hone.app.ui.theme.*
import org.json.JSONObject
import java.net.URL

/** Your devices: this phone, your other HONE devices (from the status index), things you own, and the node card. */
@Composable
fun DevicesScreen(vm: NodeViewModel = viewModel(), onNode: () -> Unit, onSensors: () -> Unit, onRoles: () -> Unit, onFindMy: () -> Unit, onFlipper: () -> Unit = {}, onLink: () -> Unit = {}) {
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
        HoneTitle("Your devices")
        val roles = myRoles.orEmpty().map { Plain.role(it).lowercase() }.sorted()
        Section("Open")
        if (network.hone.app.dist.Dist.STORE) {   // store plan section 7: location in the background only while recording
            var rec by remember { mutableStateOf(network.hone.app.service.Recording.on(ctx)) }
            HoneBox {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text("Recording", fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText)
                        Dim(if (rec) "On: readings get your location, also with the app closed." else "Off: no location in the background.")
                    }
                    Switch(rec, { rec = it; network.hone.app.service.Recording.set(ctx, it) })
                }
            }
        }
        NavRow(Icons.Filled.Sensors, "Sensors on this phone", "Each sensor, what it reads and what it shares.", onSensors)
        if (network.hone.app.dist.Dist.STORE) NavRow(Icons.Filled.Dashboard, "Network", "Public HONE network: height, peers, your recent commits.", onNode)
        else NavRow(Icons.Filled.Dashboard, "Node", "This phone's helper: start, stop and details.", onNode)
        NavRow(Icons.Filled.Computer, "Link a computer", "Approve your computer with its one-time code. It earns for you.", onLink)
        NavRow(Icons.Filled.TravelExplore, "Find my things", "Where your tags, Flippers and old phones were last seen.", onFindMy)
        NavRow(Icons.Filled.Groups, "Help run the network",
            if (roles.isEmpty()) "Timekeeper, checking panel and sensor jobs." else "Your jobs: " + roles.joinToString(", ") + ".", onRoles)
        Spacer(Modifier.height(6.dp))
        FlipperDevicesCard(onOpen = onFlipper, title = "Flipper")
        RadioCard()
        Spacer(Modifier.height(6.dp))
        Section("Status")
        DeviceCard("This phone", if (s.running) "Running" else "Stopped", if (s.running) HoneGreen else HoneAmber,
            sub = if (s.running) "Helping the network" + (s.seat?.let { " · timekeeper seat" } ?: "") else "Not helping right now",
            detail = "Its sensors and microphone report every 15 minutes while it runs.",
            tech = "node · ${s.seat ?: "no seat"} · device ${myDevice.take(8)}")
        others?.forEach { (d, on) ->
            DeviceCard(if (d.startsWith("pc") || d.contains("listener")) "PC listener" else "Device ${d.take(6)}",
                if (on) "Online" else "Quiet", if (on) HoneGreen else HoneAmber,
                sub = if (on) "Reported in the last 15 minutes" else "No report lately",
                detail = if (on) "Reporting normally." else "Probably asleep or off Wi-Fi. Nothing is lost; it catches up when it wakes.",
                tech = "device $d")
        }
        things.forEach { (label, pub) ->
            DeviceCard(label, "Yours", HoneBlue, sub = "Spotted by HONE devices that pass by",
                detail = "Its readings are relayed by any HONE device that hears it. Only you can see where it was.",
                tech = "owned device · ${pub.take(16)}…") { LineButton("Find it") { onFindMy() } }
        }
        if (others == null && acct.isNotEmpty()) Dim("Asking for your other devices…")
        if (!network.hone.app.dist.Dist.STORE) NodeCard(s, onToggle = { vm.toggleNode(s) }, onNode = onNode)
    }
}

/** The carried Meshtastic radio: pick it once from the phone's paired devices; it records in the background after that. */
@android.annotation.SuppressLint("MissingPermission")
@Composable
private fun RadioCard() {
    val ctx = LocalContext.current
    var tick by remember { mutableStateOf(0) }
    var picking by remember { mutableStateOf(false) }
    val ask = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { tick++ }
    LaunchedEffect(Unit) { while (true) { delay(5_000); tick++ } }
    val saved = remember(tick) { network.hone.app.data.MeshRadio.savedName(ctx) }
    val st = remember(tick) { network.hone.app.data.MeshRadio.status }
    HoneBox {
        Text("Meshtastic radio", fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText)
        if (saved == null) Dim("Pick your radio once. After that HONE records everything it hears, in the background, " +
            "whenever it is near this phone. Pair it in Android's Bluetooth settings first (PIN on its screen, often 123456). " +
            "Close the Meshtastic app's connection: a radio takes one phone at a time.")
        else {
            Dim("$saved · ${st.link}" + (st.node?.let { " · $it" } ?: ""))
            Tech("packets ${st.packets} · errors ${st.errors}" + (st.lastError.takeIf { it.isNotEmpty() }?.let { " · $it" } ?: ""))
        }
        when {
            !network.hone.app.data.MeshRadio.canConnect(ctx) && android.os.Build.VERSION.SDK_INT >= 31 ->
                LineButton("Allow Bluetooth") { ask.launch(android.Manifest.permission.BLUETOOTH_CONNECT) }
            picking -> {
                val list = remember(tick) { network.hone.app.data.MeshRadio.bonded(ctx) }
                if (list.isEmpty()) Dim("No paired devices. Pair the radio in Android's Bluetooth settings, then come back.")
                list.forEach { d -> LineButton(d.name ?: d.address) { network.hone.app.data.MeshRadio.pair(ctx, d); picking = false; tick++ } }
                LineButton("Cancel") { picking = false }
            }
            else -> Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                LineButton(if (saved == null) "Choose radio" else "Change") { picking = true }
                if (saved != null) LineButton("Forget") { network.hone.app.data.MeshRadio.forget(ctx); tick++ }
                // store review: no radio at hand? replay a recorded session (other people's names replaced)
                if (network.hone.app.dist.Dist.STORE && saved == null) LineButton("Try a demo session") { network.hone.app.data.MeshRadio.startDemo(ctx); tick++ }
            }
        }
        val demo = remember(tick) { network.hone.app.data.MeshRadio.demoLog }
        if (demo.isNotEmpty()) {
            Tech(network.hone.app.data.MeshRadio.status.link + " · packets ${network.hone.app.data.MeshRadio.status.packets}")
            demo.forEach { Dim(it) }
        }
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
                contentDescription = if (open) "Less" else "More", tint = HoneTextDim)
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
            Text(if (s.running) "This phone's helper is connected" else "This phone's helper is stopped", fontWeight = FontWeight.Bold, color = ink)
        }
        Text(buildString {
            append("Talking to ${s.peers} devices")
            s.epoch?.let { append(" · round %,d".format(it.toLong())) }
            s.sealedToday?.let { append(" · $it sealed today") }
        }, fontSize = 13.sp, color = dim)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onToggle, Modifier.weight(1f).height(44.dp), shape = RoundedCornerShape(22.dp)) {
                Text(if (s.running) "Stop helper" else "Start helper", color = ink, fontWeight = FontWeight.Bold)
            }
            OutlinedButton(onNode, Modifier.weight(1f).height(44.dp), shape = RoundedCornerShape(22.dp)) {
                Text("Node details", color = Color(0xFFFFB677), fontWeight = FontWeight.Bold)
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
            Icon(Icons.Filled.ChevronRight, contentDescription = "Open", tint = HoneTextDim)
        }
    }
}
