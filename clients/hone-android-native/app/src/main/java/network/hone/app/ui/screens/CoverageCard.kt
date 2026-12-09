package network.hone.app.ui.screens

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Map
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import network.hone.app.R
import network.hone.app.sightings.LiveCoverage
import network.hone.app.sightings.SightingsEngine
import network.hone.app.ui.theme.HoneGreen
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint

/** Live summary of the current 15-min window: what this phone would report for its cell. */
@Composable
fun CoverageCard(c: LiveCoverage, onFindMy: () -> Unit) {
    val ctx = LocalContext.current
    var routerCode by remember { mutableStateOf<String?>(null) }
    val bgLoc = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { }
    Column(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
            .padding(16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Filled.Map, contentDescription = null,
                tint = if (c.running) HoneGreen else HoneTextFaint, modifier = Modifier.size(24.dp))
            Spacer(Modifier.width(14.dp))
            Text(stringResource(R.string.hm_cov_title), style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
            if (c.running) {
                val left = ((c.windowEndsMs - System.currentTimeMillis()) / 60_000).coerceAtLeast(0)
                Text(stringResource(R.string.hm_cov_left, left), style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            }
        }
        if (!c.running) {
            Text(stringResource(R.string.hm_cov_starts), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
            return@Column
        }
        Spacer(Modifier.height(6.dp))
        val line = MaterialTheme.typography.labelSmall
        Text(listOfNotNull(
            c.cell?.let { stringResource(R.string.hm_cov_cell, it, c.cellRes.toString()) } ?: stringResource(R.string.hm_cov_cell_unknown),
            c.locAccM?.let { "±${it.toInt()} m" }, c.locAgeS?.let { stringResource(R.string.hm_cov_age, it) },
            c.locSrc.ifEmpty { null },
            if (c.fingerprintCells > 0) stringResource(R.string.hm_cov_fp, c.fingerprintCells) else null,
        ).joinToString(" · "),
            style = line, color = if (c.cell != null) HoneGreen else HoneTextFaint)
        val na = stringResource(R.string.hm_cov_na)
        val bands = listOf("2g" to "2.4", "5g" to "5", "6g" to "6").joinToString(" · ") { (k, n) ->
            if (k in c.bandsSupported) "$n GHz ${c.apByBand[k] ?: 0}" else "$n GHz $na"
        }
        Text(stringResource(R.string.hm_cov_aps, c.apCount, bands), style = line, color = HoneTextDim)
        Text(stringResource(R.string.hm_cov_ble, c.bleCrowd, c.honeDevices) +
            (if (c.mobileAps > 0) " · " + stringResource(R.string.hm_cov_mobile, c.mobileAps) else ""), style = line, color = HoneTextDim)
        Text(stringResource(R.string.hm_cov_scans, c.wifiScansOk, c.wifiScansRefused,
            when (c.wifiThrottled) { true -> stringResource(R.string.hm_on_lc); false -> stringResource(R.string.hm_off_lc); null -> "?" }), style = line, color = HoneTextFaint)
        Text(stringResource(R.string.hm_cov_adv, c.lidPrefix,
            if (c.advertising) stringResource(R.string.hm_cov_adv_on, c.advertMode) else stringResource(R.string.hm_off_lc),
            stringResource(if (c.seedDerived) R.string.hm_cov_from_hide else R.string.hm_cov_provisional),
            c.summariesStored, c.summariesQueued),
            style = line, color = HoneTextFaint)
        c.issues.forEach { Text(it, style = line, color = MaterialTheme.colorScheme.error) }
        (routerCode ?: c.routerPending)?.let {
            Text(stringResource(R.string.hm_cov_router, it), style = line, color = HoneGreen)
        }
        val locFg = stringResource(R.string.sig_issue_location_foreground)
        Row {
            TextButton(onClick = onFindMy) { Text(stringResource(R.string.hm_cov_find_my)) }
            TextButton(onClick = { routerCode = SightingsEngine.beginRouterRegistration() }) { Text(stringResource(R.string.hm_cov_add_router)) }
        }
        if (c.issues.any { it == locFg } && Build.VERSION.SDK_INT >= 29) {
            TextButton(onClick = {
                if (Build.VERSION.SDK_INT >= 30) {
                    // Android 11+: "all the time" can only be chosen in Settings.
                    ctx.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.fromParts("package", ctx.packageName, null)))
                } else bgLoc.launch(Manifest.permission.ACCESS_BACKGROUND_LOCATION)
            }) { Text(stringResource(R.string.hm_cov_allow_bg)) }
        }
    }
}
