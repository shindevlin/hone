package network.hone.app.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import android.content.Context
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.ActiveKeyVault
import network.hone.app.data.AgentKey
import network.hone.app.data.AgentKeyMessage
import network.hone.app.data.VaultPrompt
import network.hone.app.data.WalletChain
import network.hone.app.ui.theme.HoneMono
import network.hone.app.ui.theme.HoneOrange
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint

@Composable
private fun rememberAgentStatus(acct: String, tick: Int): AgentKey.Status? {
    var st by remember { mutableStateOf<AgentKey.Status?>(null) }
    LaunchedEffect(acct, tick) {
        st = withContext(Dispatchers.IO) { runCatching { AgentKey.status(acct) }.getOrDefault(AgentKey.Status(false, null, null, null, null, null, null)) }
    }
    return st
}

private fun revokePlan(ctx: Context, acct: String, current: String?) = Plan(
    ctx.getString(R.string.acc_revoke_agent_key), listOf(ctx.getString(R.string.acc_row_action) to ctx.getString(R.string.acc_revoke_action),
        ctx.getString(R.string.acc_row_account) to "@$acct", ctx.getString(R.string.acc_agent_key) to (current?.take(16)?.plus("…") ?: "-")),
    null,
    signAt = { n, chain, ep -> AgentKeyMessage.revoke(chain, acct, n, ep) },
    submit = { n, ep, sig -> AgentKey.submitRevoke(acct, n, ep, sig) },
    confirm = VaultPrompt.Confirm(ctx.getString(R.string.acc_revoke_action), null, ctx.getString(R.string.acc_agent_key_dest, acct, current?.take(12) ?: "").trim()))

@Composable
private fun Header(title: String, onBack: () -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(title, style = MaterialTheme.typography.headlineSmall, modifier = Modifier.weight(1f))
        TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
    }
}

@Composable
private fun GateNote(st: AgentKey.Status?) {
    val text = when {
        st == null -> stringResource(R.string.acc_asking_network)
        st.gateActive -> null
        else -> stringResource(R.string.acc_gate_off)
    }
    text?.let { Text(it, color = if (st == null) HoneTextDim else MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
}

/** Settings > Account keys > Add agent key. */
@Composable
fun AgentKeyScreen(onBack: () -> Unit) {
    val ctx = LocalContext.current
    val acct = remember { witnessAccount(ctx) }
    var tick by remember { mutableIntStateOf(0) }
    val st = rememberAgentStatus(acct, tick)
    var keyTick by remember { mutableIntStateOf(0) }
    val hasActive = remember(keyTick) { ActiveKeyVault.has(ctx) }
    var fromPhone by remember { mutableStateOf(true) }
    var phonePub by remember { mutableStateOf(AgentKey.phonePub(ctx)) }
    var pasted by remember { mutableStateOf("") }
    var step by remember { mutableStateOf<Step>(Step.Form) }
    val gate = st?.gateActive == true
    val line = MaterialTheme.typography.labelSmall
    val upgrade = stringResource(R.string.acc_upgrade)

    Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(top = 20.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Header(stringResource(R.string.acc_add_agent_key), onBack)
        Text(AgentKeyText.scope(acct), fontWeight = FontWeight.Medium)
        Text(stringResource(R.string.acc_stake_cap_note, WalletChain.fmt(AgentKey.CAP_HUNITS), "%,d".format(AgentKey.CAP_HUNITS), acct), style = line, color = HoneTextDim)
        GateNote(st)
        st?.pubkey?.let { Text(stringResource(R.string.acc_current_agent_key, it.take(16)), style = line, color = HoneTextDim, fontFamily = HoneMono) }
        if (!hasActive) { Text(stringResource(R.string.acc_needs_sending_key), color = HoneTextDim); ActiveKeyCard(acct) { keyTick++ }; return@Column }

        Flow(acct, stringResource(R.string.acc_set_agent_key), step, { step = it; if (it is Step.Status && it.status == "committed") tick++ }, inline = true) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilterChip(fromPhone, { fromPhone = true }, label = { Text(stringResource(R.string.acc_make_on_phone)) })
                FilterChip(!fromPhone, { fromPhone = false }, label = { Text(stringResource(R.string.acc_from_my_agents)) })
            }
            if (fromPhone) {
                val p = phonePub
                if (p == null) OutlinedButton({ phonePub = AgentKey.generateOnPhone(ctx) }) { Text(stringResource(R.string.acc_generate_agent_key)) }
                else {
                    Text(stringResource(R.string.acc_agent_pub_note), style = line, color = HoneTextDim)
                    Text(p, style = line, fontFamily = HoneMono)
                    TextButton({ AgentKey.removePhoneKey(ctx); phonePub = null }) { Text(stringResource(R.string.acc_discard_make_another)) }
                }
            } else {
                OutlinedTextField(pasted, { pasted = it.trim().lowercase() }, singleLine = true,
                    label = { Text(stringResource(R.string.acc_agent_pub_label)) }, isError = pasted.isNotEmpty() && !AgentKey.validPub(pasted),
                    supportingText = { Text(stringResource(R.string.acc_agent_pub_support, pasted.length)) }, modifier = Modifier.fillMaxWidth())
            }
            val pub = if (fromPhone) phonePub else pasted.takeIf { AgentKey.validPub(it) }
            Button(enabled = gate && pub != null, modifier = Modifier.fillMaxWidth().height(52.dp), onClick = {
                val k = pub!!
                fun t(id: Int, vararg a: Any) = ctx.getString(id, *a)
                step = Step.Review(Plan(t(R.string.acc_set_agent_key),
                    listOf(t(R.string.acc_row_action) to t(R.string.acc_set_action), t(R.string.acc_row_account) to "@$acct", t(R.string.acc_agent_key) to k.take(16) + "…",
                        t(R.string.acc_row_stake_cap) to WalletChain.fmt(AgentKey.CAP_HUNITS), t(R.string.acc_row_moves_hone) to t(R.string.acc_no)),
                    if (st?.pubkey == k) t(R.string.acc_already_agent_key) else null,
                    signAt = { n, chain, ep -> AgentKeyMessage.set(chain, acct, k, AgentKey.CAP_HUNITS, n, ep) },
                    submit = { n, ep, sig -> AgentKey.submitSet(acct, k, AgentKey.CAP_HUNITS, n, ep, sig) },
                    confirm = VaultPrompt.Confirm(t(R.string.acc_set_action), null, t(R.string.acc_agent_key_dest, acct, k.take(12)),
                        listOf(t(R.string.acc_row_stake_cap) to WalletChain.fmt(AgentKey.CAP_HUNITS)))))
            }) { Text(if (gate) stringResource(R.string.acc_review_sign) else upgrade) }
            OutlinedButton(enabled = gate && st?.pubkey != null, modifier = Modifier.fillMaxWidth(), onClick = {
                step = Step.Review(revokePlan(ctx, acct, st?.pubkey))
            }) { Text(if (gate) stringResource(R.string.acc_revoke_agent_key) else stringResource(R.string.acc_revoke_upgrade, upgrade)) }
        }
    }
}

