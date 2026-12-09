package network.hone.app.ui.screens

import android.Manifest
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BinaryBitmap
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.data.ActiveKeyVault
import network.hone.app.data.VaultPrompt
import network.hone.app.data.WalletChain
import network.hone.app.ui.theme.HoneOrange
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint
import java.io.File
import java.util.concurrent.Executors

internal fun Context.fragmentActivity(): FragmentActivity? {
    var c: Context? = this
    while (c is ContextWrapper) { if (c is FragmentActivity) return c; c = c.baseContext }
    return null
}

internal fun witnessAccount(ctx: Context): String =
    runCatching { File(ctx.filesDir, "hone-node/witness_account").readText().trim() }.getOrDefault("")

/** Settings > Account keys: sending (active) key vault, agent key, agent wallet. */
@Composable
fun AccountKeysScreen(onBack: () -> Unit, onAddAgent: () -> Unit, onAgentWallet: () -> Unit) {
    val ctx = LocalContext.current
    val acct = remember { witnessAccount(ctx) }
    Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(top = 20.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.acc_keys_title), style = MaterialTheme.typography.headlineSmall, modifier = Modifier.weight(1f))
            TextButton(onBack) { Text(stringResource(R.string.fw_back), color = HoneOrange) }
        }
        if (acct.isEmpty()) { Text(stringResource(R.string.acc_no_account_setup), color = HoneTextDim); return@Column }
        Card(Modifier.fillMaxWidth()) { Column(Modifier.padding(16.dp)) { ActiveKeyCard(acct) } }
        Card(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.acc_agent_key), fontWeight = FontWeight.SemiBold)
                Text(AgentKeyText.scope(acct), style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onAddAgent) { Text(stringResource(R.string.acc_add_agent_key)) }
                    OutlinedButton(onAgentWallet) { Text(stringResource(R.string.acc_agent_wallet)) }
                }
            }
        }
    }
}

internal object AgentKeyText {
    /** Josh's wording (AgentKey.SCOPE_TEXT), with the account filled in. */
    @Composable
    fun scope(acct: String) = stringResource(R.string.acc_agent_scope, acct)
}

