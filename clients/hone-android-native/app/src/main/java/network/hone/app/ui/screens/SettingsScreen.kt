package network.hone.app.ui.screens

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import network.hone.app.service.NodeService
import network.hone.app.sightings.SightingsEngine
import network.hone.app.sound.Perch
import network.hone.app.sound.SoundSensing
import network.hone.app.ui.theme.*
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

private val CHANNELS = listOf(
    "accel" to "Accelerometer", "gyro" to "Gyroscope", "mag" to "Magnetometer", "baro" to "Barometer",
    "light" to "Light", "proximity" to "Proximity", "steps" to "Steps", "sound" to "Sound (bird + noise reports)",
)

/** Live settings: node connection, what this phone submits, sound, birds privacy, about. */
@Composable
fun SettingsScreen(simple: Boolean = false, onOpen: (String) -> Unit = {}, onSignIn: (String) -> Unit = {}) {
    val ctx = LocalContext.current
    var advanced by remember { mutableStateOf(!simple) }
    val file = remember { File(ctx.filesDir, "hone-node/sensor_settings.json") }
    val cur = remember { runCatching { JSONObject(file.readText()) }.getOrDefault(JSONObject()) }
    var nodeUrl by remember { mutableStateOf(cur.optString("node_url", "").ifBlank { network.hone.app.data.ChainHttp.PUBLIC_BASE }) }
    var owner by remember { mutableStateOf(cur.optString("owner", "")) }
    // Saved prefix kept as is (enrolled sensor ids); new installs: model + this phone's key hash (PhoneSensorId).
    var prefix by remember { mutableStateOf(network.hone.app.data.PhoneSensorId.forThisPhone(ctx, cur.optString("sensor_id_prefix", ""))) }
    val chans = remember {
        val a = cur.optJSONArray("channels"); mutableStateListOf<String>().apply {
            if (a != null) for (i in 0 until a.length()) add(a.getString(i))
        }
    }
    var saved by remember { mutableStateOf("") }

    val prefs = remember { ctx.getSharedPreferences("hone_birds", Context.MODE_PRIVATE) }
    var showName by remember { mutableStateOf(prefs.getBoolean("show_name", false)) }
    var homeRadius by remember { mutableFloatStateOf(prefs.getFloat("home_radius_m", 500f)) }
    var homeSet by remember { mutableStateOf(prefs.contains("home_lat")) }

    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(top = 24.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Text("Settings", style = MaterialTheme.typography.headlineMedium, color = MaterialTheme.colorScheme.primary)

        Section("Account") {
            val acct = network.hone.app.account.AccountStore
            val scope = rememberCoroutineScope()
            var tieMsg by remember { mutableStateOf<String?>(null) }
            var tied by remember { mutableStateOf(acct.chain(ctx)) }
            val onPhone = remember { acct.chainAccount(ctx) }
            if (acct.signedIn(ctx)) {
                Text(acct.email(ctx) ?: "", style = MaterialTheme.typography.bodyMedium)
                if (tied != null) Text("Hone account @$tied (the same account and data as the chain account)",
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                else if (onPhone != null) {
                    Text("This email isn't tied to @$onPhone yet. Tie it so the website and Birderlands see the same account and data.",
                        style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                    OutlinedButton({
                        tieMsg = null
                        scope.launch {
                            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { runCatching { acct.tieChain(ctx) } }
                                .onSuccess { tied = acct.chain(ctx) }.onFailure { tieMsg = it.message }
                        }
                    }, modifier = Modifier.fillMaxWidth()) { Text("Tie this email to @$onPhone") }
                }
                tieMsg?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error) }
                if (!acct.verified(ctx)) Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_verify_nudge),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                Text(acct.referrer(ctx)?.let { androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_consent_ref, it) }
                    ?: androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_consent_pool),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                TextButton({ acct.logout(ctx); onSignIn("login") }) { Text("Sign out") }
            } else {
                Text(onPhone?.let { "Add an email and password to @$it, so you can sign in to honemesh.net and Birderlands as the same account." }
                    ?: "Add an email and password, so you can sign in to honemesh.net and Birderlands.",
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                Button({ onSignIn("signup") }, modifier = Modifier.fillMaxWidth()) { Text("Add your email") }
                OutlinedButton({ onSignIn("login") }, modifier = Modifier.fillMaxWidth()) {
                    Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_have_account))
                }
            }
            var digest by remember { mutableStateOf(network.hone.app.engage.Engagement.digestEnabled(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.set_digest), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(digest, { digest = it; network.hone.app.engage.Engagement.setDigest(ctx, it) })
            }
        }

        Section("Relay") {
            val sc = network.hone.app.data.HoneAnnounceScanner
            var nearby by remember { mutableStateOf(sc.relayNearby(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Relay nearby Hone devices", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(nearby, { nearby = it; sc.setRelayNearby(ctx, it) })
            }
            Text("Carries readings that other people's Hone Flippers have already signed to the chain, checked against " +
                "their key on chain, never re-signed. This phone adds when and where it heard them (your exact spot " +
                "stays hidden for 24 h, and always at home). Your own devices are always relayed.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }

        Section("Health report") {
            var health by remember { mutableStateOf(network.hone.app.telemetry.AppHealth.chainOn(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Post a health heartbeat to the chain", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(health, { health = it; network.hone.app.telemetry.AppHealth.setChainOn(ctx, it) })
            }
            Text("Every 15 minutes: app version, Flipper and radio links, queued readings and the last upload errors. " +
                "No location, no messages, no keys. Lets us see from afar why something isn't recording.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }

        Section("Updates") {
            val up = network.hone.app.update.AppUpdate
            var auto by remember { mutableStateOf(up.auto(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Install updates automatically", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(auto, { auto = it; up.setAuto(ctx, it) })
            }
            Text(when {
                !auto -> "You'll get a notification and tap Install."
                up.silentPossible(ctx) -> "On Wi-Fi, HONE installs new versions itself, only when they're signed with the same key as this app."
                android.os.Build.VERSION.SDK_INT < 31 -> "This Android version needs a tap for each update."
                else -> "Allow HONE to install apps once, then updates install themselves."
            }, style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            if (auto && android.os.Build.VERSION.SDK_INT >= 31 && !up.canInstall(ctx))
                OutlinedButton({ up.openInstallPermission(ctx) }) { Text("Allow installs from HONE") }
            up.lastStatus(ctx)?.let { Text("Last update: $it", style = MaterialTheme.typography.labelSmall, color = HoneTextFaint) }
        }

        FlipperDevicesCard(onOpen = { onOpen("flipper") }, title = "Your devices")

        Section("Account keys") {
            val hasActive = remember { network.hone.app.data.ActiveKeyVault.has(ctx) }
            Text(if (hasActive) "Sending key on this phone, locked with your password." else "Sending key, agent key and what your agent has staked.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            OutlinedButton({ onOpen("accountkeys") }, modifier = Modifier.fillMaxWidth()) { Text("Account keys") }
        }

        Section("Event mode") {
            var on by remember { mutableStateOf(network.hone.app.raw.EventMode.active(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Scan more often for 4 hours", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(on, { v -> on = v; if (v) network.hone.app.raw.EventMode.start(ctx, 4) else network.hone.app.raw.EventMode.stop(ctx) })
            }
            Text("For a market, a game or a walk: Wi-Fi and Bluetooth are scanned as often as Android allows while the app is open. " +
                "Attach the Wi-Fi board to your Flipper to add crowd counts.", style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }

        Section(androidx.compose.ui.res.stringResource(network.hone.app.R.string.lang_title)) {
            network.hone.app.ui.screens.LanguagePicker()
            OutlinedButton({ onOpen("howto") }, modifier = Modifier.fillMaxWidth()) {
                Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.howto_open))
            }
        }

        if (simple) TextButton({ advanced = !advanced }) {
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.set_advanced) + if (advanced) " ▾" else " ▸")
        }
        if (simple && advanced) Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton({ onOpen("node") }) { Text("Node") }
            OutlinedButton({ onOpen("wallet") }) { Text("Wallet") }
            OutlinedButton({ onOpen("sensors") }) { Text("Sensors") }
        }

        if (advanced) Section("Node") {
            OutlinedTextField(nodeUrl, { nodeUrl = it.trim() }, label = { Text("Node URL") }, singleLine = true,
                modifier = Modifier.fillMaxWidth())
            OutlinedTextField(owner, { owner = it.trim() }, label = { Text("Owner account") }, singleLine = true,
                modifier = Modifier.fillMaxWidth())
            OutlinedTextField(prefix, { prefix = it.trim() }, label = { Text("Sensor ID prefix") }, singleLine = true,
                modifier = Modifier.fillMaxWidth())
        }

        if (advanced) Section("Submit to chain") {
            Text("Each checked sensor commits signed readings every 30 s. The GPS sensor itself is never submitted. " +
                "Every reading this phone relays or makes carries when it was taken, which device heard it and where: " +
                "the public sees only the grid cell; the exact spot is encrypted and opens 24 h later, never inside your home zone (1 km around Home).",
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            CHANNELS.forEach { (id, label) ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(id in chans, { on -> if (on) chans.add(id) else chans.remove(id) })
                    Text(label, style = MaterialTheme.typography.bodyMedium)
                }
            }
            Button(onClick = {
                saved = if (nodeUrl.isBlank() || owner.isBlank() || prefix.isBlank()) "Node URL, owner and prefix are required."
                else runCatching {
                    file.parentFile?.mkdirs()
                    file.writeText(JSONObject()
                        .put("chain_id", cur.optString("chain_id", "hone"))
                        .put("owner", owner).put("node_url", nodeUrl).put("sensor_id_prefix", prefix)
                        .put("sensor_type", cur.optString("sensor_type", "continuous"))
                        .put("channels", JSONArray(chans.toList())).toString(2))
                    NodeService.stop(ctx); NodeService.start(ctx)
                    "Saved. Node restarted."
                }.getOrElse { "Save failed: ${it.message}" }
            }) { Text("Save and restart node") }
            if (saved.isNotEmpty()) Text(saved, style = MaterialTheme.typography.labelSmall, color = HoneGreen)
            val keys = File(ctx.filesDir, "hone-node/sensor_pubkeys.json")
            if (keys.exists()) Text("Device keys to enroll: " + runCatching { JSONObject(keys.readText()).length() }.getOrDefault(0),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }

        SoundCard()

        Section("Birds privacy") {
            if (advanced) Text(
                if (network.hone.app.birds.BirdsSync.canSign(ctx)) "Posting key imported: sightings and photos are signed by your account."
                else "Import your posting key (Sensors > Find my things > keys) to publish sightings and photos.",
                style = MaterialTheme.typography.labelSmall,
                color = if (network.hone.app.birds.BirdsSync.canSign(ctx)) HoneGreen else MaterialTheme.colorScheme.error,
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Show my name on public sightings", style = MaterialTheme.typography.bodyMedium)
                    Text("Off: your name is hidden on the public map; HONE still verifies your posting key.",
                        style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                }
                Switch(showName, { showName = it; prefs.edit().putBoolean("show_name", it).apply() })
            }
            run {
                var share by remember { mutableStateOf(network.hone.app.birds.BirdsSync.labelsOptIn(ctx)) }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.set_labels_share), style = MaterialTheme.typography.bodyMedium)
                        Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.set_labels_share_sub),
                            style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    }
                    Switch(share, { share = it; network.hone.app.birds.BirdsSync.setLabelsOptIn(ctx, it) })
                }
            }
            if (advanced) {
                var tiered by remember { mutableStateOf(network.hone.app.birds.BirdsSync.tiered(ctx)) }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.set_publish_tiered), style = MaterialTheme.typography.bodyMedium)
                        Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.set_publish_tiered_sub),
                            style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    }
                    Switch(tiered, { tiered = it; network.hone.app.birds.BirdsSync.setTiered(ctx, it) })
                }
                var honeMode by remember { mutableStateOf(network.hone.app.ui.AppMode.hone(ctx)) }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text("HONE mode", style = MaterialTheme.typography.bodyMedium)
                        Text("Shows the wallet, node, sensors and keys. Off: Ornigo only (Map, Listen, Birds, Today).",
                            style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    }
                    Switch(honeMode, { honeMode = it; network.hone.app.ui.AppMode.setHone(ctx, it); network.hone.app.ui.AppMode.version.intValue++ })
                }
                if (honeMode) {
                    var light by remember { mutableStateOf(network.hone.app.ui.AppMode.light(ctx)) }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text("HONE light colours (preview)", style = MaterialTheme.typography.bodyMedium)
                            Text("Paper and ink for the HONE screens. Off: the night colours.",
                                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                        }
                        Switch(light, { light = it; network.hone.app.ui.AppMode.setLight(ctx, it); network.hone.app.ui.AppMode.version.intValue++ })
                    }
                }
                VoiceprintExport()
            }
            Text("Home area: sightings inside it are shown at about 5 km. Elsewhere, at most a block (about 170 m). With no home area, everything is shown at about 5 km.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            Text("Radius ${homeRadius.toInt()} m", style = MaterialTheme.typography.bodySmall)
            Slider(homeRadius, { homeRadius = it }, valueRange = 100f..5000f,
                onValueChangeFinished = { prefs.edit().putFloat("home_radius_m", homeRadius).apply() })
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = {
                    SightingsEngine.lastFix()?.let {
                        network.hone.app.home.HomeState.setManual(ctx, it.latitude, it.longitude)
                        homeSet = true
                    }
                }) { Text(if (homeSet) "Move home here" else "Set home here") }
                if (homeSet) TextButton(onClick = {
                    network.hone.app.home.HomeState.decline(ctx); homeSet = false
                }) { Text("Not home") }
            }
            if (!homeSet) Text("No home yet. It is set automatically after a few nights at home, or set it here (needs a location fix).",
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            if (homeSet) {
                var homeWifiN by remember { mutableStateOf(network.hone.app.home.HomeState.homeWifiCount(ctx)) }
                Text(if (network.hone.app.home.HomeState.auto(ctx)) "Set automatically from where this phone spends its nights. Kept private, never shared." else "Set by you. Kept private, never shared.",
                    style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                if (homeWifiN > 0) Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("Home Wi-Fi remembered as a scrambled code on this phone. While connected, the phone counts as at home.",
                        Modifier.weight(1f), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    TextButton({ network.hone.app.home.HomeState.forgetWifi(ctx); homeWifiN = 0 }) { Text("Forget") }
                }
            }
        }

        DeviceHistorySection()

        Section("About") {
            val pi = remember { ctx.packageManager.getPackageInfo(ctx.packageName, 0) }
            Text("HONE ${pi.versionName} · ${ctx.packageName}", style = MaterialTheme.typography.bodySmall)
            Text("Species model: ${Perch.MODEL_ID}", style = MaterialTheme.typography.bodySmall)
            Text("sha256 ${Perch.MODEL_SHA256.take(16)}…", style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            Text("Perch v2 © Google, Apache-2.0. English names: Wikidata (CC0). Species photos: Wikimedia Commons, credited per photo.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            Text("Source: ${SoundSensing.CODE_URL}", style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        }
    }
}

@Composable
private fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp)).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        content()
    }
}

