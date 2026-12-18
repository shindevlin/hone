package network.hone.app.ui.screens

import android.content.Context
import android.net.wifi.WifiManager
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.data.FlipperWifi
import network.hone.app.data.HoneAnnounceScanner
import network.hone.app.data.HotspotStore
import network.hone.app.ui.theme.*

/** A network in the "Add" list: heard by this phone, by the Flipper's Wi-Fi board, or both. */
private data class Nearby(val ssid: String, val rssi: Int, val secured: Boolean, val byPhone: Boolean, val byFlipper: Boolean,
                          val saved: Boolean, val current: Boolean)

/** Networks this phone hears now, strongest first, and the one it is connected to. Names only. */
@Suppress("DEPRECATION")
private fun phoneScan(ctx: Context): Pair<List<Nearby>, String?> = runCatching {
    val wm = ctx.applicationContext.getSystemService(WifiManager::class.java)
    runCatching { wm.startScan() }
    val current = wm.connectionInfo?.ssid?.trim('"')?.takeIf { it.isNotEmpty() && it != "<unknown ssid>" }
    val list = wm.scanResults.orEmpty().filter { it.SSID.isNotEmpty() }.groupBy { it.SSID }
        .map { (s, rs) -> val r = rs.maxBy { it.level }
            Nearby(s, r.level, !r.capabilities.contains("OPEN") && (r.capabilities.contains("WPA") || r.capabilities.contains("WEP") || r.capabilities.contains("SAE")),
                byPhone = true, byFlipper = false, saved = false, current = s == current) }
    list to current
}.getOrDefault(emptyList<Nearby>() to null)

/**
 * Flipper -> Wi-Fi networks. The Flipper uploads its own commits over a saved network when no phone picks them
 * up over Bluetooth. Networks go to the Flipper over the owner-only encrypted link and stay there: this screen
 * lists them by name and can remove them, nothing more.
 */
