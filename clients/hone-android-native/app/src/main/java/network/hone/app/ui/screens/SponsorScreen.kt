package network.hone.app.ui.screens

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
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
import org.json.JSONObject

/** Bring people in: invite link, back a new listener, vouchers (chain-gated), and who you back. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SponsorScreen(onBack: () -> Unit) {
    val ctx = LocalContext.current
    val acct = remember { runCatching { java.io.File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("") }
    var tab by rememberSaveable { mutableIntStateOf(0) }
    var backSheet by remember { mutableStateOf(false) }
    var vouchers by remember { mutableStateOf(ChainGate.Unknown) }
    var free by remember { mutableStateOf<Long?>(null) }
    var backed by remember { mutableStateOf<List<Pair<HoneChain.Position, JSONObject?>>?>(null) }
    LaunchedEffect(acct) {
        withContext(Dispatchers.IO) {
            vouchers = when (HoneChain.vouchersOn()) { true -> ChainGate.Live; false -> ChainGate.Off; null -> ChainGate.Unknown }
            if (acct.isNotEmpty()) {
                free = network.hone.app.data.ChainHttp.balanceHunits(acct)?.toLong()
                backed = HoneChain.positions(acct)?.filterNot { HoneChain.isMine(acct, it.node) }
                    ?.map { p -> p to (if ('@' in p.node) HoneChain.seat(p.node)?.takeIf { it.optBoolean("registered") } else null) }
            }
        }
    }
    val link = "https://honemesh.net/join?ref=$acct"

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HoneTitle(stringResource(R.string.acc_bring_people), Modifier.weight(1f))
            TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
        }
        Segmented(listOf(stringResource(R.string.acc_tab_invite), stringResource(R.string.acc_tab_vouchers), stringResource(R.string.acc_tab_backed)), tab) { tab = it }
        when (tab) {
            0 -> {
                HoneBox {
                    Dim(stringResource(R.string.acc_invite_link))
                    Text(link.removePrefix("https://"), fontFamily = HoneMono, fontWeight = FontWeight.Bold, fontSize = 14.sp, color = HoneText)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        LineButton(stringResource(R.string.acc_copy_link), Modifier.weight(1f), enabled = acct.isNotEmpty()) {
                            (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("HONE invite", link))
                        }
                        LineButton(stringResource(R.string.acc_share), Modifier.weight(1f), enabled = acct.isNotEmpty()) {
                            ctx.startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link), ctx.getString(R.string.acc_share_invite)))
                        }
                    }
                    Dim(stringResource(R.string.acc_invite_note), color = HoneTextFaint)
                }
                HoneBox {
                    Text(stringResource(R.string.acc_back_listener_title), fontWeight = FontWeight.Bold, color = HoneText)
                    Dim(stringResource(R.string.acc_back_listener_body))
                    Mono(free?.let { stringResource(R.string.acc_free_amount, Plain.hone(it)) } ?: "—", size = 13, bold = false)
                    InkButton(stringResource(R.string.acc_back_a_listener), enabled = acct.isNotEmpty()) { backSheet = true }
                }
            }
            1 -> {
                ComingSoon(stringResource(R.string.acc_tab_vouchers), stringResource(R.string.acc_vouchers_body), vouchers)
                if (vouchers == ChainGate.Live) Dim(stringResource(R.string.acc_vouchers_later))
                Tech(stringResource(R.string.acc_vouchers_tech))
            }
            else -> {
                Dim(stringResource(R.string.acc_backed_intro))
                val b = backed
                when {
                    acct.isEmpty() -> Dim(stringResource(R.string.acc_no_hone_account))
                    b == null -> Dim(stringResource(R.string.acc_asking_network))
                    b.isEmpty() -> Dim(stringResource(R.string.acc_back_nobody))
                }
                b?.forEach { (p, seat) -> BackedCard(p, seat) }
            }
        }
    }
    if (backSheet) ModalBottomSheet({ backSheet = false }, containerColor = HoneSurface) {
        DelegateFlow(acct, initialNode = "", initialRole = "sensor")
    }
}

@Composable
private fun BackedCard(p: HoneChain.Position, seat: JSONObject?) {
    val ctx = LocalContext.current
    HoneBox {
        Row {
            Text(if ('@' in p.node) stringResource(R.string.acc_backed_device, p.node.substringBefore('@'), p.node.substringAfter('@').take(6))
                else "@" + p.node,
                fontWeight = FontWeight.Bold, color = HoneText, modifier = Modifier.weight(1f))
            Mono(Plain.hone(p.amount), size = 13)
        }
        if (seat != null) {
            val target = seat.optLong("payback_target").coerceAtLeast(1)
            val own = seat.optLong("owner_stake")
            val txt = stringResource(R.string.acc_paid_back, Plain.hone(own.coerceAtMost(target)), Plain.hone(target))
            ProgressLine(own.toFloat() / target, label = txt)
            Dim(txt)
        } else Dim(stringResource(R.string.acc_take_back_hint, Plain.role(ctx, p.role)))
        Tech(stringResource(R.string.acc_stake_on, p.role, p.node.take(40)))
    }
}
