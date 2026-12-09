package network.hone.app.ui.screens

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import network.hone.app.R
import network.hone.app.data.Tx
import network.hone.app.data.TxDirection
import network.hone.app.data.TxStatus
import network.hone.app.ui.BiometricGate
import network.hone.app.ui.components.QrCode
import network.hone.app.ui.theme.*

/**
 * Wallet screen. Built around "push button, no copy-paste":
 *   - Receive: shows a QR of the address; a single tap copies it (with haptic).
 *   - Send: button-driven, gated by BiometricGate before the sign-request.
 *   - History: tx list with direction + status.
 * The private key never surfaces here — it stays in the Rust keystore.
 */
@Composable
fun WalletScreen(vm: WalletViewModel = viewModel(), onEarnings: () -> Unit = {}, onSponsor: (() -> Unit)? = null, onKeys: (() -> Unit)? = null, onCards: (() -> Unit)? = null) {
    val identity by vm.identity.collectAsStateWithLifecycle()
    val history by vm.history.collectAsStateWithLifecycle()
    var showReceive by remember { mutableStateOf(false) }
    var showKey by remember { mutableStateOf(false) }
    var tab by rememberSaveable { mutableIntStateOf(0) }
    val acct = identity.address
    var positions by remember { mutableStateOf<List<network.hone.app.data.HoneChain.Position>?>(null) }
    LaunchedEffect(acct, identity.balanceHunits) {
        if (acct.isNotEmpty()) positions = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
            runCatching { network.hone.app.data.HoneChain.positions(acct) }.getOrNull() } ?: positions
    }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("HONE", fontFamily = OrnDisplay, fontWeight = FontWeight.SemiBold, fontSize = 18.sp, letterSpacing = 3.sp,
                color = HoneOrange, modifier = Modifier.weight(1f))
            Text(identity.name, fontSize = 13.sp, color = HoneTextDim)
        }
        YouHave(identity.balanceHunits.toLong().takeIf { identity.balanceKnown }, positions, acct, onEarnings)

        Segmented(listOf(stringResource(R.string.acc_tab_send), stringResource(R.string.acc_back_title)), tab) { tab = it }
        HoneBox {
            if (acct.isEmpty()) Dim(stringResource(R.string.acc_no_account_yet))
            else if (tab == 0) SendFlow(acct, inline = true) else DelegateFlow(acct, inline = true)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            LineButton(stringResource(R.string.acc_receive), Modifier.weight(1f)) { showReceive = true }
            LineButton(stringResource(R.string.acc_sending_key), Modifier.weight(1f)) { showKey = true }
        }
        if (onSponsor != null) HoneBox(onClick = onSponsor) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.acc_bring_people), fontWeight = FontWeight.Bold, color = HoneText, modifier = Modifier.weight(1f))
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = HoneTextDim)
            }
            Dim(stringResource(R.string.acc_bring_people_sub))
        }
        if (onCards != null) HoneBox(onClick = onCards) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.acc_bird_cards), fontWeight = FontWeight.Bold, color = HoneText, modifier = Modifier.weight(1f))
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = HoneTextDim)
            }
            Dim(stringResource(R.string.acc_bird_cards_sub))
        }

        Text(stringResource(R.string.acc_recent), fontWeight = FontWeight.Bold, fontSize = 14.sp, color = HoneText)
        if (history.isEmpty()) Dim(stringResource(if (identity.balanceKnown) R.string.acc_nothing_yet else R.string.acc_asking_network))
        if (history.isNotEmpty()) HoneBox { groupTx(history).take(20).forEach { (tx, n, sum) -> TxRow(tx, n, sum) } }
        if (onKeys != null) TextButton(onKeys) { Text(stringResource(R.string.acc_keys_experts), color = HoneOrange, fontWeight = FontWeight.Bold) }
    }

    if (showReceive) ReceiveSheet(identity.name, identity.address) { showReceive = false }
    if (showKey) ActionSheet({ showKey = false }) { Column(Modifier.padding(24.dp)) { ActiveKeyCard(identity.address) } }
}