/** Import / remove the active key. Checked against the chain, sealed with a password. */
@Composable
fun ActiveKeyCard(account: String, onChanged: () -> Unit = {}) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var tick by remember { mutableIntStateOf(0) }
    val has = remember(tick) { ActiveKeyVault.has(ctx) }
    val legacy = remember(tick) { ActiveKeyVault.hasLegacy(ctx) }
    var hex by remember { mutableStateOf("") }
    var pw by remember { mutableStateOf("") }
    var pw2 by remember { mutableStateOf("") }
    var bio by remember { mutableStateOf(false) }
    var err by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var scan by remember { mutableStateOf(false) }
    var confirmRemove by remember { mutableStateOf(false) }
    val line = MaterialTheme.typography.labelSmall

    fun submit() {
        val h = hex.trim().lowercase().removePrefix("0x")
        if (!h.matches(Regex("[0-9a-f]{64}"))) { err = ctx.getString(R.string.acc_err_hex, h.length); return }
        if (pw.length < ActiveKeyVault.MIN_PASSWORD) { err = ctx.getString(R.string.acc_err_pw_short, ActiveKeyVault.MIN_PASSWORD); return }
        if (pw != pw2) { err = ctx.getString(R.string.acc_err_pw_mismatch); return }
        val act = ctx.fragmentActivity() ?: run { err = ctx.getString(R.string.acc_no_activity); return }
        val password = pw.toCharArray()
        hex = ""; pw = ""; pw2 = ""; err = null; busy = true
        scope.launch {
            val chainPub = withContext(Dispatchers.IO) { runCatching { WalletChain.account(account)?.activePub }.getOrNull() }
            err = ActiveKeyVault.import(act, h, password, chainPub, bio)
            busy = false; tick++; onChanged()
        }
    }

    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(stringResource(R.string.acc_sending_key), fontWeight = FontWeight.SemiBold)
        Text(stringResource(R.string.acc_active_key_tech, account), style = line, color = HoneTextFaint, fontFamily = network.hone.app.ui.theme.HoneMono)
        if (has) {
            val prot = when (val p = ActiveKeyVault.protection()) {
                "hardware (TEE)" -> stringResource(R.string.acc_prot_tee); "hardware" -> stringResource(R.string.acc_prot_hardware)
                "software" -> stringResource(R.string.acc_prot_software); "none" -> stringResource(R.string.acc_prot_none)
                "unknown" -> stringResource(R.string.acc_prot_unknown); else -> p
            }
            Text(stringResource(if (ActiveKeyVault.usesBiometric(ctx)) R.string.acc_key_on_phone_bio else R.string.acc_key_on_phone,
                ActiveKeyVault.pub(ctx)?.take(10).toString(), prot), style = line, color = HoneTextDim)
            TextButton(onClick = { confirmRemove = true }) { Text(stringResource(R.string.acc_remove_key)) }
        } else {
            if (legacy) {
                Text(stringResource(R.string.acc_legacy_key),
                    style = line, color = MaterialTheme.colorScheme.error)
                TextButton(onClick = { confirmRemove = true }) { Text(stringResource(R.string.acc_remove_old_key)) }
            }
            Text(stringResource(R.string.acc_needs_active_key, account), style = line, color = HoneTextDim)
            OutlinedTextField(value = hex, onValueChange = { hex = it.trim(); err = null }, singleLine = true,
                label = { Text(stringResource(R.string.acc_priv_label)) }, isError = err != null,
                supportingText = { Text("${hex.removePrefix("0x").length}/64") },
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Next, autoCorrectEnabled = false),
                trailingIcon = { TextButton({ scan = true }) { Text(stringResource(R.string.acc_scan)) } },
                modifier = Modifier.fillMaxWidth())
            OutlinedTextField(value = pw, onValueChange = { pw = it; err = null }, singleLine = true,
                label = { Text(stringResource(R.string.acc_new_pw_label, ActiveKeyVault.MIN_PASSWORD)) },
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Next, autoCorrectEnabled = false),
                modifier = Modifier.fillMaxWidth())
            OutlinedTextField(value = pw2, onValueChange = { pw2 = it; err = null }, singleLine = true,
                label = { Text(stringResource(R.string.acc_pw_again)) },
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done, autoCorrectEnabled = false),
                modifier = Modifier.fillMaxWidth())
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(stringResource(R.string.acc_require_fp), style = MaterialTheme.typography.bodyMedium)
                    Text(stringResource(R.string.acc_require_fp_sub), style = line, color = HoneTextFaint)
                }
                Switch(bio, { bio = it })
            }
            err?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
            Text(stringResource(R.string.acc_no_recover), style = line, color = HoneTextFaint)
            Button(onClick = { submit() }, enabled = hex.isNotEmpty() && pw.isNotEmpty() && !busy, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(if (busy) R.string.acc_encrypting else R.string.acc_import_key))
            }
        }
    }
    if (scan) SeedScanDialog(onResult = { hex = it; scan = false }, onClose = { scan = false })
    if (confirmRemove) AlertDialog(onDismissRequest = { confirmRemove = false },
        title = { Text(stringResource(R.string.acc_remove_title)) },
        text = { Text(stringResource(R.string.acc_remove_body)) },
        confirmButton = { TextButton(onClick = { ActiveKeyVault.remove(ctx); confirmRemove = false; tick++; onChanged() }) { Text(stringResource(R.string.st_remove)) } },
        dismissButton = { TextButton(onClick = { confirmRemove = false }) { Text(stringResource(R.string.acc_cancel)) } })
}

