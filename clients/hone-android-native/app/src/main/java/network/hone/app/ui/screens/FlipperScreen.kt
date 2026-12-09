package network.hone.app.ui.screens

import android.content.Context
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.birds.Places
import network.hone.app.data.FlipperLog
import network.hone.app.data.HoneAnnounceScanner
import network.hone.app.data.HoneDevice
import network.hone.app.sightings.Cells
import network.hone.app.sightings.SightingsEngine
import network.hone.app.telemetry.FlipperPublisher
import network.hone.app.ui.theme.*
import org.json.JSONArray
import java.net.URL
import java.util.Calendar

/** One Flipper as the app knows it: live from the BLE scanner, else from its remembered announce. */
data class FlipperInfo(
    val id: String, val owner: String, val battery: Int, val extPower: Boolean, val paused: Boolean,
    val caps: List<String>, val lastSeenMs: Long, val rssi: Int, val relayed: Int, val queued: Int,
) {
    /** Heard by this phone in the last 2 minutes. */
    val connected: Boolean get() = System.currentTimeMillis() - lastSeenMs < 120_000
}

object Flippers {
    fun list(ctx: Context, live: Map<String, HoneDevice>): List<FlipperInfo> {
        val known = FlipperLog.known(ctx).associateBy { it.id }
        val ids = (known.keys + live.values.filter { it.signatureOk }.map { it.deviceId }).distinct()
        return ids.mapNotNull { id ->
            val d = live[id]; val k = known[id]
            when {
                d != null && d.signatureOk -> FlipperInfo(id, d.owner, d.batteryPct, d.extPower, d.paused, d.caps,
                    maxOf(d.lastSeenMs, k?.lastSeenMs ?: 0), d.rssi, d.relayed, d.queued)
                k != null -> FlipperInfo(id, k.owner, k.battery, k.extPower, k.paused, k.caps, k.lastSeenMs, k.rssi, 0, 0)
                else -> null
            }
        }.sortedByDescending { it.lastSeenMs }
    }
}

internal fun flAgo(ctx: Context, ms: Long): String {
    if (ms <= 0) return ctx.getString(R.string.dev_never)
    val s = ((System.currentTimeMillis() - ms) / 1000).coerceAtLeast(0).toInt()
    return when {
        s < 60 -> ctx.getString(R.string.dev_ago_sec, s)
        s < 3600 -> ctx.getString(R.string.dev_ago_min, s / 60)
        s < 48 * 3600 -> ctx.getString(R.string.dev_ago_h, s / 3600)
        else -> ctx.resources.getQuantityString(R.plurals.dev_ago_days, s / 86400, s / 86400)
    }
}

private fun FlipperInfo.batteryText(ctx: Context) =
    if (battery in 0..100) ctx.getString(if (extPower) R.string.dev_battery_charging else R.string.dev_battery, battery) else ""

private fun FlipperInfo.statusLine(ctx: Context) =
    listOf(ctx.getString(R.string.dev_seen, flAgo(ctx, lastSeenMs)), batteryText(ctx), if (paused) ctx.getString(R.string.dev_paused) else "")
        .filter { it.isNotEmpty() }.joinToString(" · ")

/**
 * "Your devices": each Flipper with live status; tap one to see what it is seeing.
 * With [showEmpty] false the card is hidden until a Flipper has been heard (Ornigo Today).
 */