/** "You have": everything, split into free to use, set aside for own roles, and backing others. */
@Composable
private fun YouHave(free: Long?, positions: List<network.hone.app.data.HoneChain.Position>?, acct: String, onEarnings: () -> Unit) {
    val own = positions?.filter { network.hone.app.data.HoneChain.isMine(acct, it.node) }?.sumOf { it.amount }
    val others = positions?.filterNot { network.hone.app.data.HoneChain.isMine(acct, it.node) }?.sumOf { it.amount }
    fun f(h: Long?) = h?.let { network.hone.app.data.Plain.hone(it) } ?: "—"
    HoneBox {
        Dim(stringResource(R.string.acc_you_have))
        Row(verticalAlignment = Alignment.Bottom) {
            Text(f(if (free == null || own == null || others == null) null else free + own + others),
                fontFamily = HoneMono, fontWeight = FontWeight.Bold, fontSize = 34.sp, color = HoneText)
            Spacer(Modifier.width(6.dp))
            Text("HONE", fontSize = 16.sp, color = HoneOrange, fontFamily = HoneMono, modifier = Modifier.padding(bottom = 6.dp))
        }
        Row(Modifier.fillMaxWidth()) {
            listOf(stringResource(R.string.acc_free) to free, stringResource(R.string.acc_set_aside) to own, stringResource(R.string.acc_backing_others) to others).forEach { (k, v) ->
                Column(Modifier.weight(1f)) { Dim(k); Mono(f(v)) }
            }
        }
        TextButton(onEarnings, contentPadding = PaddingValues(0.dp)) {
            Text(stringResource(R.string.acc_earnings_link), color = HoneOrange, fontWeight = FontWeight.Bold)
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = HoneOrange)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ActionSheet(onDismiss: () -> Unit, content: @Composable () -> Unit) {
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surface) { content() }
}

/** The same kind of reward collapses into one row ("Paid for keeping time ×12"). Transfers stay single. */
private fun groupTx(h: List<Tx>): List<Triple<Tx, Int, Long>> {
    val out = mutableListOf<Triple<Tx, Int, Long>>()
    val at = HashMap<String, Int>()
    h.forEach { t ->
        val k = t.counterparty + t.direction
        val i = if (t.counterparty.startsWith("@")) null else at[k]
        if (i != null) out[i] = Triple(out[i].first, out[i].second + 1, out[i].third + t.amountHunits.toLong())
        else { if (!t.counterparty.startsWith("@")) at[k] = out.size; out += Triple(t, 1, t.amountHunits.toLong()) }
    }
    return out
}

@Composable
private fun TxRow(tx: Tx, count: Int = 1, sum: Long = tx.amountHunits.toLong()) {
    val inbound = tx.direction == TxDirection.IN
    val sign = if (inbound) "+" else "−"
    val isTransfer = tx.counterparty.startsWith("@")
    val ctx = LocalContext.current
    Row(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(network.hone.app.data.Plain.entry(ctx, if (isTransfer) "transfer" else tx.counterparty, !inbound, tx.counterparty) + if (count > 1) " ×$count" else "",
                fontSize = 14.sp, color = HoneText)
            tx.memo?.let { Text(it, fontSize = 12.sp, color = HoneTextFaint) }
        }
        Column(horizontalAlignment = Alignment.End) {
            Text("$sign${network.hone.app.data.Plain.hone(sum)}", fontFamily = HoneMono, fontSize = 14.sp, color = if (inbound) HoneGreen else HoneText)
            if (tx.status != TxStatus.CONFIRMED) StatusChip(tx.status)
        }
    }
}

@Composable
private fun StatusChip(status: TxStatus) {
    val (text, color) = when (status) {
        TxStatus.CONFIRMED -> stringResource(R.string.acc_tx_confirmed) to HoneGreen
        TxStatus.PENDING -> stringResource(R.string.acc_tx_pending) to HoneAmber
        TxStatus.FAILED -> stringResource(R.string.acc_tx_failed) to HoneRed
    }
    Text(text, style = MaterialTheme.typography.labelSmall, color = color)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ReceiveSheet(name: String, address: String, onDismiss: () -> Unit) {
    val ctx = LocalContext.current
    val haptics = LocalHapticFeedback.current
    var copied by remember { mutableStateOf(false) }
    ModalBottomSheet(onDismissRequest = onDismiss,
        containerColor = MaterialTheme.colorScheme.surface) {
        Column(Modifier.fillMaxWidth().padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally) {
            Text(stringResource(R.string.acc_receive_title), style = MaterialTheme.typography.titleLarge)
            Spacer(Modifier.height(4.dp))
            Text(name, style = MaterialTheme.typography.bodyMedium, color = HoneTextDim)
            Spacer(Modifier.height(20.dp))
            QrCode(content = address)
            Spacer(Modifier.height(20.dp))
            // Tap-to-copy: no manual selection/copy — one button, haptic confirm.
            Button(onClick = {
                copyToClipboard(ctx, address)
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                copied = true
            }, shape = RoundedCornerShape(14.dp)) {
                Icon(if (copied) Icons.Filled.Check else Icons.Filled.ContentCopy,
                    contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Text(stringResource(if (copied) R.string.acc_copied else R.string.acc_copy_address))
            }
            Spacer(Modifier.height(24.dp))
        }
    }
}

private fun copyToClipboard(ctx: Context, text: String) {
    val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText("HONE address", text))
}
