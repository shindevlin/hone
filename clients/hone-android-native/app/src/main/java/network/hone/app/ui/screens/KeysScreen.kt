package network.hone.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.ActiveKeyVault
import network.hone.app.sightings.FindMy
import network.hone.app.sightings.RoleKeys
import network.hone.app.telemetry.Telemetry
import network.hone.app.ui.theme.*

/** Keys, grants and node, for experts: plain label, technical name under it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun KeysScreen(onBack: () -> Unit, onFindMy: () -> Unit, onNode: () -> Unit, vm: NodeViewModel = viewModel()) {
    val ctx = LocalContext.current
    val s by vm.state.collectAsStateWithLifecycle()
    val acct = remember { runCatching { java.io.File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("") }
    var keySheet by remember { mutableStateOf(false) }
    var tick by remember { mutableIntStateOf(0) }
    var grants by remember { mutableStateOf<Int?>(null) }
    var owned by remember { mutableIntStateOf(0) }
    LaunchedEffect(tick) {
        withContext(Dispatchers.IO) {
            val store = network.hone.app.sightings.SightingsEngine.storeOrNull() ?: network.hone.app.sightings.SightingStore(ctx.applicationContext)
            owned = runCatching { store.ownedDevices().size }.getOrDefault(0)
            grants = runCatching { store.sharedDevices().size }.getOrNull()
        }
    }
    val hasActive = remember(tick) { ActiveKeyVault.has(ctx) }
    fun has(r: String) = RoleKeys.has(ctx, r)
    val showName = remember { ctx.getSharedPreferences("hone_birds", android.content.Context.MODE_PRIVATE).getBoolean("show_name", false) }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.acc_keys_kicker), fontSize = 12.sp, color = HoneTextDim)
                HoneTitle(stringResource(R.string.acc_keys_grants_title))
            }
            TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
        }
        Dim(stringResource(R.string.acc_keys_intro))
        val onPhone = stringResource(R.string.acc_on_phone)
        val notHere = stringResource(R.string.acc_not_here)
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(18.dp)).background(HoneSurface).border(1.dp, HoneOutline, RoundedCornerShape(18.dp))) {
            ExpertRow(stringResource(R.string.acc_your_account), stringResource(R.string.acc_tech_account), if (acct.isEmpty()) stringResource(R.string.acc_none) else "@$acct",
                detail = stringResource(R.string.acc_owner_detail))
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_sending_key), stringResource(R.string.acc_tech_active), if (hasActive) onPhone else notHere, if (hasActive) HoneGreen else HoneTextDim,
                detail = stringResource(R.string.acc_sending_detail)) {
                LineButton(stringResource(if (hasActive) R.string.acc_manage else R.string.acc_add_sending_key)) { keySheet = true }
            }
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_posting_key), stringResource(R.string.acc_tech_posting), if (has("posting")) onPhone else notHere,
                detail = stringResource(R.string.acc_posting_detail))
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_share_key), stringResource(R.string.acc_tech_memo), if (has("memo")) onPhone else notHere,
                detail = stringResource(R.string.acc_share_detail))
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_hide_key), stringResource(R.string.acc_tech_hide), if (has("hide")) onPhone else stringResource(R.string.acc_granted_or_not),
                detail = stringResource(R.string.acc_hide_detail))
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_sharing_perms), stringResource(R.string.acc_tech_grants), grants?.let { pluralStringResource(R.plurals.acc_shared_with_you, it, it) } ?: "…",
                detail = stringResource(R.string.acc_sharing_detail)) {
                LineButton(stringResource(R.string.acc_keys_and_sharing)) { onFindMy() }
            }
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_device_keys), stringResource(R.string.acc_tech_device),
                if (owned == 0) stringResource(R.string.orn_this_phone) else pluralStringResource(R.plurals.acc_n_devices, owned + 1, owned + 1),
                detail = stringResource(R.string.acc_device_detail, Telemetry.deviceId(ctx)))
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_helper), stringResource(R.string.acc_tech_node), stringResource(if (s.running) R.string.acc_connected else R.string.acc_stopped),
                if (s.running) HoneGreen else HoneAmber,
                detail = pluralStringResource(R.plurals.acc_talking_to, s.peers, s.peers) +
                    (s.epoch?.let { stringResource(R.string.acc_detail_round, "%,d".format(it.toLong())) } ?: "") +
                    (s.seat?.let { stringResource(R.string.acc_detail_seat, it) } ?: "") + ".") {
                LineButton(stringResource(R.string.acc_node_details)) { onNode() }
            }
            HorizontalDivider(color = HoneOutline)
            ExpertRow(stringResource(R.string.acc_name_on_birds), stringResource(R.string.acc_tech_namer), if (showName && acct.isNotEmpty()) "@$acct" else stringResource(R.string.acc_hidden),
                detail = stringResource(R.string.acc_name_detail))
        }
    }
    if (keySheet) ModalBottomSheet({ keySheet = false; tick++ }, containerColor = HoneSurface) {
        Column(Modifier.padding(24.dp)) { ActiveKeyCard(acct) { tick++ } }
    }
}