@Composable
fun FlipperDevicesCard(onOpen: () -> Unit, showEmpty: Boolean = true, title: String? = null) {
    val ctx = LocalContext.current
    val live by HoneAnnounceScanner.devices.collectAsStateWithLifecycle()
    var tick by remember { mutableIntStateOf(0) }
    LaunchedEffect(Unit) { while (true) { delay(15_000); tick++ } }
    val list by produceState(emptyList<FlipperInfo>(), live, tick) { value = withContext(Dispatchers.IO) { Flippers.list(ctx, live) } }
    if (list.isEmpty() && !showEmpty) return
    val me = remember { runCatching { network.hone.app.telemetry.Telemetry.account(ctx) }.getOrNull() }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        title?.let { Text(it.uppercase(), fontSize = 12.sp, fontWeight = FontWeight.Bold, letterSpacing = 1.sp, color = HoneTextDim) }
        if (list.isEmpty()) HoneBox(onClick = onOpen) {
            Text("Flipper", fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText)
            Dim(stringResource(R.string.dev_fl_none_card))
        }
        list.forEach { f ->
            HoneBox(border = if (f.connected) HoneGreen else HoneOutline, onClick = onOpen) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Dot(if (f.connected) HoneGreen else HoneAmber); Spacer(Modifier.width(10.dp))
                    Text(if (f.owner.isNotEmpty() && f.owner != me) stringResource(R.string.dev_fl_nearby_owner, f.owner) else "Flipper ${f.id.take(6)}", fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText, modifier = Modifier.weight(1f))
                    Text(stringResource(if (f.connected) R.string.dev_connected else R.string.dev_not_nearby), fontSize = 12.sp, fontWeight = FontWeight.Bold,
                        color = if (f.connected) HoneGreen else HoneAmber)
                    Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = stringResource(R.string.dev_open), tint = HoneTextDim)
                }
                Dim(f.statusLine(ctx))
                val capList = network.hone.app.raw.Capabilities.flipper(f.caps).sorted().joinToString(", ")
                Dim(stringResource(if ("wifi" !in f.caps) R.string.dev_can_sense_no_wifi else R.string.dev_can_sense, capList), color = HoneTextFaint)
                Dim(when {
                    !f.connected -> stringResource(R.string.dev_not_heard_lately)
                    f.relayed > 0 -> pluralStringResource(R.plurals.dev_relaying_batches, f.relayed, f.relayed)
                    else -> stringResource(R.string.dev_relaying)
                }, color = HoneTextFaint)
            }
        }
    }
}

