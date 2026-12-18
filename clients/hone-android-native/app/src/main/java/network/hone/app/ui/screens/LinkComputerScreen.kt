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
    var takeBack by remember { mutableStateOf<Pair<String, String>?>(null) }
    // Found, waiting for the owner to pick a job (only when the chain allows more than clock work).
    var picking by remember { mutableStateOf<Triple<DeviceLink.Ask, Long, Long>?>(null) }
    LaunchedEffect(acct, step, takeBack) {
        if (acct.isNotEmpty()) linked = withContext(Dispatchers.IO) { HoneChain.positions(acct) }
            ?.filter { it.role in DeviceLink.JOBS.map { j -> j.first } && it.node.startsWith("$acct@") } ?: linked
    }

    /** The owner's signed stake on the seat for `role`: the approval for that job. */
    fun review(ask: DeviceLink.Ask, bal: Long, fee: Long, role: String) {
        val amount = if (role == "clock") ask.stake else ask.roleStake
        val job = DeviceLink.JOBS.first { it.first == role }.second
        val after = bal - amount - fee
        picking = null
        step = Step.Review(Plan("Approve this computer",
            listOf("Computer" to DeviceLink.check(ask.seat), "Earns for" to "@$acct", "Job" to job,
                "Set aside" to WalletChain.fmt(amount), "Fee" to WalletChain.fmt(fee),
                "Balance after" to (if (after >= 0) WalletChain.fmt(after) else "-")),
            if (after < 0) "Not enough balance (${WalletChain.fmt(bal)})" else null,
            sign = { n, chain -> CanonicalMessage.nodeRoleStake(chain, false, ask.seat, role, acct, amount, n) },
            submit = { n, epoch, sig -> WalletChain.submitRoleStake(false, ask.seat, role, acct, amount, epoch, n, sig) },
            confirm = VaultPrompt.Confirm("Approve this computer: $job", amount, "Computer ${DeviceLink.check(ask.seat)}",
                listOf("Fee" to WalletChain.fmt(fee)))))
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
                when {
                    ask.rolesOpen -> picking = Triple(ask, bal, fee)
                    ask.approved -> err = "This computer is already approved. It starts by itself."
                    else -> review(ask, bal, fee, "clock")
                }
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
            Flow(acct, "", step, { step = it; if (it == Step.Form) { code = ""; picking = null } }, inline = true) {
                if (!hasKey) { ActiveKeyCard(acct) { keyTick++ }; return@Flow }
                Dim("Open the hone app on your computer, go to \"this computer\" and type the code it shows. Only approve a computer that is yours.")
                OutlinedTextField(code, { code = it.uppercase().take(9); err = null; picking = null }, label = { Text("Code") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Characters, autoCorrectEnabled = false),
                    modifier = Modifier.fillMaxWidth())
                err?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                picking?.let { (ask, bal, fee) ->
                    Text("Which job should it do?", fontWeight = FontWeight.Bold, color = HoneText)
                    DeviceLink.JOBS.filter { !(ask.approved && it.first == "clock") }
                        .forEach { (role, words) -> LineButton(words) { review(ask, bal, fee, role) } }
                    return@Flow
                }
                InkButton(if (busy) "Looking…" else "Find the computer", enabled = !busy && DeviceLink.clean(code).length == DeviceLink.CODE_LEN) { find() }
            }
            if (step is Step.Review) Dim("The computer shows the same 16 letters and numbers next to its code. If they differ, go back: it is another computer.")
            if ((step as? Step.Status)?.status == "committed") Dim("Approved. The computer starts by itself in a minute or two, and its pay comes to @$acct.")
        }
        Dim("The HONE you set aside stays yours. Your keys stay on this phone; the computer never gets them.")
        if (linked.isNotEmpty()) {
            Text("Devices that work for you", fontWeight = FontWeight.Bold, fontSize = 15.sp, color = HoneText)
            linked.forEach { p ->
                HoneBox {
                    Mono(DeviceLink.check(p.node))
                    Dim("${DeviceLink.JOBS.first { it.first == p.role }.second}: ${WalletChain.fmt(p.amount)} set aside. This can be a phone or a computer.")
                    LineButton("Take back") { takeBack = p.node to p.role }
                }
            }
        }
    }
    takeBack?.let { (node, role) ->
        ModalBottomSheet({ takeBack = null }, containerColor = HoneSurface) {
            DelegateFlow(acct, initialNode = node, initialRole = role, initialUnstake = true)
        }
    }
}
