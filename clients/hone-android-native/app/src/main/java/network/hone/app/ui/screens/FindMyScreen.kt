package network.hone.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.ChainHttp
import network.hone.app.sightings.DeviceSighting
import network.hone.app.sightings.FindMy
import network.hone.app.sightings.LocalSightingIndex
import network.hone.app.sightings.RoleKeys
import network.hone.app.sightings.SightingStore
import network.hone.app.sightings.SightingsEngine
import network.hone.app.ui.theme.HoneGreen
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val ROLE_HELP = mapOf(
    "memo" to R.string.sig_help_memo,
    "posting" to R.string.sig_help_posting,
)
// The hide key no longer goes on phones (hardware grant below); the active key lives only in the wallet.
private val PHONE_ROLES = listOf("hide", "posting", "memo")

private fun ByteArray.hx() = joinToString("") { "%02x".format(it) }

/** Find my things: own devices (from the hide key), devices shared with me (grants), sharing. */
@Composable
fun FindMyScreen(onBack: () -> Unit) {
    val ctx = LocalContext.current
    val store = remember { SightingsEngine.storeOrNull() ?: SightingStore(ctx.applicationContext) }
    val scope = rememberCoroutineScope()
    var results by remember { mutableStateOf<List<DeviceSighting>?>(null) }
    var owned by remember { mutableStateOf(emptyList<Pair<String, String>>()) }
    var shared by remember { mutableStateOf(emptyList<SightingStore.Shared>()) }
    var status by remember { mutableStateOf("") }
    var refresh by remember { mutableIntStateOf(0) }
    var keyRole by remember { mutableStateOf("hide") }
    var keyHex by remember { mutableStateOf("") }
    var keyErr by remember { mutableStateOf<String?>(null) }
    var label by remember { mutableStateOf("") }
    var pub by remember { mutableStateOf("") }
    var grantee by remember { mutableStateOf("") }
    val thisPhone = stringResource(R.string.orn_this_phone)
    var shareDev by remember { mutableStateOf(thisPhone) }
    val myPub = remember { RoleKeys.devicePub(ctx).hx() }

    LaunchedEffect(refresh) {
        withContext(Dispatchers.IO) {
            owned = store.ownedDevices(); shared = store.sharedDevices()
            results = FindMy.search(ctx, store, listOf(LocalSightingIndex(store, ctx.getString(R.string.sig_src_this_phone))))
        }
    }
    fun devicePubFor(name: String): String? = if (name == thisPhone) myPub else owned.firstOrNull { it.first == name }?.second
    val line = MaterialTheme.typography.labelSmall

    // imePadding: the key field and its Import button stay above the keyboard.
    LazyColumn(Modifier.fillMaxSize().imePadding().padding(horizontal = 20.dp).padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.sig_findmy_title), style = MaterialTheme.typography.headlineMedium,
                    color = MaterialTheme.colorScheme.primary, modifier = Modifier.weight(1f))
                TextButton(onClick = onBack) { Text(stringResource(R.string.fw_back)) }
            }
            Text(stringResource(R.string.sig_findmy_intro, FindMy.account(ctx).ifEmpty { "?" }),
                style = line, color = HoneTextDim)
            if (status.isNotEmpty()) Text(status, style = line, color = HoneGreen)
        }
        // ── keys ──
        item {
            Text(stringResource(R.string.sig_wallet_keys_title), fontWeight = FontWeight.SemiBold)
            Text(PHONE_ROLES.joinToString(" · ") { ctx.getString(if (RoleKeys.has(ctx, it)) R.string.sig_role_has else R.string.sig_role_missing, it) } +
                " · " + stringResource(R.string.sig_active_in_wallet), style = line, color = HoneTextDim)
            Row { PHONE_ROLES.forEach { r -> FilterChip(selected = keyRole == r, onClick = { keyRole = r }, label = { Text(r) }, modifier = Modifier.padding(end = 6.dp)) } }
            Text(ROLE_HELP[keyRole]?.let { stringResource(it) } ?: "", style = line, color = HoneTextDim)
            // The key is never logged and never leaves the phone: RoleKeys wraps it with a
            // non-exportable AndroidKeyStore key. Masked on screen.
            fun submit() {
                val hex = keyHex.trim().lowercase()
                if (!hex.matches(Regex("[0-9a-f]{64}"))) {
                    keyErr = ctx.getString(R.string.sig_key_bad_hex, hex.length); return
                }
                keyErr = null
                val role = keyRole; keyHex = ""
                scope.launch {
                    val chainPub = withContext(Dispatchers.IO) {
                        ChainHttp.get("/api/account/${FindMy.account(ctx)}")?.let { JSONObject(it).optJSONObject("keys")?.optString(role) }
                    }
                    val err = withContext(Dispatchers.IO) { RoleKeys.import(ctx, role, hex, chainPub) }
                    keyErr = err
                    status = if (err != null) "" else ctx.getString(if (chainPub.isNullOrEmpty()) R.string.sig_key_imported_unregistered else R.string.sig_key_imported_matches, role)
                    if (err == null && role == "memo") withContext(Dispatchers.IO) { runCatching { FindMy.refreshShared(ctx, store) } }
                    if (err == null && role == "hide") withContext(Dispatchers.IO) { network.hone.app.sightings.HwKeys.forgetGrant(ctx); SightingsEngine.reloadIdentity() }
                    refresh++
                }
            }
            OutlinedTextField(value = keyHex, onValueChange = { keyHex = it.trim(); keyErr = null }, singleLine = true,
                label = { Text(stringResource(R.string.sig_key_field, keyRole)) }, isError = keyErr != null,
                supportingText = { Text(keyErr ?: "${keyHex.length}/64") },
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done, autoCorrectEnabled = false),
                keyboardActions = KeyboardActions(onDone = { submit() }),
                modifier = Modifier.fillMaxWidth())
            Button(onClick = { submit() }, enabled = keyHex.isNotEmpty(), modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.sig_key_import, keyRole))
            }
        }
        // ── hardware grant ──
        item { HardwareGrantCard(onChanged = { refresh++ }) { status = it } }
        // ── my devices ──
        item {
            Text(stringResource(R.string.sig_my_devices), fontWeight = FontWeight.SemiBold)
            Text("$thisPhone · ${myPub.take(16)}…", style = line, color = HoneTextDim)
        }
        items(owned, key = { "own-" + it.first }) { (l, p) ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("$l · ${p.take(16)}…", style = line, modifier = Modifier.weight(1f))
                TextButton(onClick = { store.removeOwnedDevice(l); refresh++ }) { Text(stringResource(R.string.st_remove)) }
            }
        }
        item {
            OutlinedTextField(value = label, onValueChange = { label = it }, singleLine = true,
                label = { Text(stringResource(R.string.sig_device_name)) }, modifier = Modifier.fillMaxWidth())
            OutlinedTextField(value = pub, onValueChange = { pub = it.trim().lowercase() }, singleLine = true,
                label = { Text(stringResource(R.string.sig_device_pub)) }, modifier = Modifier.fillMaxWidth())
            TextButton(enabled = label.isNotBlank() && pub.matches(Regex("[0-9a-f]{64}")), onClick = {
                store.putOwnedDevice(label.trim(), pub); label = ""; pub = ""; refresh++
            }) { Text(stringResource(R.string.sig_add_device)) }
        }
        // ── sharing ──
        item {
            Text(stringResource(R.string.sig_share_title), fontWeight = FontWeight.SemiBold)
            Row { (listOf(thisPhone) + owned.map { it.first }).forEach { n ->
                FilterChip(selected = shareDev == n, onClick = { shareDev = n }, label = { Text(n) }, modifier = Modifier.padding(end = 6.dp)) } }
            OutlinedTextField(value = grantee, onValueChange = { grantee = it.trim() }, singleLine = true,
                label = { Text(stringResource(R.string.sig_share_with)) }, modifier = Modifier.fillMaxWidth())
            Row {
                TextButton(enabled = grantee.isNotBlank(), onClick = {
                    scope.launch {
                        status = withContext(Dispatchers.IO) {
                            runCatching {
                                val dev = devicePubFor(shareDev) ?: error(ctx.getString(R.string.sig_unknown_device))
                                val (k, v) = FindMy.buildGrant(ctx, grantee, dev.chunked(2).map { it.toInt(16).toByte() }.toByteArray(), shareDev)
                                k to v
                            }
                        }.let { r -> r.fold({ (k, v) -> ctx.getString(R.string.sig_share_status, shareDev, grantee,
                                FindMy.submitMemory(ctx, k, v, signer(ctx, ctx.getString(R.string.sig_sign_share)))) },
                            { it.message ?: ctx.getString(R.string.sig_error) }) }
                    }
                }) { Text(stringResource(R.string.sig_share_btn)) }
                TextButton(enabled = grantee.isNotBlank(), onClick = {
                    scope.launch {
                        status = runCatching {
                            val dev = devicePubFor(shareDev) ?: error(ctx.getString(R.string.sig_unknown_device))
                            ctx.getString(R.string.sig_revoke_status, shareDev, grantee,
                                FindMy.submitMemory(ctx, FindMy.grantKeyName(grantee, dev), null, signer(ctx, ctx.getString(R.string.sig_sign_revoke))))
                        }.getOrElse { it.message ?: ctx.getString(R.string.sig_error) }
                    }
                }) { Text(stringResource(R.string.sig_revoke)) }
            }
            Text(stringResource(R.string.sig_revoke_note),
                style = line, color = HoneTextFaint)
        }
        // ── shared with me ──
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.sig_shared_with_me), fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                TextButton(onClick = { scope.launch {
                    val n = withContext(Dispatchers.IO) { runCatching { FindMy.refreshShared(ctx, store) }.getOrDefault(-1) }
                    status = if (RoleKeys.has(ctx, "memo")) ctx.getString(R.string.sig_shared_with_me_count, n) else ctx.getString(R.string.sig_import_memo_first); refresh++
                } }) { Text(stringResource(R.string.sig_refresh)) }
            }
            Text(stringResource(R.string.sig_shared_from, FindMy.grantors(ctx).joinToString(", ")), style = line, color = HoneTextFaint)
            if (shared.isEmpty()) Text(stringResource(R.string.sig_none), style = line, color = HoneTextFaint)
        }
        items(shared, key = { "sh-" + it.grantor + it.device }) { s ->
            val months = runCatching { JSONObject(s.keysJson).keys().asSequence().toList().sorted() }.getOrDefault(emptyList())
            Text("@${s.grantor} · ${s.label} · ${s.device.take(12)}… · ${stringResource(R.string.sig_months, months.joinToString(","))}", style = line)
        }
        // ── results ──
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.sig_sightings), fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                TextButton(onClick = { refresh++ }) { Text(stringResource(R.string.sig_search_again)) }
            }
            when {
                results == null -> Text(stringResource(R.string.sig_searching), color = HoneTextFaint)
                results!!.isEmpty() -> Text(stringResource(R.string.sig_no_sightings), style = line, color = HoneTextFaint)
            }
        }
        val fmt = SimpleDateFormat("MMM d HH:mm", Locale.US)
        items(results ?: emptyList()) { s ->
            Column(Modifier.fillMaxWidth()
                .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(12.dp)).padding(12.dp)) {
                Text("${s.device} (@${s.owner}) · ${fmt.format(Date(s.ts))}", fontWeight = FontWeight.Medium)
                Text(stringResource(R.string.sig_sighting_line, s.cellf ?: s.cell ?: stringResource(R.string.sig_unlocated),
                    s.accM?.let { stringResource(R.string.sig_accuracy_m, it) } ?: "", s.rssi, s.window, s.source),
                    style = line, color = HoneGreen)
            }
        }
    }
}

