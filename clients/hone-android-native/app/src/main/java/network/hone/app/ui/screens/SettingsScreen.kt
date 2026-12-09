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
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import network.hone.app.R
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
    "accel" to R.string.hm_ch_accel, "gyro" to R.string.hm_ch_gyro, "mag" to R.string.hm_ch_mag, "baro" to R.string.hm_ch_baro,
    "light" to R.string.hm_ch_light, "proximity" to R.string.hm_ch_proximity, "steps" to R.string.hm_ch_steps, "sound" to R.string.hm_ch_sound,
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
        Text(stringResource(R.string.orn_settings), style = MaterialTheme.typography.headlineMedium, color = MaterialTheme.colorScheme.primary)

        Section(stringResource(R.string.hm_set_account)) {
            val acct = network.hone.app.account.AccountStore
            val scope = rememberCoroutineScope()
            var tieMsg by remember { mutableStateOf<String?>(null) }
            var tied by remember { mutableStateOf(acct.chain(ctx)) }
            val onPhone = remember { acct.chainAccount(ctx) }
            if (acct.signedIn(ctx)) {
                Text(acct.email(ctx) ?: "", style = MaterialTheme.typography.bodyMedium)
                if (tied != null) Text(stringResource(R.string.hm_set_tied, tied.orEmpty()),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                else if (onPhone != null) {
                    Text(stringResource(R.string.hm_set_not_tied, onPhone),
                        style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                    OutlinedButton({
                        tieMsg = null
                        scope.launch {
                            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { runCatching { acct.tieChain(ctx) } }
                                .onSuccess { tied = acct.chain(ctx) }.onFailure { tieMsg = it.message }
                        }
                    }, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.hm_set_tie_btn, onPhone)) }
                }
                tieMsg?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error) }
                if (!acct.verified(ctx)) Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_verify_nudge),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                Text(acct.referrer(ctx)?.let { androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_consent_ref, it) }
                    ?: androidx.compose.ui.res.stringResource(network.hone.app.R.string.ob_consent_pool),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                TextButton({ acct.logout(ctx); onSignIn("login") }) { Text(stringResource(R.string.hm_set_sign_out)) }
            } else {
                Text(onPhone?.let { stringResource(R.string.hm_set_add_email_to, it) }
                    ?: stringResource(R.string.hm_set_add_email_plain),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                Button({ onSignIn("signup") }, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.hm_set_add_email_btn)) }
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

        Section(stringResource(R.string.hm_set_updates)) {
            val up = network.hone.app.update.AppUpdate
            var auto by remember { mutableStateOf(up.auto(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.hm_set_auto_update), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(auto, { auto = it; up.setAuto(ctx, it) })
            }
            Text(when {
                !auto -> stringResource(R.string.hm_set_update_tap)
                up.silentPossible(ctx) -> stringResource(R.string.hm_set_update_silent)
                android.os.Build.VERSION.SDK_INT < 31 -> stringResource(R.string.hm_set_update_old)
                else -> stringResource(R.string.hm_set_update_allow)
            }, style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            if (auto && android.os.Build.VERSION.SDK_INT >= 31 && !up.canInstall(ctx))
                OutlinedButton({ up.openInstallPermission(ctx) }) { Text(stringResource(R.string.hm_set_allow_installs)) }
            up.lastStatus(ctx)?.let { Text(stringResource(R.string.hm_set_last_update, it), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint) }
        }

        FlipperDevicesCard(onOpen = { onOpen("flipper") }, title = stringResource(R.string.hm_set_your_devices))

        Section(stringResource(R.string.hm_set_account_keys)) {
            val hasActive = remember { network.hone.app.data.ActiveKeyVault.has(ctx) }
            Text(if (hasActive) stringResource(R.string.hm_set_keys_active) else stringResource(R.string.hm_set_keys_none),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            OutlinedButton({ onOpen("accountkeys") }, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.hm_set_account_keys)) }
        }

        Section(androidx.compose.ui.res.stringResource(network.hone.app.R.string.sensors_title)) {
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.sensors_each_note),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            SoundCard()
            SensorSwitchesCard()
        }

        Section(androidx.compose.ui.res.stringResource(network.hone.app.R.string.crowd_title)) {
            var on by remember { mutableStateOf(network.hone.app.raw.EventMode.active(ctx)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.crowd_switch), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(on, { v -> on = v; if (v) network.hone.app.raw.EventMode.start(ctx, 4) else network.hone.app.raw.EventMode.stop(ctx) })
            }
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.crowd_desc), style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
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
            OutlinedButton({ onOpen("node") }) { Text(stringResource(R.string.hm_tab_node)) }
            OutlinedButton({ onOpen("wallet") }) { Text(stringResource(R.string.hm_tab_wallet)) }
            OutlinedButton({ onOpen("sensors") }) { Text(stringResource(R.string.hm_tab_sensors)) }
        }

        if (advanced) Section(stringResource(R.string.hm_tab_node)) {
            OutlinedTextField(nodeUrl, { nodeUrl = it.trim() }, label = { Text(stringResource(R.string.hm_set_node_url)) }, singleLine = true,
                modifier = Modifier.fillMaxWidth())
            OutlinedTextField(owner, { owner = it.trim() }, label = { Text(stringResource(R.string.hm_set_owner)) }, singleLine = true,
                modifier = Modifier.fillMaxWidth())
            OutlinedTextField(prefix, { prefix = it.trim() }, label = { Text(stringResource(R.string.hm_set_prefix)) }, singleLine = true,
                modifier = Modifier.fillMaxWidth())
        }

        if (advanced) Section(stringResource(R.string.hm_set_submit)) {
            Text(stringResource(R.string.hm_set_submit_note),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            CHANNELS.forEach { (id, label) ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(id in chans, { on -> if (on) chans.add(id) else chans.remove(id) })
                    Text(stringResource(label), style = MaterialTheme.typography.bodyMedium)
                }
            }
            Button(onClick = {
                saved = if (nodeUrl.isBlank() || owner.isBlank() || prefix.isBlank()) ctx.getString(R.string.hm_set_required)
                else runCatching {
                    file.parentFile?.mkdirs()
                    file.writeText(JSONObject()
                        .put("chain_id", cur.optString("chain_id", "hone"))
                        .put("owner", owner).put("node_url", nodeUrl).put("sensor_id_prefix", prefix)
                        .put("sensor_type", cur.optString("sensor_type", "continuous"))
                        .put("channels", JSONArray(chans.toList())).toString(2))
                    NodeService.stop(ctx); NodeService.start(ctx)
                    ctx.getString(R.string.hm_set_saved_restarted)
                }.getOrElse { ctx.getString(R.string.hm_set_save_failed, it.message) }
            }) { Text(stringResource(R.string.hm_set_save_restart)) }
            if (saved.isNotEmpty()) Text(saved, style = MaterialTheme.typography.labelSmall, color = HoneGreen)
            val keys = File(ctx.filesDir, "hone-node/sensor_pubkeys.json")
            if (keys.exists()) Text(stringResource(R.string.hm_set_device_keys, runCatching { JSONObject(keys.readText()).length() }.getOrDefault(0)),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }

        SoundCard()

        Section(stringResource(R.string.hm_set_birds_privacy)) {
            if (advanced) Text(
                if (network.hone.app.birds.BirdsSync.canSign(ctx)) stringResource(R.string.hm_set_posting_ok)
                else stringResource(R.string.hm_set_posting_missing),
                style = MaterialTheme.typography.labelSmall,
                color = if (network.hone.app.birds.BirdsSync.canSign(ctx)) HoneGreen else MaterialTheme.colorScheme.error,
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(stringResource(R.string.hm_set_show_name), style = MaterialTheme.typography.bodyMedium)
                    Text(stringResource(R.string.hm_set_show_name_sub),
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
                        Text(stringResource(R.string.hm_set_hone_mode), style = MaterialTheme.typography.bodyMedium)
                        Text(stringResource(R.string.hm_set_hone_mode_sub),
                            style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    }
                    Switch(honeMode, { honeMode = it; network.hone.app.ui.AppMode.setHone(ctx, it); network.hone.app.ui.AppMode.version.intValue++ })
                }
                if (honeMode) {
                    var light by remember { mutableStateOf(network.hone.app.ui.AppMode.light(ctx)) }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text(stringResource(R.string.hm_set_light), style = MaterialTheme.typography.bodyMedium)
                            Text(stringResource(R.string.hm_set_light_sub),
                                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                        }
                        Switch(light, { light = it; network.hone.app.ui.AppMode.setLight(ctx, it); network.hone.app.ui.AppMode.version.intValue++ })
                    }
                }
                VoiceprintExport()
            }
            Text(stringResource(R.string.hm_set_home_area),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            Text(stringResource(R.string.hm_set_radius, homeRadius.toInt()), style = MaterialTheme.typography.bodySmall)
            Slider(homeRadius, { homeRadius = it }, valueRange = 100f..5000f,
                onValueChangeFinished = { prefs.edit().putFloat("home_radius_m", homeRadius).apply() })
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = {
                    SightingsEngine.lastFix()?.let {
                        network.hone.app.home.HomeState.setManual(ctx, it.latitude, it.longitude)
                        homeSet = true
                    }
                }) { Text(if (homeSet) stringResource(R.string.hm_set_move_home) else stringResource(R.string.hm_set_set_home)) }
                if (homeSet) TextButton(onClick = {
                    network.hone.app.home.HomeState.decline(ctx); homeSet = false
                }) { Text(stringResource(R.string.hm_set_not_home)) }
            }
            if (!homeSet) Text(stringResource(R.string.hm_set_no_home),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            if (homeSet) {
                var homeWifiN by remember { mutableStateOf(network.hone.app.home.HomeState.homeWifiCount(ctx)) }
                Text(if (network.hone.app.home.HomeState.auto(ctx)) stringResource(R.string.hm_set_home_auto) else stringResource(R.string.hm_set_home_manual),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                if (homeWifiN > 0) Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.hm_set_home_wifi),
                        Modifier.weight(1f), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    TextButton({ network.hone.app.home.HomeState.forgetWifi(ctx); homeWifiN = 0 }) { Text(stringResource(R.string.hm_set_forget)) }
                }
            }
        }

        DeviceHistorySection()

        Section(stringResource(R.string.hm_set_about)) {
            val pi = remember { ctx.packageManager.getPackageInfo(ctx.packageName, 0) }
            Text("HONE ${pi.versionName} · ${ctx.packageName}", style = MaterialTheme.typography.bodySmall)
            Text(stringResource(R.string.hm_set_model, Perch.MODEL_ID), style = MaterialTheme.typography.bodySmall)
            Text("sha256 ${Perch.MODEL_SHA256.take(16)}…", style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            Text(stringResource(R.string.hm_set_credits),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            Text(stringResource(R.string.hm_set_source, SoundSensing.CODE_URL), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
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
                ctx.getString(R.string.hm_set_saved)
            }.getOrElse { ctx.getString(R.string.hm_set_could_not_save, it.message) }
        }.start()
    }
    TextButton({ save.launch("hone-voiceprint-shadow-${System.currentTimeMillis() / 1000}.json") }) {
        Text(stringResource(R.string.hm_set_vp_export), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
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
    Section(stringResource(R.string.hm_set_device_history)) {
        if (paused.isEmpty() && flippers.isEmpty())
            Text(stringResource(R.string.hm_set_devices_match),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        for ((key, reason) in paused) {
            Text(key, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            Text(stringResource(R.string.dev_hist_mismatch), style = MaterialTheme.typography.bodySmall)
            if (reason.isNotEmpty()) Text(reason, style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            OutlinedButton(onClick = {
                scope.launch(kotlinx.coroutines.Dispatchers.IO) {
                    msg = if (network.hone.app.data.DeviceSync.reanchor(ctx, key)) ctx.getString(R.string.hm_set_reanchored, key)
                          else ctx.getString(R.string.hm_set_no_node)
                    tick++
                }
            }) { Text(stringResource(R.string.hm_set_reanchor, key)) }
        }
        for (dev in flippers) {
            Text(stringResource(R.string.hm_set_flipper_dev, dev), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            Text(stringResource(R.string.dev_hist_mismatch), style = MaterialTheme.typography.bodySmall)
            OutlinedButton(onClick = {
                msg = ctx.getString(R.string.hm_set_connecting_flipper)
                network.hone.app.data.FlipperSync.reanchor(ctx, dev) { r -> msg = r; tick++ }
            }) { Text(stringResource(R.string.hm_set_reanchor_flipper)) }
        }
        if (paused.isNotEmpty() || flippers.isNotEmpty())
            Text(stringResource(R.string.hm_set_reanchor_note),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        if (msg.isNotEmpty()) Text(msg, style = MaterialTheme.typography.labelSmall)
    }
}