@Composable
fun FlipperWifiScreen(onBack: () -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val live by HoneAnnounceScanner.devices.collectAsStateWithLifecycle()
    val me = remember { runCatching { network.hone.app.telemetry.Telemetry.account(ctx) }.getOrNull() }
    val flipper = live.values.filter { it.signatureOk && it.owner.isNotEmpty() && it.owner == me }.maxByOrNull { it.lastSeenMs }

    var busy by remember { mutableStateOf<String?>(null) }
    var message by remember { mutableStateOf<String?>(null) }
    var saved by remember { mutableStateOf<List<FlipperWifi.Net>?>(null) }
    var mode by remember { mutableIntStateOf(0) }            // 0 list, 1 add network, 2 hotspot
    var hotspotSaved by remember { mutableStateOf(HotspotStore.get(ctx) != null) }

    fun run(label: String, op: suspend () -> FlipperWifi.Outcome, after: (FlipperWifi.Reply) -> Unit = {}) {
        if (busy != null) return
        busy = label; message = null
        scope.launch {
            val out = withContext(Dispatchers.IO) { op() }
            busy = null
            when (out) {
                is FlipperWifi.Outcome.Failed -> message = out.why.replaceFirstChar { it.uppercase() } + "."
                is FlipperWifi.Outcome.Done -> {
                    if (out.reply.op != FlipperWifi.OP_SCAN) saved = out.reply.nets
                    message = if (out.reply.result == FlipperWifi.Result.OK) null else out.reply.result.text.replaceFirstChar { it.uppercase() } + "."
                    if (out.reply.result == FlipperWifi.Result.OK) after(out.reply)
                }
            }
        }
    }

    LaunchedEffect(flipper?.deviceId) {
        val f = flipper ?: return@LaunchedEffect
        if (saved == null) run("Asking the Flipper", { FlipperWifi.call(ctx, f.pubkey, FlipperWifi.OP_LIST) })
    }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HoneTitle("Wi-Fi networks", Modifier.weight(1f))
            TextButton({ if (mode != 0) mode = 0 else onBack() }) { Text("Back", color = HoneOrange) }
        }
        if (flipper == null) {
            HoneBox { Dim("Bring your Flipper close to this phone (Bluetooth on). Only its owner's app can change its networks.") }
            return@Column
        }
        busy?.let { Row(verticalAlignment = Alignment.CenterVertically) {
            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = HoneOrange); Spacer(Modifier.width(10.dp)); Dim("$it...") } }
        message?.let { HoneBox(border = HoneAmber) { Dim(it, color = HoneText) } }

        when (mode) {
            1 -> AddNetwork(flipper.pubkey, saved.orEmpty(), busy != null, onSave = { ssid, pass ->
                run("Saving on the Flipper", { FlipperWifi.call(ctx, flipper.pubkey, FlipperWifi.OP_ADD, ssid, pass) }) { mode = 0 }
            }, scanFlipper = { done ->
                run("The Flipper is listening (up to 2 min)", { FlipperWifi.call(ctx, flipper.pubkey, FlipperWifi.OP_SCAN) }) { done(it.nets) }
            })
            3 -> ManualNetwork(busy != null) { ssid, pass ->
                run("Saving on the Flipper", { FlipperWifi.call(ctx, flipper.pubkey, FlipperWifi.OP_ADD, ssid, pass) }) { mode = 0 }
            }
            2 -> HotspotForm(busy != null) { h ->
                HotspotStore.save(ctx, h); hotspotSaved = true
                run("Sending your hotspot", { HotspotStore.send(ctx, flipper.pubkey) }) { mode = 0 }
            }
            else -> {
                Button({ mode = 2 }, Modifier.fillMaxWidth(), colors = ButtonDefaults.buttonColors(containerColor = HoneOrange)) {
                    Icon(Icons.Filled.WifiTethering, null); Spacer(Modifier.width(8.dp)); Text("Add this phone's hotspot to Flipper")
                }
                if (hotspotSaved) OutlinedButton({ run("Sending your hotspot", { HotspotStore.send(ctx, flipper.pubkey) }) },
                    Modifier.fillMaxWidth(), enabled = busy == null) { Text("Send my hotspot to this Flipper again") }
                Dim("Your Flipper sends its readings through your phone over Bluetooth. When no phone picks them up, it can " +
                    "upload them itself over a network saved here. A hotspot is used only when Bluetooth pickup fails.")
                HoneBox {
                    Text("Saved on Flipper ${flipper.deviceId.take(6)}", fontWeight = FontWeight.Bold, color = HoneText)
                    val list = saved
                    when {
                        list == null -> Dim("Not read yet.")
                        list.isEmpty() -> Dim("None yet.")
                        else -> list.forEach { n ->
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Icon(if (n.hotspot) Icons.Filled.WifiTethering else Icons.Filled.Wifi, null, tint = HoneTextDim)
                                Spacer(Modifier.width(10.dp))
                                Column(Modifier.weight(1f)) {
                                    Text(n.ssid, color = HoneText)
                                    if (n.hotspot) Tech("phone hotspot, used only when no phone picks up")
                                }
                                TextButton({ run("Removing", { FlipperWifi.call(ctx, flipper.pubkey, FlipperWifi.OP_DEL, n.ssid) }) },
                                    enabled = busy == null) { Text("Remove", color = HoneOrange) }
                            }
                        }
                    }
                    Row {
                        TextButton({ run("Asking the Flipper", { FlipperWifi.call(ctx, flipper.pubkey, FlipperWifi.OP_LIST) }) }, enabled = busy == null) {
                            Text("Refresh", color = HoneOrange) }
                        Spacer(Modifier.weight(1f))
                        TextButton({ mode = 1 }, enabled = busy == null && (saved?.size ?: 0) < FlipperWifi.SAVED_MAX) { Text("Add network", color = HoneOrange) }
                    }
                    OutlinedButton({ mode = 3 }, Modifier.fillMaxWidth(), enabled = busy == null && (saved?.size ?: 0) < FlipperWifi.SAVED_MAX) {
                        Text("Add network manually") }
                }
                Dim("Passwords go to the Flipper once over an encrypted link only your apps can open. They never come back " +
                    "to a phone, and nothing is sent to HONE servers or the chain.", color = HoneTextFaint)
            }
        }
    }
}

