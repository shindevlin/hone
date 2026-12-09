package network.hone.app.ui.screens

import android.content.Context
import android.content.ContextWrapper
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.ActiveKeyVault
import network.hone.app.data.CanonicalMessage
import network.hone.app.data.ChainHttp
import network.hone.app.data.WalletChain
import network.hone.app.data.VaultPrompt
import network.hone.app.data.shown
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint

private fun Context.activity(): FragmentActivity? {
    var c: Context? = this
    while (c is ContextWrapper) { if (c is FragmentActivity) return c; c = c.baseContext }
    return null
}

/** A reviewed action: rows to show, the message to sign (nonce fetched at confirm time), and the submit call. */
internal class Plan(
    val title: String,
    val rows: List<Pair<String, String>>,
    val warning: String?,
    val sign: (nonce: Long, chainId: String) -> String = { _, _ -> error("no message") },
    val submit: (nonce: Long, epoch: Long, sig: String) -> WalletChain.Submit,
    /** For entries whose signed bytes include the epoch: sign and submit with the same epoch. */
    val signAt: ((nonce: Long, chainId: String, epoch: Long) -> String)? = null,
    /** What the password screen shows. Defaults to the title, the "Amount" row and the "To"/"Who" row. */
    confirm: VaultPrompt.Confirm? = null,
) {
    val confirm: VaultPrompt.Confirm = confirm ?: VaultPrompt.Confirm(title, null,
        rows.firstOrNull { it.first == "To" || it.first == "Who" }?.second ?: "-",
        amountLabel = rows.firstOrNull { it.first == "Amount" }?.second)
}

internal sealed class Step {
    data object Form : Step()
    data class Review(val plan: Plan) : Step()
    data class Working(val text: String) : Step()
    data class Status(val hash: String, val status: String, val reason: String?) : Step()
    data class Failed(val reason: String) : Step()
}
@Composable
internal fun Flow(account: String, title: String, step: Step, setStep: (Step) -> Unit, inline: Boolean = false, form: @Composable () -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    Column(if (inline) Modifier.fillMaxWidth() else Modifier.fillMaxWidth().imePadding().verticalScroll(rememberScrollState()).padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (!inline) Text(title, style = MaterialTheme.typography.titleLarge)
        when (step) {
            Step.Form -> form()
            is Step.Review -> {
                val p = step.plan
                val noActivity = stringResource(R.string.acc_err_no_activity)
                Text(stringResource(R.string.acc_check_before_signing), style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                p.rows.forEach { (k, v) ->
                    Row { Text(k, color = HoneTextDim, modifier = Modifier.width(120.dp)); Text(v, fontWeight = FontWeight.Medium) }
                }
                p.warning?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
                Button(enabled = p.warning == null, modifier = Modifier.fillMaxWidth().height(52.dp), shape = RoundedCornerShape(14.dp), onClick = {
                    val act = ctx.activity() ?: run { setStep(Step.Failed(noActivity)); return@Button }
                    scope.launch { runPlan(act, account, p, setStep) }
                }) { Text(stringResource(R.string.acc_continue_to_password), fontWeight = FontWeight.SemiBold) }
                OutlinedButton(onClick = { setStep(Step.Form) }, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.fw_back)) }
            }
            is Step.Working -> Row { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp); Spacer(Modifier.width(12.dp)); Text(step.text) }
            is Step.Status -> {
                val color = when (step.status) { "committed" -> MaterialTheme.colorScheme.primary; "rejected" -> MaterialTheme.colorScheme.error; else -> HoneTextDim }
                Text(when (step.status) { "committed" -> stringResource(R.string.fr_done); "rejected" -> stringResource(R.string.acc_status_rejected)
                    "pending" -> stringResource(R.string.acc_status_pending); else -> step.status },
                    color = color, fontWeight = FontWeight.SemiBold)
                step.reason?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
                Text(stringResource(R.string.acc_entry_status, step.hash.take(16), step.status), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                if (step.status == "pending") Text(stringResource(R.string.acc_usually_minute), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                if (step.status == "committed" || step.status == "rejected") OutlinedButton(onClick = { setStep(Step.Form) }, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.fr_done)) }
            }
            is Step.Failed -> {
                Text(step.reason, color = MaterialTheme.colorScheme.error)
                OutlinedButton(onClick = { setStep(Step.Form) }, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.fw_back)) }
            }
        }
        Spacer(Modifier.height(12.dp))
    }
}