/** Hidden debug export for the voiceprint shadow test: candidates, nights, likelihoods. No voiceprints. */
@Composable
private fun VoiceprintExport() {
    val ctx = androidx.compose.ui.platform.LocalContext.current
    var msg by remember { mutableStateOf("") }
    val save = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.CreateDocument("application/json")) { uri ->
        if (uri != null) Thread {
            msg = runCatching {
                ctx.contentResolver.openOutputStream(uri)!!.use { it.write(network.hone.app.sound.VoiceprintShadow.export(ctx).toByteArray()) }
                "Saved."
            }.getOrElse { "Could not save: ${it.message}" }
        }.start()
    }
    TextButton({ save.launch("hone-voiceprint-shadow-${System.currentTimeMillis() / 1000}.json") }) {
        Text("Voiceprint test export", style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
    }
    if (msg.isNotEmpty()) Text(msg, style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
}

/**
 * Sync before submit: device keys whose submissions are paused because the chain holds commits that
 * are not in this device's history (a copied phone or Flipper, or one restored from an old backup).
 */
@Composable
private fun DeviceHistorySection() {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var tick by remember { mutableIntStateOf(0) }
    val paused = remember(tick) { network.hone.app.data.DeviceSync.paused(ctx) }
    val flippers = remember(tick) { network.hone.app.data.FlipperSync.mismatched(ctx) }
    var msg by remember { mutableStateOf("") }
    Section("Device history") {
        if (paused.isEmpty() && flippers.isEmpty())
            Text("Every device this phone signs for matches the chain.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        for ((key, reason) in paused) {
            Text(key, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            Text(network.hone.app.data.DeviceSync.MISMATCH_TEXT, style = MaterialTheme.typography.bodySmall)
            if (reason.isNotEmpty()) Text(reason, style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            OutlinedButton(onClick = {
                scope.launch(kotlinx.coroutines.Dispatchers.IO) {
                    msg = if (network.hone.app.data.DeviceSync.reanchor(ctx, key)) "$key re-anchored on the chain's head."
                          else "No node answered; try again when online."
                    tick++
                }
            }) { Text("Re-anchor $key") }
        }
        for (dev in flippers) {
            Text("Flipper $dev", style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            Text(network.hone.app.data.DeviceSync.MISMATCH_TEXT, style = MaterialTheme.typography.bodySmall)
            OutlinedButton(onClick = {
                msg = "Connecting to the Flipper\u2026"
                network.hone.app.data.FlipperSync.reanchor(ctx, dev) { r -> msg = r; tick++ }
            }) { Text("Re-anchor Flipper") }
        }
        if (paused.isNotEmpty() || flippers.isNotEmpty())
            Text("Re-anchor only if this is the only copy of the device. It continues after the chain's last commit " +
                "with a new sequence number; nothing already signed is re-used.",
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        if (msg.isNotEmpty()) Text(msg, style = MaterialTheme.typography.labelSmall)
    }
}