@Composable
private fun PasswordField(value: String, onChange: (String) -> Unit, label: String = "Password") {
    var show by remember { mutableStateOf(false) }
    OutlinedTextField(value, onChange, label = { Text(label) }, singleLine = true, modifier = Modifier.fillMaxWidth(),
        visualTransformation = if (show) VisualTransformation.None else PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
        trailingIcon = { IconButton({ show = !show }) {
            Icon(if (show) Icons.Filled.VisibilityOff else Icons.Filled.Visibility, if (show) "Hide password" else "Show password") } },
        isError = value.isNotEmpty() && !FlipperWifi.validPassword(value),
        supportingText = { if (value.isNotEmpty() && !FlipperWifi.validPassword(value)) Text("8 to 63 characters") })
}

@Composable
private fun AddNetwork(pubkey: String, saved: List<FlipperWifi.Net>, busy: Boolean, onSave: (String, String) -> Unit,
                       scanFlipper: (done: (List<FlipperWifi.Net>) -> Unit) -> Unit) {
    val ctx = LocalContext.current
    var phone by remember { mutableStateOf(emptyList<Nearby>()) }
    var current by remember { mutableStateOf<String?>(null) }
    var heard by remember { mutableStateOf<List<FlipperWifi.Net>?>(null) }
    var pick by remember { mutableStateOf<String?>(null) }
    var pass by remember { mutableStateOf("") }
    var share by remember { mutableStateOf("") }
    LaunchedEffect(pubkey) {
        val (l, c) = withContext(Dispatchers.IO) { phoneScan(ctx) }
        phone = l; current = c
        if (pick == null) pick = c
        scanFlipper { heard = it }
    }
    val names = saved.map { it.ssid }.toSet()
    val merged = (phone.map { it.ssid } + heard.orEmpty().map { it.ssid }).distinct().map { s ->
        val p = phone.firstOrNull { it.ssid == s }; val f = heard?.firstOrNull { it.ssid == s }
        Nearby(s, maxOf(p?.rssi ?: -127, f?.rssi ?: -127), p?.secured ?: f?.secured ?: true, p != null, f != null, s in names, s == current)
    }.sortedWith(compareByDescending<Nearby> { it.current }.thenByDescending { it.byFlipper }.thenByDescending { it.rssi })

    HoneBox {
        Text("Pick a network", fontWeight = FontWeight.Bold, color = HoneText)
        Dim(if (heard == null) "Networks this phone hears. The Flipper is listening too; its list joins in when it answers."
            else "Networks this phone and your Flipper hear. Ones the Flipper hears work best.")
        if (merged.isEmpty()) Dim("No networks heard yet. Check that Wi-Fi and location are on.")
        merged.take(16).forEach { n ->
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                RadioButton(pick == n.ssid, { pick = n.ssid; pass = "" })   // fills the editable form below
                Column(Modifier.weight(1f)) {
                    Text(n.ssid, color = HoneText)
                    Tech(listOfNotNull(if (n.current) "this phone is on it" else null, if (n.byFlipper) "Flipper hears it" else "phone only",
                        if (n.saved) "saved" else null, "${n.rssi} dBm").joinToString(" · "))
                }
                if (n.secured) Icon(Icons.Filled.Lock, "secured", tint = HoneTextFaint)
            }
        }
    }
    NetworkForm(pick ?: "", pass, busy, onSave, onSsid = { pick = it }, onPass = { pass = it })
    HoneBox {
        Text("Or paste a Wi-Fi share code", fontWeight = FontWeight.Bold, color = HoneText)
        Dim("If another device shows a Wi-Fi QR code, a scanner app can copy its text (it starts with WIFI:). Paste it here.")
        OutlinedTextField(share, { share = it; FlipperWifi.parseShare(it)?.let { (s, p) -> pick = s; pass = p } },
            label = { Text("WIFI:S:...;P:...;;") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
            visualTransformation = PasswordVisualTransformation())
    }
}