/** Fetch nonce + chain id, prompt, sign, submit with the current epoch, then poll status. */
private suspend fun runPlan(act: FragmentActivity, account: String, p: Plan, setStep: (Step) -> Unit) {
    setStep(Step.Working(act.getString(R.string.acc_preparing)))
    val pre = withContext(Dispatchers.IO) { runCatching { WalletChain.account(account) to WalletChain.nodeInfo() } }
    val (acct, info) = pre.getOrElse { setStep(Step.Failed(it.shown(act) ?: act.getString(R.string.acc_err_no_node))); return }
    if (acct == null) { setStep(Step.Failed(act.getString(R.string.acc_err_not_on_chain, account))); return }
    if (acct.activePub != ActiveKeyVault.pub(act)) {
        setStep(Step.Failed(act.getString(R.string.acc_err_key_mismatch, account))); return
    }
    val nonce = acct.nonce + 1
    val msg = p.signAt?.invoke(nonce, info.chainId, info.epoch) ?: p.sign(nonce, info.chainId)
    when (val s = ActiveKeyVault.sign(act, msg, p.confirm)) {
        is ActiveKeyVault.Signed.Failed -> setStep(Step.Failed(s.reason))
        is ActiveKeyVault.Signed.Ok -> {
            setStep(Step.Working(act.getString(R.string.acc_submitting)))
            val r = withContext(Dispatchers.IO) {
                runCatching { p.submit(nonce, if (p.signAt != null) info.epoch else WalletChain.nodeInfo().epoch, s.signatureHex) }
                    .getOrElse { WalletChain.Submit(false, null, it.message) }
            }
            val hash = r.hash
            if (!r.accepted || hash == null) { setStep(Step.Failed(act.getString(R.string.acc_rejected_reason, r.error ?: act.getString(R.string.acc_unknown_error)))); return }
            setStep(Step.Status(hash, "pending", null))
            repeat(60) {
                delay(3_000)
                val (st, why) = withContext(Dispatchers.IO) { runCatching { WalletChain.status(hash) }.getOrDefault("unreachable" to null) }
                setStep(Step.Status(hash, st, why))
                if (st == "committed" || st == "rejected") return
            }
        }
    }
}