/** The confirm screen + password for every active-key signature (see [VaultPrompt]). */
@Composable
fun VaultPromptHost() {
    val req = VaultPrompt.pending ?: return
    val c = req.confirm
    var pw by remember(req) { mutableStateOf("") }
    var now by remember(req) { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(req) { while (true) { delay(500); now = System.currentTimeMillis() } }
    val wait = ((c.waitUntil - now) / 1000).coerceAtLeast(0)
    fun answer(v: CharArray?) { pw = ""; req.answer.complete(v) }
    AlertDialog(onDismissRequest = { answer(null) },
        title = { Text(stringResource(R.string.acc_confirm_sign)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                (listOf(stringResource(R.string.acc_row_action) to c.action,
                    stringResource(R.string.acc_row_amount) to (c.amountHunits?.let { WalletChain.fmt(it) } ?: c.amountLabel ?: stringResource(R.string.acc_no_hone_moves)),
                    stringResource(R.string.acc_row_destination) to c.destination) + c.extra).forEach { (k, v) ->
                    Row { Text(k, color = HoneTextDim, modifier = Modifier.width(96.dp)); Text(v, fontWeight = FontWeight.Medium) }
                }
                Text(stringResource(R.string.acc_signed_note),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                OutlinedTextField(pw, { pw = it }, singleLine = true, label = { Text(stringResource(R.string.acc_password)) },
                    visualTransformation = PasswordVisualTransformation(), enabled = wait == 0L,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
                    modifier = Modifier.fillMaxWidth())
                (if (wait > 0) stringResource(R.string.acc_too_many, wait) else c.error)?.let {
                    Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
            }
        },
        confirmButton = { TextButton(enabled = pw.isNotEmpty() && wait == 0L, onClick = { answer(pw.toCharArray()) }) { Text(stringResource(R.string.acc_sign)) } },
        dismissButton = { TextButton(onClick = { answer(null) }) { Text(stringResource(R.string.acc_cancel)) } })
}

/** Camera QR scan of a 64-hex seed. Frames are decoded on the phone and never stored. */
@Composable
private fun SeedScanDialog(onResult: (String) -> Unit, onClose: () -> Unit) {
    val ctx = LocalContext.current
    var granted by remember { mutableStateOf(ContextCompat.checkSelfPermission(ctx, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted = it }
    LaunchedEffect(Unit) { if (!granted) ask.launch(Manifest.permission.CAMERA) }
    var note by remember { mutableStateOf(ctx.getString(R.string.acc_scan_point)) }
    AlertDialog(onDismissRequest = onClose, title = { Text(stringResource(R.string.acc_scan_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (granted) QrPreview(Modifier.fillMaxWidth().aspectRatio(1f)) { text ->
                    val t = text.trim().lowercase().removePrefix("0x")
                    if (t.matches(Regex("[0-9a-f]{64}"))) { onResult(t); true } else { note = ctx.getString(R.string.acc_scan_not_key); false }
                } else Text(stringResource(R.string.acc_camera_needed), color = HoneTextDim)
                Text(note, style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            }
        },
        confirmButton = { TextButton(onClose) { Text(stringResource(R.string.acc_cancel)) } })
}

@Composable
private fun QrPreview(modifier: Modifier, onText: (String) -> Boolean) {
    val ctx = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val exec = remember { Executors.newSingleThreadExecutor() }
    var done by remember { mutableStateOf(false) }
    val providerFuture = remember { ProcessCameraProvider.getInstance(ctx) }
    val uses = remember { mutableListOf<androidx.camera.core.UseCase>() }
    DisposableEffect(Unit) {
        onDispose {
            runCatching { providerFuture.get().unbind(*uses.toTypedArray()) }
            exec.shutdown()
        }
    }
    AndroidView(modifier = modifier, factory = { c ->
        PreviewView(c).also { pv ->
            providerFuture.addListener({
                val provider = providerFuture.get()
                val preview = Preview.Builder().build().also { it.setSurfaceProvider(pv.surfaceProvider) }
                val analysis = ImageAnalysis.Builder().setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()
                val reader = QRCodeReader()
                analysis.setAnalyzer(exec) { img ->
                    try {
                        if (done) return@setAnalyzer
                        val plane = img.planes[0]
                        val buf = plane.buffer
                        val bytes = ByteArray(buf.remaining()).also { buf.get(it) }
                        val text = runCatching {
                            val src = PlanarYUVLuminanceSource(bytes, plane.rowStride, img.height, 0, 0, img.width, img.height, false)
                            reader.decode(BinaryBitmap(HybridBinarizer(src))).text
                        }.getOrNull()
                        bytes.fill(0)
                        reader.reset()
                        if (text != null) ContextCompat.getMainExecutor(c).execute { if (!done && onText(text)) done = true }
                    } finally { img.close() }
                }
                uses.clear(); uses += preview; uses += analysis
                runCatching { provider.bindToLifecycle(owner, CameraSelector.DEFAULT_BACK_CAMERA, preview, analysis) }
            }, ContextCompat.getMainExecutor(c))
        }
    })
}
