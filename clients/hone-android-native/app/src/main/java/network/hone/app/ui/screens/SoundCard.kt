package network.hone.app.ui.screens

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import network.hone.app.R
import network.hone.app.service.NodeService
import network.hone.app.sound.SoundSensing
import network.hone.app.ui.theme.*

/** Sound sensing: bird check + ambient noise. Off until the user accepts the notice. */
@Composable
fun SoundCard() {
    val ctx = LocalContext.current
    val live by SoundSensing.live.collectAsStateWithLifecycle()
    var enabled by remember { mutableStateOf(SoundSensing.isEnabled(ctx)) }
    var showNotice by remember { mutableStateOf(false) }

    val micPerm = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { r ->
        if (r[Manifest.permission.RECORD_AUDIO] == true) {
            SoundSensing.acceptNoticeAndEnable(ctx)
            NodeService.start(ctx)   // re-enter foreground with the microphone type while visible
            enabled = true
        }
    }

    // The switch can also change from Birderlands (MicSync) or another screen: follow the saved state.
    LaunchedEffect(live.enabled) { enabled = SoundSensing.isEnabled(ctx) }
    LaunchedEffect(enabled) { if (enabled) { SoundSensing.start(ctx); NodeService.start(ctx) } }

    Column(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
            .padding(16.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Filled.GraphicEq, contentDescription = null,
                tint = if (enabled) HoneGreen else HoneTextFaint, modifier = Modifier.size(26.dp))
            Spacer(Modifier.width(14.dp))
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.hm_sound_title), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text(
                    if (enabled) stringResource(R.string.hm_sound_status, soundStatus(live.status), live.framesHeard, live.framesHuman)
                    else stringResource(R.string.hm_sound_off),
                    style = MaterialTheme.typography.labelSmall,
                    color = if (enabled) HoneGreen else HoneTextFaint,
                )
            }
            Switch(checked = enabled, onCheckedChange = { on ->
                if (on) showNotice = true else { SoundSensing.disable(ctx); enabled = false }
            })
        }
        if (enabled) {
            // Opt-in, off by default: keep listening after leaving HONE (shown in the notification).
            var bg by remember { mutableStateOf(SoundSensing.background(ctx)) }
            Spacer(Modifier.height(10.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bg_title), style = MaterialTheme.typography.bodyMedium)
                    Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bg_desc),
                        style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                }
                Switch(bg, { v -> bg = v; SoundSensing.setBackground(ctx, v) })
            }
            live.lastLeq?.let {
                Text(stringResource(R.string.hm_sound_noise, "%.1f".format(it)), style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            }
            Text(if (live.windowSpecies.isEmpty()) stringResource(R.string.hm_sound_window_none) else stringResource(R.string.hm_sound_window),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            live.windowSpecies.take(6).forEach {
                Text("  ${it.name} · ${(it.conf * 100).toInt()}%", style = MaterialTheme.typography.bodySmall)
            }
            if (live.reportsStored > 0) {
                Text(pluralStringResource(R.plurals.hm_sound_reports, live.reportsStored, live.reportsStored), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            }
        }
    }

    if (showNotice) {
        var ticked by remember { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { showNotice = false },
            title = { Text(stringResource(R.string.hm_sound_title)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    Text(SoundSensing.notice(ctx), style = MaterialTheme.typography.bodySmall)
                    Spacer(Modifier.height(12.dp))
                    Row(verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.clickable { ticked = !ticked }) {
                        Checkbox(checked = ticked, onCheckedChange = { ticked = it })
                        Text(stringResource(R.string.hm_sound_laws),
                            style = MaterialTheme.typography.bodySmall)
                    }
                }
            },
            confirmButton = {
                TextButton(enabled = ticked, onClick = {
                    showNotice = false
                    micPerm.launch(buildList {
                        add(Manifest.permission.RECORD_AUDIO)
                        if (android.os.Build.VERSION.SDK_INT >= 33) add(Manifest.permission.POST_NOTIFICATIONS)
                    }.toTypedArray())
                }) { Text(stringResource(R.string.hm_sound_turn_on)) }
            },
            dismissButton = { TextButton(onClick = { showNotice = false }) { Text(stringResource(R.string.hm_cancel)) } },
        )
    }
}

/** SoundSensing keeps English status words (telemetry and DeviceStatus read them); this shows them translated. */
@Composable
fun soundStatus(s: String): String {
    val num = Regex("""\d+""").find(s)?.value ?: ""
    return when {
        s == "starting…" -> stringResource(R.string.hm_snd_starting)
        s == "off" -> stringResource(R.string.hm_snd_off)
        s == "listening" -> stringResource(R.string.hm_snd_listening)
        s == "waiting" -> stringResource(R.string.hm_snd_waiting)
        s == "checking for birds" -> stringResource(R.string.hm_snd_checking)
        s == "paused: playing a reference call" -> stringResource(R.string.hm_snd_reference)
        s == "microphone permission needed" -> stringResource(R.string.hm_snd_permission)
        s == "paused: moving fast (vehicle)" -> stringResource(R.string.hm_snd_vehicle)
        s == "paused: microphone in use by another app" -> stringResource(R.string.hm_snd_other_app)
        s == "mic busy or blocked" -> stringResource(R.string.hm_snd_busy)
        s.startsWith("microphone silenced by Android") || s == "paused: microphone silenced" -> stringResource(R.string.hm_snd_silenced)
        s == "paused: HONE is not on screen" -> stringResource(R.string.hm_snd_off_screen)
        s.startsWith("paused: battery low") -> stringResource(R.string.hm_snd_battery, num)
        s.startsWith("quiet: next check in") -> stringResource(R.string.hm_snd_quiet, num)
        s.startsWith("model missing") -> stringResource(R.string.hm_snd_model_missing)
        s.startsWith("error:") -> stringResource(R.string.hm_snd_error, s.removePrefix("error:").trim())
        else -> s
    }
}