/** What the Flipper is seeing, in plain English. Counts and scrambled ids only. */
@Composable
fun FlipperScreen(onBack: () -> Unit, onFirmware: () -> Unit = {}, onWifi: () -> Unit = {}) {
    val ctx = LocalContext.current
    val live by HoneAnnounceScanner.devices.collectAsStateWithLifecycle()
    val cov by SightingsEngine.live.collectAsStateWithLifecycle()
    var tick by remember { mutableIntStateOf(0) }
    LaunchedEffect(Unit) { while (true) { delay(15_000); tick++ } }
    var range by remember { mutableIntStateOf(1) }   // 0 = last hour, 1 = today
    val flippers by produceState(emptyList<FlipperInfo>(), live, tick) { value = withContext(Dispatchers.IO) { Flippers.list(ctx, live) } }
    val dayStart = remember(tick / 40) {
        Calendar.getInstance().apply { set(Calendar.HOUR_OF_DAY, 0); set(Calendar.MINUTE, 0); set(Calendar.SECOND, 0); set(Calendar.MILLISECOND, 0) }.timeInMillis
    }
    val week by produceState(emptyList<FlipperLog.Entry>(), tick) {
        value = withContext(Dispatchers.IO) { FlipperLog.read(ctx, System.currentTimeMillis() - 7 * 86_400_000L) }
    }
    val f = flippers.firstOrNull()
    val from = if (range == 0) System.currentTimeMillis() - 3_600_000L else dayStart
    val shown = week.filter { it.t >= from && (f == null || it.dev == f.id) }
    // Public index (counts only): what reached HONE today and how much was confirmed as this Flipper's.
    var index by remember { mutableStateOf<Triple<Int, Int, Long>?>(null) }   // batches, confirmed, newest t_min
    LaunchedEffect(f?.owner, tick / 8) {
        val fl = f ?: return@LaunchedEffect
        if (fl.owner.isEmpty()) return@LaunchedEffect
        index = withContext(Dispatchers.IO) {
            runCatching {
                val a = JSONArray(URL("https://honemesh.net/api/flipper/frames?owner=${fl.owner}&since=${dayStart / 60_000}&limit=2000").readText())
                val rows = (0 until a.length()).map { a.getJSONObject(it) }.filter { it.optString("sensor_id").contains(fl.id) }
                Triple(rows.size, rows.count { it.optBoolean("chain_ok", false) }, rows.maxOfOrNull { it.optLong("t_min") } ?: 0L)
            }.getOrNull()
        } ?: index
    }
    val pendingSend = remember(tick) { runCatching { FlipperPublisher.pending(ctx) }.getOrDefault(0) }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HoneTitle(f?.let { "Flipper ${it.id.take(6)}" } ?: "Flipper", Modifier.weight(1f))
            TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
        }
        Dim(stringResource(R.string.dev_fl_intro))
        OutlinedButton(onFirmware, modifier = Modifier.fillMaxWidth()) {
            Text(stringResource(R.string.fw_open))
        }
        OutlinedButton(onWifi, modifier = Modifier.fillMaxWidth()) {
            Icon(Icons.Filled.Wifi, null); Spacer(Modifier.width(8.dp)); Text(stringResource(R.string.dev_wifi_networks))
        }
        if (f == null) {
            HoneBox { Dim(stringResource(R.string.dev_fl_none)) }
            return@Column
        }
        // Status
        HoneBox(border = if (f.connected) HoneGreen else HoneOutline) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Dot(if (f.connected) HoneGreen else HoneAmber); Spacer(Modifier.width(10.dp))
                Text(stringResource(if (f.connected) R.string.dev_fl_connected_phone else R.string.dev_fl_not_near_phone), fontWeight = FontWeight.Bold, color = HoneText,
                    modifier = Modifier.weight(1f))
            }
            Dim(f.statusLine(ctx))
            val remoteMs = (index?.third ?: 0L) * 60_000L
            Dim(when {
                f.connected && f.queued > 0 -> pluralStringResource(R.plurals.dev_relayed_waiting, f.queued, f.queued)
                f.connected -> stringResource(R.string.dev_relayed_by_phone)
                remoteMs > f.lastSeenMs + 120_000 -> stringResource(R.string.dev_relayed_other, flAgo(ctx, remoteMs))
                else -> stringResource(R.string.dev_relayed_nobody)
            })
            Tech(stringResource(R.string.dev_fl_tech, f.id, f.owner.ifEmpty { "?" }, f.caps.joinToString(" "), f.rssi))
        }
        // Field alarm: this phone keeps failing to verify what the Flipper signs (FlipperHealth)
        val health = remember(tick, f.id) { network.hone.app.data.FlipperHealth.get(ctx, f.id) }
        if (health.alarm) HoneBox(border = HoneAmber) {
            Text(stringResource(R.string.dev_rejected_title), fontWeight = FontWeight.Bold, color = HoneText)
            Dim(pluralStringResource(R.plurals.dev_rejected_body, health.bad, health.bad))
            Tech(stringResource(R.string.dev_rejected_tech, flAgo(ctx, health.lastGoodMs), flAgo(ctx, health.lastBadMs)))
        }
        // Sensors the chain cannot verify yet: commits for them are held, never dropped (HoneAnnounceScanner)
        val mine = f.owner.isNotEmpty() && f.owner == remember { runCatching { network.hone.app.telemetry.Telemetry.account(ctx) }.getOrNull() }
        val held = remember(tick, f.id) { network.hone.app.data.FlipperHealth.reasons(ctx, f.id) }
        val needs by produceState<List<network.hone.app.data.FlipperEnroll.Need>?>(null, f.id, tick / 8) {
            value = if (!mine) null else withContext(Dispatchers.IO) { runCatching { network.hone.app.data.FlipperEnroll.missing(f.id) }.getOrNull() }
        }
        var confirm by remember { mutableStateOf(false) }
        var enrolling by remember { mutableStateOf(false) }
        var enrollOut by remember { mutableStateOf<List<String>>(emptyList()) }
        val scope = rememberCoroutineScope()
        val missingNames = needs.orEmpty().map { network.hone.app.data.FlipperSync.GROUPS[it.group] }
        if (held.isNotEmpty() || missingNames.isNotEmpty() || enrollOut.isNotEmpty()) HoneBox(border = HoneAmber) {
            Text(stringResource(R.string.dev_unreg_title), fontWeight = FontWeight.Bold, color = HoneText)
            held.forEach { Dim(stringResource(R.string.dev_held, it)) }
            if (missingNames.isNotEmpty()) Dim(stringResource(R.string.dev_not_enrolled, missingNames.joinToString(", ")))
            if (mine && missingNames.isNotEmpty()) Button({ confirm = true }, Modifier.fillMaxWidth(), enabled = !enrolling,
                colors = ButtonDefaults.buttonColors(containerColor = HoneOrange)) { Text(stringResource(if (enrolling) R.string.dev_enrolling else R.string.dev_enroll_missing)) }
            enrollOut.forEach { Tech(it) }
        }
        if (confirm) AlertDialog(onDismissRequest = { confirm = false },
            title = { Text(stringResource(R.string.dev_enroll_missing)) },
            text = { Text(stringResource(R.string.dev_enroll_confirm, missingNames.joinToString(", "))) },
            confirmButton = { TextButton({
                confirm = false; enrolling = true
                val list = needs.orEmpty()
                scope.launch {
                    enrollOut = withContext(Dispatchers.IO) { network.hone.app.data.FlipperEnroll.enroll(ctx, f.id, f.owner, list) }
                    enrolling = false
                }
            }) { Text(stringResource(R.string.dev_sign_enroll), color = HoneOrange) } },
            dismissButton = { TextButton({ confirm = false }) { Text(stringResource(R.string.dev_cancel)) } })
        Segmented(listOf(stringResource(R.string.dev_last_hour), stringResource(R.string.dev_today)), range) { range = it }
        // Timeline
        val buckets = if (range == 0) 12 else 24
        val span = if (range == 0) 300_000L else 3_600_000L
        val counts = IntArray(buckets).also { b ->
            shown.forEach { e -> val i = ((e.t - from) / span).toInt(); if (i in 0 until buckets) b[i] += e.n }
        }
        HoneBox {
            Text(stringResource(R.string.dev_activity), fontWeight = FontWeight.Bold, color = HoneText)
            val total = shown.sumOf { it.n }
            Dim(if (total == 0) stringResource(R.string.dev_activity_none)
                else pluralStringResource(if (range == 0) R.plurals.dev_activity_hour else R.plurals.dev_activity_today, total, total, shown.size))
            Bars(counts, stringResource(if (range == 0) R.string.dev_bars_hour else R.string.dev_bars_today))
            Row { Tech(stringResource(if (range == 0) R.string.dev_hour_ago else R.string.dev_midnight)); Spacer(Modifier.weight(1f)); Tech(stringResource(R.string.dev_now)) }
        }
        // What it noticed
        fun of(g: String) = shown.filter { it.group == g }
        val apsLine = if (cov.running && cov.apCount > 0) {
            val busy = cov.apChannels.entries.sortedByDescending { it.value }.take(3)
            listOfNotNull(
                pluralStringResource(R.plurals.dev_aps_around, cov.apCount, cov.apCount),
                cov.apStrongest?.let { stringResource(R.string.dev_aps_strongest, it) },
                if (busy.isNotEmpty()) stringResource(R.string.dev_aps_busiest, busy.joinToString(", ") { "${it.key} (${it.value})" }) else null,
            ).joinToString(" ")
        } else ""
        SenseCard(Icons.Filled.Wifi, stringResource(R.string.dev_wifi_networks), of("wifi"), apsLine, stringResource(R.string.dev_wifi_why))
        SenseCard(Icons.Filled.Groups, stringResource(R.string.dev_devices_around), emptyList(),
            if (!cov.running) stringResource(R.string.dev_start_helper_count)
            else if (cov.mobileAps > 0) pluralStringResource(R.plurals.dev_ble_crowd_hotspots, cov.bleCrowd, cov.bleCrowd, cov.mobileAps)
            else pluralStringResource(R.plurals.dev_ble_crowd, cov.bleCrowd, cov.bleCrowd),
            stringResource(R.string.dev_crowd_why))
        SenseCard(Icons.Filled.Radio, stringResource(R.string.dev_radio), of("subghz"), "", stringResource(R.string.dev_radio_why))
        SenseCard(Icons.Filled.SettingsRemote, stringResource(R.string.dev_ir), of("ir"), "", stringResource(R.string.dev_ir_why))
        val tags = of("tags")
        val tagIds = tags.takeLast(3).reversed().joinToString(" · ") { "#" + it.id.take(6) }
        SenseCard(Icons.Filled.Nfc, stringResource(R.string.dev_tags), tags,
            if (tagIds.isEmpty()) "" else stringResource(R.string.dev_scrambled_ids, tagIds),
            stringResource(R.string.dev_tags_why))
        // Places
        val places by produceState(emptyList<Pair<String, Int>>(), shown) { value = withContext(Dispatchers.IO) { placesOf(ctx, shown) } }
        HoneBox {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Filled.Place, null, tint = HoneOrange); Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.dev_places), fontWeight = FontWeight.Bold, color = HoneText, modifier = Modifier.weight(1f))
                Mono("${places.size}", 15)
            }
            if (places.isEmpty()) Dim(stringResource(R.string.dev_places_none))
            places.take(5).forEach { (label, n) -> Row { Dim(label, Modifier.weight(1f)); Dim(pluralStringResource(R.plurals.dev_batches, n, n)) } }
            Dim(stringResource(R.string.dev_places_private), color = HoneTextFaint)
        }
        // What it earns
        HoneBox {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Filled.Paid, null, tint = HoneOrange); Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.dev_earns), fontWeight = FontWeight.Bold, color = HoneText)
            }
            Dim(stringResource(R.string.dev_earns_body))
            val idx = index
            if (idx == null) Dim(stringResource(R.string.dev_asking_index))
            else {
                SplitBar(0f, idx.first.toFloat(), label = pluralStringResource(R.plurals.dev_batches_waiting, idx.first, idx.first))
                Dim(if (pendingSend > 0) stringResource(R.string.dev_index_today_pending, idx.first, idx.second, pendingSend)
                    else stringResource(R.string.dev_index_today, idx.first, idx.second))
                Dim(stringResource(R.string.dev_earned_none), color = HoneTextFaint)
            }
        }
    }
}

