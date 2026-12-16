package network.hone.app.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.data.*
import network.hone.app.ui.theme.*

/**
 * Approve a computer with the one-time code the hone desktop app shows. The code only looks up which device is
 * asking; the approval is the owner's signed clock stake on `account@device key`. The stake stays the owner's,
 * the device's pay goes to the owner, and taking the stake back ends it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LinkComputerScreen(onBack: () -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val acct = remember { runCatching { java.io.File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("") }
    var step by remember { mutableStateOf<Step>(Step.Form) }
    var code by remember { mutableStateOf("") }
    var err by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var keyTick by remember { mutableIntStateOf(0) }
    val hasKey = remember(keyTick) { ActiveKeyVault.has(ctx) }
    var linked by remember { mutableStateOf<List<HoneChain.Position>>(emptyList()) }
    var takeBack by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(acct, step, takeBack) {
        if (acct.isNotEmpty()) linked = withContext(Dispatchers.IO) { HoneChain.positions(acct) }
            ?.filter { it.role == "clock" && it.node.startsWith("$acct@") } ?: linked
    }

    fun find() {
        busy = true; err = null
        scope.launch {
            val r = withContext(Dispatchers.IO) { runCatching {
                val ask = DeviceLink.find(acct, code)
                val bal = ChainHttp.balanceHunits(acct)?.toLong() ?: error("Could not read your balance")
                Triple(ask, bal, WalletChain.baseFee() * WalletChain.WEIGHT_ROLE_STAKE)
            } }
            busy = false
            r.onFailure { err = it.message }.onSuccess { (ask, bal, fee) ->
                if (ask.approved) { err = "This computer is already approved. It starts by itself."; return@onSuccess }
                val after = bal - ask.stake - fee
                step = Step.Review(Plan("Approve this computer",
                    listOf("Computer" to DeviceLink.check(ask.seat), "Earns for" to "@$acct", "Job" to "Timekeeper (clock)",
                        "Set aside" to WalletChain.fmt(ask.stake), "Fee" to WalletChain.fmt(fee),
                        "Balance after" to (if (after >= 0) WalletChain.fmt(after) else "-")),
                    if (after < 0) "Not enough balance (${WalletChain.fmt(bal)})" else null,
                    sign = { n, chain -> CanonicalMessage.nodeRoleStake(chain, false, ask.seat, "clock", acct, ask.stake, n) },
                    submit = { n, epoch, sig -> WalletChain.submitRoleStake(false, ask.seat, "clock", acct, ask.stake, epoch, n, sig) },
                    confirm = VaultPrompt.Confirm("Approve this computer", ask.stake, "Computer ${DeviceLink.check(ask.seat)}",
                        listOf("Fee" to WalletChain.fmt(fee)))))
            }
        }
    }

    Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(top = 20.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HoneTitle("Link a computer", Modifier.weight(1f))
            TextButton(onBack) { Text("Back", color = HoneOrange) }
        }
        if (acct.isEmpty()) { Dim("This phone has no HONE account yet. Set one up first, then link a computer to it."); return@Column }
        HoneBox {
            Flow(acct, "", step, { step = it; if (it == Step.Form) code = "" }, inline = true) {
                if (!hasKey) { ActiveKeyCard(acct) { keyTick++ }; return@Flow }
                Dim("Open the hone app on your computer, go to \"this computer\" and type the code it shows. Only approve a computer that is yours.")
                OutlinedTextField(code, { code = it.uppercase().take(9); err = null }, label = { Text("Code") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Characters, autoCorrectEnabled = false),
                    modifier = Modifier.fillMaxWidth())
                err?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                InkButton(if (busy) "Looking…" else "Find the computer", enabled = !busy && DeviceLink.clean(code).length == DeviceLink.CODE_LEN) { find() }
            }
            if (step is Step.Review) Dim("The computer shows the same 16 letters and numbers next to its code. If they differ, go back: it is another computer.")
            if ((step as? Step.Status)?.status == "committed") Dim("Approved. The computer starts by itself in a minute or two, and its pay comes to @$acct.")
        }
        Dim("The HONE you set aside stays yours. Your keys stay on this phone; the computer never gets them.")
        if (linked.isNotEmpty()) {
            Text("Devices that keep time for you", fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText)
            linked.forEach { p ->
                HoneBox {
                    Mono(DeviceLink.check(p.node))
                    Dim("${WalletChain.fmt(p.amount)} set aside. This can be a phone or a computer.")
                    LineButton("Take back") { takeBack = p.node }
                }
            }
        }
    }
    takeBack?.let { node ->
        ModalBottomSheet({ takeBack = null }, containerColor = HoneSurface) {
            DelegateFlow(acct, initialNode = node, initialRole = "clock", initialUnstake = true)
        }
    }
}