/**
 * The one form every path ends in: network name and password, both free text. The name can be any network,
 * hidden or out of range now; a scanned or prefilled name is only a starting point and stays editable.
 */
@Composable
private fun NetworkForm(ssid: String, pass: String, busy: Boolean, onSave: (String, String) -> Unit,
                        onSsid: (String) -> Unit, onPass: (String) -> Unit) {
    val ok = ssid.isNotBlank() && ssid.toByteArray().size <= FlipperWifi.SSID_MAX && FlipperWifi.validPassword(pass)
    HoneBox {
        Text("Network", fontWeight = FontWeight.Bold, color = HoneText)
        OutlinedTextField(ssid, onSsid, label = { Text("Network name (SSID)") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
            isError = ssid.toByteArray().size > FlipperWifi.SSID_MAX,
            supportingText = { Text("Any network, also hidden ones or ones not in range now. Must match exactly.") })
        PasswordField(pass, onPass)
        Dim("Type or paste it once. Leave it empty for an open network.")
        Button({ onSave(ssid, pass) }, Modifier.fillMaxWidth(), enabled = !busy && ok,
            colors = ButtonDefaults.buttonColors(containerColor = HoneOrange)) { Text("Save on Flipper") }
    }
}

@Composable
private fun ManualNetwork(busy: Boolean, onSave: (String, String) -> Unit) {
    var ssid by remember { mutableStateOf("") }
    var pass by remember { mutableStateOf("") }
    NetworkForm(ssid, pass, busy, onSave, onSsid = { ssid = it }, onPass = { pass = it })
}

@Composable
private fun HotspotForm(busy: Boolean, onSave: (HotspotStore.Hotspot) -> Unit) {
    val ctx = LocalContext.current
    val sys = remember { HotspotStore.readSystem(ctx) }        // only some phones allow this
    val prev = remember { HotspotStore.get(ctx) }
    var ssid by remember { mutableStateOf(sys?.ssid ?: prev?.ssid ?: HotspotStore.likelyName(ctx)) }
    var pass by remember { mutableStateOf(sys?.pass ?: prev?.pass ?: "") }
    HoneBox {
        Text("This phone's hotspot", fontWeight = FontWeight.Bold, color = HoneText)
        Dim("Only matters when Bluetooth pickup fails: then your Flipper can upload through this phone's hotspot " +
            "while it is on. It is never used while a HONE phone is picking up over Bluetooth.")
        if (sys != null) Dim("Read from this phone's hotspot settings.", color = HoneGreen)
        else Dim("Android does not let apps read the hotspot password. Type the name and password once, as shown in your hotspot settings.")
        OutlinedTextField(ssid, { ssid = it }, label = { Text("Hotspot name") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
            supportingText = { Text("A guess from this phone's name. Change it to exactly what your hotspot settings show.") })
        PasswordField(pass, { pass = it }, "Hotspot password")
        TextButton({ HotspotStore.openSettings(ctx) }) { Text("Open hotspot settings to copy it", color = HoneOrange) }
        Button({ onSave(HotspotStore.Hotspot(ssid.trim(), pass)) }, Modifier.fillMaxWidth(),
            enabled = !busy && ssid.isNotBlank() && ssid.toByteArray().size <= FlipperWifi.SSID_MAX && FlipperWifi.validPassword(pass),
            colors = ButtonDefaults.buttonColors(containerColor = HoneOrange)) { Text("Save and send to Flipper") }
        Dim("Kept encrypted on this phone and sent to each of your Flippers, including new ones you pair later.", color = HoneTextFaint)
    }
}