/** What the agent key has staked against its cap, and where. */
@Composable
fun AgentWalletScreen(onBack: () -> Unit, onAddAgent: () -> Unit) {
    val ctx = LocalContext.current
    val acct = remember { witnessAccount(ctx) }
    var tick by remember { mutableIntStateOf(0) }
    val st = rememberAgentStatus(acct, tick)
    var step by remember { mutableStateOf<Step>(Step.Form) }
    val line = MaterialTheme.typography.labelSmall
    val gate = st?.gateActive == true

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(top = 20.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Header(stringResource(R.string.acc_agent_wallet), onBack)
        Text(AgentKeyText.scope(acct), style = line, color = HoneTextDim)
        GateNote(st)
        if (st == null) return@Column
        if (st.pubkey == null) {
            Text(if (gate) stringResource(R.string.acc_no_agent_key_for, acct) else stringResource(R.string.acc_no_agent_key_yet), color = HoneTextDim)
            OutlinedButton(onAddAgent) { Text(stringResource(R.string.acc_add_agent_key)) }
            return@Column
        }
        val cap = st.cap ?: AgentKey.CAP_HUNITS
        val staked = st.staked ?: 0L
        Text(stringResource(if (st.pubkey == AgentKey.phonePub(ctx)) R.string.acc_agent_key_line_phone else R.string.acc_agent_key_line, st.pubkey.take(16)),
            style = line, fontFamily = HoneMono)
        Text(stringResource(R.string.acc_staked_of, WalletChain.fmt(staked), WalletChain.fmt(cap)), fontWeight = FontWeight.SemiBold)
        LinearProgressIndicator(progress = { (staked.toDouble() / cap).toFloat().coerceIn(0f, 1f) }, modifier = Modifier.fillMaxWidth())
        Text(stringResource(R.string.acc_room_left, WalletChain.fmt((cap - staked).coerceAtLeast(0))), style = line, color = HoneTextDim)
        Text(stringResource(R.string.acc_seats), fontWeight = FontWeight.SemiBold)
        val stakes = st.stakes
        when {
            stakes == null -> Text(stringResource(R.string.acc_stakes_unlisted), style = line, color = HoneTextFaint)
            stakes.isEmpty() -> Text(stringResource(R.string.acc_nothing_staked), style = line, color = HoneTextFaint)
            else -> stakes.forEach { s ->
                Row { Text("@${s.node}", Modifier.weight(1f), fontFamily = HoneMono, style = line)
                    Text("${network.hone.app.data.Plain.role(ctx, s.role)} · ${WalletChain.fmt(s.amount)}", style = line) }
            }
        }
        HorizontalDivider()
        if (!ActiveKeyVault.has(ctx)) Text(stringResource(R.string.acc_revoke_needs_key), style = line, color = HoneTextDim)
        else Flow(acct, stringResource(R.string.acc_revoke_agent_key), step, { step = it; if (it is Step.Status && it.status == "committed") tick++ }, inline = true) {
            OutlinedButton(enabled = gate, modifier = Modifier.fillMaxWidth(), onClick = { step = Step.Review(revokePlan(ctx, acct, st.pubkey)) }) {
                Text(if (gate) stringResource(R.string.acc_revoke_agent_key) else stringResource(R.string.acc_revoke_upgrade, stringResource(R.string.acc_upgrade)))
            }
            Text(stringResource(R.string.acc_revoke_note), style = line, color = HoneTextFaint)
        }
    }
}