@Composable
fun SendFlow(account: String, inline: Boolean = false) {
    val scope = rememberCoroutineScope()
    val ctx = LocalContext.current
    var step by remember { mutableStateOf<Step>(Step.Form) }
    var to by remember { mutableStateOf("") }
    var amount by remember { mutableStateOf("") }
    var memo by remember { mutableStateOf("") }
    var err by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var keyTick by remember { mutableIntStateOf(0) }
    val hasKey = remember(keyTick) { ActiveKeyVault.has(ctx) }
    Flow(account, stringResource(R.string.acc_send_title), step, { step = it }, inline) {
        if (!hasKey) { ActiveKeyCard(account) { keyTick++ }; return@Flow }
        OutlinedTextField(to, { to = it.trim(); err = null }, label = { Text(stringResource(R.string.acc_to_label)) }, singleLine = true, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(amount, { amount = it.trim(); err = null }, label = { Text(stringResource(R.string.acc_amount_label)) }, singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal), modifier = Modifier.fillMaxWidth())
        OutlinedTextField(memo, { memo = it }, label = { Text(stringResource(R.string.acc_note_label)) }, singleLine = true, modifier = Modifier.fillMaxWidth())
        err?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Button(enabled = to.isNotEmpty() && amount.isNotEmpty() && !busy, modifier = Modifier.fillMaxWidth().height(52.dp), onClick = {
            val amt = WalletChain.parseHone(amount) ?: run { err = ctx.getString(R.string.acc_err_amount); return@Button }
            busy = true
            scope.launch {
                val r = withContext(Dispatchers.IO) { runCatching {
                    val dest = WalletChain.resolveRecipient(to).getOrThrow()
                    val bal = ChainHttp.balanceHunits(account)?.toLong() ?: error(ctx.getString(R.string.acc_err_balance))
                    Triple(dest, bal, WalletChain.baseFee() * WalletChain.WEIGHT_TRANSFER)
                } }
                busy = false
                r.onFailure { err = it.shown(ctx) }.onSuccess { (dest, bal, fee) ->
                    val after = bal - amt - fee
                    val typed = to.removePrefix("@").lowercase()
                    fun t(id: Int, vararg a: Any) = ctx.getString(id, *a)
                    step = Step.Review(Plan(t(R.string.acc_send_amount, WalletChain.fmt(amt)),
                        listOfNotNull(t(R.string.acc_row_to) to (if (dest != typed) t(R.string.acc_to_named, dest, typed) else "@$dest"),
                            t(R.string.acc_row_amount) to WalletChain.fmt(amt), t(R.string.acc_row_fee) to WalletChain.fmt(fee),
                            t(R.string.acc_row_balance_after) to (if (after >= 0) WalletChain.fmt(after) else "-"),
                            memo.takeIf { it.isNotBlank() }?.let { t(R.string.acc_row_note) to it }),
                        if (dest == account) t(R.string.acc_warn_self) else if (after < 0) t(R.string.acc_warn_balance, WalletChain.fmt(bal)) else null,
                        sign = { n, chain -> CanonicalMessage.transfer(chain, account, dest, amt, WalletChain.TOKEN, n) },
                        submit = { n, _, sig -> WalletChain.submitTransfer(account, dest, amt, memo.ifBlank { null }, n, sig) },
                        confirm = VaultPrompt.Confirm(t(R.string.acc_send_title), amt, "@$dest", listOf(t(R.string.acc_row_fee) to WalletChain.fmt(fee)))))
                }
            }
        }) { Text(stringResource(if (busy) R.string.acc_checking else R.string.acc_review)) }
        Text(stringResource(R.string.acc_send_note), style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
    }
}
@Composable
fun DelegateFlow(account: String, inline: Boolean = false, initialNode: String? = null, initialRole: String = "clock", initialUnstake: Boolean = false) {
    val scope = rememberCoroutineScope()
    val ctx = LocalContext.current
    var step by remember { mutableStateOf<Step>(Step.Form) }
    var node by remember { mutableStateOf(initialNode ?: account) }
    var role by remember { mutableStateOf(initialRole) }
    var amount by remember { mutableStateOf("") }
    var unstake by remember { mutableStateOf(initialUnstake) }
    var err by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var stakes by remember { mutableStateOf<List<WalletChain.Stake>?>(null) }
    var keyTick by remember { mutableIntStateOf(0) }
    val hasKey = remember(keyTick) { ActiveKeyVault.has(ctx) }
    LaunchedEffect(node, role, step) {
        stakes = null
        if (WalletChain.validName(node)) stakes = withContext(Dispatchers.IO) { runCatching { WalletChain.stakes(node, role) }.getOrNull() }
    }
    Flow(account, stringResource(R.string.acc_back_title), step, { step = it }, inline) {
        if (!hasKey) ActiveKeyCard(account) { keyTick++ } else {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilterChip(!unstake, { unstake = false }, label = { Text(stringResource(R.string.acc_chip_back)) })
                FilterChip(unstake, { unstake = true }, label = { Text(stringResource(R.string.acc_chip_take_back)) })
            }
            OutlinedTextField(node, { node = it.trim().lowercase(); err = null }, label = { Text(stringResource(R.string.acc_who_label)) },
                singleLine = true, modifier = Modifier.fillMaxWidth())
            Text(stringResource(R.string.acc_for_which_job), style = MaterialTheme.typography.labelMedium, color = HoneTextDim)
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                WalletChain.ROLES.forEach { r -> FilterChip(role == r, { role = r }, label = { Text(network.hone.app.data.Plain.role(ctx, r)) }) }
            }
            Text(stringResource(R.string.acc_role_tech, role), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint, fontFamily = network.hone.app.ui.theme.HoneMono)
            OutlinedTextField(amount, { amount = it.trim(); err = null }, label = { Text(stringResource(R.string.acc_amount_label)) }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal), modifier = Modifier.fillMaxWidth())
            val s = stakes
            val mine = s?.filter { it.staker == account }?.sumOf { it.amount } ?: 0L
            Text(if (s == null) stringResource(R.string.acc_asking_network)
                else pluralStringResource(R.plurals.acc_stakes_summary, s.size, network.hone.app.data.Plain.role(ctx, role), node,
                    WalletChain.fmt(s.sumOf { it.amount }), s.size, WalletChain.fmt(mine)),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            s?.take(8)?.forEach { Text("  @${it.staker} · ${WalletChain.fmt(it.amount)}", style = MaterialTheme.typography.labelSmall, color = HoneTextFaint) }
            err?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Button(enabled = amount.isNotEmpty() && node.isNotEmpty() && !busy, modifier = Modifier.fillMaxWidth().height(52.dp), onClick = {
                val amt = WalletChain.parseHone(amount) ?: run { err = ctx.getString(R.string.acc_err_amount); return@Button }
                if (!WalletChain.validName(node)) { err = ctx.getString(R.string.acc_err_node); return@Button }
                busy = true
                scope.launch {
                    val r = withContext(Dispatchers.IO) { runCatching {
                        val bal = ChainHttp.balanceHunits(account)?.toLong() ?: error(ctx.getString(R.string.acc_err_balance))
                        Triple(bal, WalletChain.baseFee() * WalletChain.WEIGHT_ROLE_STAKE,
                            WalletChain.stakes(node, role).filter { it.staker == account }.sumOf { it.amount })
                    } }
                    busy = false
                    r.onFailure { err = it.shown(ctx) }.onSuccess { (bal, fee, myStake) ->
                        fun t(id: Int, vararg a: Any) = ctx.getString(id, *a)
                        val after = if (unstake) bal + amt - fee else bal - amt - fee
                        val warn = when {
                            unstake && amt > myStake -> t(R.string.acc_warn_back_more, network.hone.app.data.Plain.role(ctx, role).lowercase(), node, WalletChain.fmt(myStake))
                            !unstake && after < 0 -> t(R.string.acc_warn_balance, WalletChain.fmt(bal))
                            else -> null
                        }
                        val verb = t(if (unstake) R.string.acc_chip_take_back else R.string.acc_chip_back)
                        val n0 = node; val r0 = role; val u0 = unstake
                        step = Step.Review(Plan(t(R.string.acc_plan_verb_amount, verb, WalletChain.fmt(amt)),
                            listOf(t(R.string.acc_row_action) to verb, t(R.string.acc_row_who) to "@$n0",
                                t(R.string.acc_row_job) to t(R.string.acc_job_value, network.hone.app.data.Plain.role(ctx, r0), r0), t(R.string.acc_row_amount) to WalletChain.fmt(amt),
                                t(R.string.acc_row_fee) to WalletChain.fmt(fee), t(R.string.acc_row_balance_after) to (if (after >= 0) WalletChain.fmt(after) else "-")),
                            warn,
                            sign = { n, chain -> CanonicalMessage.nodeRoleStake(chain, u0, n0, r0, account, amt, n) },
                            submit = { n, epoch, sig -> WalletChain.submitRoleStake(u0, n0, r0, account, amt, epoch, n, sig) },
                            confirm = VaultPrompt.Confirm(t(if (u0) R.string.acc_confirm_unstake else R.string.acc_confirm_stake, r0), amt,
                                if (u0) t(R.string.acc_from_node, account, n0) else "@$n0", listOf(t(R.string.acc_row_fee) to WalletChain.fmt(fee)))))
                    }
                }
            }) { Text(stringResource(if (busy) R.string.acc_checking else R.string.acc_review)) }
            Text(stringResource(R.string.acc_backing_note),
                style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }
    }
}