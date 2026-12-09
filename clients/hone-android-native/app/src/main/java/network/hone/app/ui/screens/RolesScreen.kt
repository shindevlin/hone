package network.hone.app.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.HoneChain
import network.hone.app.data.Plain
import network.hone.app.ui.theme.*

/** Help run the network: Timekeeper (clock), Checking panel (decide), Sensor (sensor). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RolesScreen(onBack: () -> Unit, onKeys: (() -> Unit)? = null) {
    val ctx = LocalContext.current
    val acct = remember { runCatching { java.io.File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("") }
    var mine by remember { mutableStateOf<List<HoneChain.Position>?>(null) }
    var sheet by remember { mutableStateOf<Pair<String, Boolean>?>(null) }
    var tick by remember { mutableIntStateOf(0) }
    LaunchedEffect(acct, tick) {
        if (acct.isNotEmpty()) mine = withContext(Dispatchers.IO) { HoneChain.positions(acct)?.filter { HoneChain.isMine(acct, it.node) } }
    }
    val roles = listOf(
        Triple("clock", R.string.hm_roles_clock_what, R.string.hm_roles_clock_needs),
        Triple("decide", R.string.hm_roles_decide_what, R.string.hm_roles_decide_needs),
        Triple("sensor", R.string.hm_roles_sensor_what, R.string.hm_roles_sensor_needs),
    )
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HoneTitle(stringResource(R.string.hm_roles_title), Modifier.weight(1f))
            TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
        }
        Dim(stringResource(R.string.hm_roles_intro))
        roles.forEach { (role, what, needs) ->
            val held = mine?.filter { it.role == role }
            val on = !held.isNullOrEmpty()
            HoneBox(border = if (on) HoneGreen else HoneOutline) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(Plain.role(ctx, role), fontWeight = FontWeight.Bold, fontSize = 16.sp, color = HoneText, modifier = Modifier.weight(1f))
                    Text(when { mine == null -> "…"; on -> stringResource(R.string.hm_on); else -> stringResource(R.string.hm_off) }, fontSize = 12.sp, fontWeight = FontWeight.Bold,
                        color = if (on) HoneGreen else HoneTextFaint)
                }
                Tech(when (role) { "clock" -> "clock / witness seat"; "decide" -> "decide jury · seat"; else -> "sensor stake" })
                Dim(stringResource(what))
                Text(stringResource(R.string.hm_roles_needs, stringResource(needs)), fontSize = 13.sp, color = HoneText)
                if (on) Dim(stringResource(R.string.hm_roles_set_aside, held!!.joinToString(" · ") { ctx.getString(R.string.hm_roles_amount_on, Plain.hone(it.amount),
                    (if ('@' in it.node) ctx.getString(R.string.hm_roles_device, it.node.substringAfter('@').take(6)) else "@${it.node}")) }))
                if (on) LineButton(stringResource(R.string.hm_roles_stop), Modifier.fillMaxWidth(), enabled = acct.isNotEmpty()) { sheet = role to true }
                else InkButton(stringResource(R.string.hm_roles_take), enabled = acct.isNotEmpty()) { sheet = role to false }
            }
        }
        onKeys?.let { TextButton(it) { Text(stringResource(R.string.hm_roles_experts), color = HoneOrange, fontWeight = FontWeight.Bold) } }
    }
    sheet?.let { (role, stop) ->
        ModalBottomSheet({ sheet = null; tick++ }, containerColor = HoneSurface) {
            val node = mine?.firstOrNull { it.role == role }?.node ?: acct
            DelegateFlow(acct, initialNode = node, initialRole = role, initialUnstake = stop)
        }
    }
}