@Composable
private fun SenseCard(icon: ImageVector, title: String, es: List<FlipperLog.Entry>, extra: String, why: String) {
    val ctx = LocalContext.current
    HoneBox {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(icon, null, tint = HoneOrange); Spacer(Modifier.width(8.dp))
            Text(title, fontWeight = FontWeight.Bold, color = HoneText, modifier = Modifier.weight(1f))
            if (es.isNotEmpty()) Mono("${es.sumOf { it.n }}", 15)
        }
        if (es.isNotEmpty()) Dim(stringResource(R.string.dev_sense_flipper, es.sumOf { it.n }, es.size, flAgo(ctx, es.maxOf { it.t })))
        if (extra.isNotEmpty()) Dim(extra)
        if (es.isEmpty() && extra.isEmpty()) Dim(stringResource(R.string.dev_nothing_time))
        Dim(why, color = HoneTextFaint)
    }
}

@Composable
private fun Bars(v: IntArray, label: String) {
    val max = (v.maxOrNull() ?: 0).coerceAtLeast(1)
    val bar = HoneOrange; val track = HoneSurfaceHi
    Canvas(Modifier.fillMaxWidth().height(56.dp).semantics { contentDescription = label }) {
        val w = size.width / v.size; val gap = w * 0.2f
        v.forEachIndexed { i, n ->
            drawRect(track, Offset(i * w + gap / 2, size.height - 2f), Size(w - gap, 2f))
            if (n > 0) { val h = size.height * n / max; drawRect(bar, Offset(i * w + gap / 2, size.height - h), Size(w - gap, h)) }
        }
    }
}

/** Distinct private res-9 cells, named on the phone (offline place list). */
private fun placesOf(ctx: Context, es: List<FlipperLog.Entry>): List<Pair<String, Int>> =
    es.filter { it.cell != null }.groupBy { it.cell!! }.map { (c, l) ->
        val ll = runCatching { Cells.center(c) }.getOrNull()
        (ll?.let { runCatching { Places.nearestName(ctx, it.first, it.second) }.getOrNull() } ?: ctx.getString(R.string.dev_place_fallback, c.takeLast(10).take(4))) to l.size
    }.groupBy({ it.first }, { it.second }).map { it.key to it.value.sum() }.sortedByDescending { it.second }