/** Signs with the wallet's active key (confirm screen + password per signature). */
private fun signer(ctx: android.content.Context, title: String): suspend (String) -> String? = { msg ->
    var c: android.content.Context? = ctx
    while (c is android.content.ContextWrapper && c !is androidx.fragment.app.FragmentActivity) c = c.baseContext
    val act = c as? androidx.fragment.app.FragmentActivity
    if (act == null || !network.hone.app.data.ActiveKeyVault.has(ctx)) null
    else (network.hone.app.data.ActiveKeyVault.sign(act, msg,
            network.hone.app.data.VaultPrompt.Confirm(title, null, ctx.getString(R.string.sig_sign_what)))
        as? network.hone.app.data.ActiveKeyVault.Signed.Ok)?.signatureHex
}

/** Standing hardware grant: export the attested hardware key, import the wrapped seeds. */
@Composable
private fun HardwareGrantCard(onChanged: () -> Unit, setStatus: (String) -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var tick by remember { mutableIntStateOf(0) }
    val line = MaterialTheme.typography.labelSmall
    val info = remember(tick) { runCatching { network.hone.app.sightings.HwKeys.info() }.getOrNull() }
    val grant = remember(tick) { network.hone.app.sightings.HwKeys.grant(ctx) }
    val devs = remember(tick) { network.hone.app.sightings.HwKeys.granted(ctx) }
    fun run(@androidx.annotation.StringRes failed: Int, f: () -> String) = scope.launch {
        setStatus(withContext(Dispatchers.IO) { runCatching(f).getOrElse { ctx.getString(failed, it.message) } }); tick++; onChanged()
    }
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(stringResource(R.string.sig_hw_title), fontWeight = FontWeight.SemiBold)
        Text(stringResource(R.string.sig_hw_body), style = line, color = HoneTextDim)
        Text(if (info == null) stringResource(R.string.sig_hw_key_none) else stringResource(R.string.sig_hw_key, info.hwKey.take(12), info.securityLevel),
            style = line, color = HoneTextDim)
        Text(if (grant == null) stringResource(R.string.sig_hw_no_grant) else
            pluralStringResource(R.plurals.sig_hw_grant_from, devs.size, grant.optString("owner"), devs.size) +
                if (grant.optBoolean("dry_run")) " · " + stringResource(R.string.sig_hw_test_grant) else "",
            style = line, color = if (grant == null) HoneTextFaint else HoneGreen)
        Row {
            TextButton(onClick = { run(R.string.sig_hw_export_failed) {
                val f = network.hone.app.sightings.HwKeys.export(ctx, FindMy.account(ctx)); ctx.getString(R.string.sig_hw_exported, f.path) } }) { Text(stringResource(R.string.sig_hw_export)) }
            TextButton(onClick = { run(R.string.sig_hw_import_failed) { network.hone.app.sightings.HwKeys.importBundle(ctx).also { SightingsEngine.reloadIdentity() } } }) { Text(stringResource(R.string.sig_hw_import)) }
        }
        if (grant != null) Row {
            if (grant.has("selftest")) TextButton(onClick = { run(R.string.sig_hw_selftest_failed) {
                val (ok, n, pt) = network.hone.app.sightings.HwKeys.selfTest(ctx)
                ctx.getString(if (pt != null) R.string.sig_hw_selftest_ok else R.string.sig_hw_selftest_bad, ok, n)
            } }) { Text(stringResource(R.string.sig_hw_selftest)) }
            TextButton(onClick = { run(R.string.sig_hw_forget_failed) { network.hone.app.sightings.HwKeys.forgetGrant(ctx); SightingsEngine.reloadIdentity(); ctx.getString(R.string.sig_hw_removed) } }) { Text(stringResource(R.string.sig_hw_remove)) }
        }
    }
}
