package network.hone.app.update

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.content.pm.PackageInfoCompat
import androidx.work.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import network.hone.app.MainActivity
import network.hone.app.ui.theme.HoneTextDim
import network.hone.app.ui.theme.HoneTextFaint
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

/**
 * In-app updates from https://honemesh.net/app/version.json ({versionCode, sha256, url}).
 * An update is taken only when versionCode is newer than the installed one. The APK is
 * downloaded over HTTPS, its SHA-256 must equal the published value AND its signing
 * certificate must match the installed app's (the key is correct). Then:
 *  - automatic (default on, Settings › Updates): the background check downloads it on Wi-Fi and installs it
 *    itself through a PackageInstaller session with USER_ACTION_NOT_REQUIRED (Android 12+, install permission
 *    granted, HONE updating itself). If Android still wants a tap, a notification asks for it.
 *  - otherwise: the banner's Install, where the user taps Install in the system installer.
 * An APK that fails either check is deleted and never installed.
 */
object AppUpdate {
    const val VERSION_URL = "https://honemesh.net/app/version.json"
    private const val CHANNEL = "hone_update"
    private const val WORK = "hone-update-check"
    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_update", Context.MODE_PRIVATE)

    /** Install updates without asking (default on). */
    fun auto(ctx: Context) = prefs(ctx).getBoolean("auto", true)
    fun setAuto(ctx: Context, on: Boolean) = prefs(ctx).edit().putBoolean("auto", on).apply()
    fun lastStatus(ctx: Context): String? = prefs(ctx).getString("last", null)
    internal fun setStatus(ctx: Context, s: String) =
        prefs(ctx).edit().putString("last", "$s (${java.text.DateFormat.getDateTimeInstance().format(java.util.Date())})").apply()

    /** Can this phone take an update with no tap? Android 12+ and HONE allowed to install apps. */
    fun silentPossible(ctx: Context) = Build.VERSION.SDK_INT >= 31 && canInstall(ctx)

    /**
     * Install a verified APK (from [download]) with no user action. Returns false when this phone can't, so the caller
     * falls back to [install]. The result arrives in [UpdateStatusReceiver].
     */
    fun installSilently(ctx: Context, apk: File): Boolean {
        if (Build.VERSION.SDK_INT < 31 || !canInstall(ctx)) return false
        return runCatching {
            val pi = ctx.packageManager.packageInstaller
            val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
                setAppPackageName(ctx.packageName)
                setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
                if (Build.VERSION.SDK_INT >= 34) setRequestUpdateOwnership(true)
            }
            val id = pi.createSession(params)
            pi.openSession(id).use { s ->
                s.openWrite("hone.apk", 0, apk.length()).use { out -> apk.inputStream().use { it.copyTo(out) }; s.fsync(out) }
                val status = PendingIntent.getBroadcast(ctx, id, Intent(ctx, UpdateStatusReceiver::class.java),
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE)   // the system fills in the result
                s.commit(status.intentSender)
            }
            setStatus(ctx, "installing")
            true
        }.getOrElse { setStatus(ctx, "automatic install not possible: ${it.message}"); false }
    }

    /** Background: download on Wi-Fi, check sha256 + signing key, install with no tap (or ask with a notification). */
    internal fun autoUpdate(ctx: Context) {
        val info = available(ctx) ?: return
        if (!auto(ctx) || !silentPossible(ctx)) { notify(ctx); return }
        val apk = runCatching { download(ctx, info) }.getOrElse { setStatus(ctx, "update not installed: ${it.message}"); return }
        if (!installSilently(ctx, apk)) notify(ctx)
    }

    data class Info(val versionCode: Long, val sha256: String, val url: String)

    fun installedVersion(ctx: Context): Long =
        PackageInfoCompat.getLongVersionCode(ctx.packageManager.getPackageInfo(ctx.packageName, 0))

    private fun fetch(): Info? = runCatching {
        val c = URL(VERSION_URL).openConnection() as HttpURLConnection
        c.connectTimeout = 8_000; c.readTimeout = 10_000
        c.setRequestProperty("Cache-Control", "no-cache")
        try {
            if (c.responseCode !in 200..299) null
            else JSONObject(c.inputStream.bufferedReader().use { it.readText() }).let {
                Info(it.getLong("versionCode"), it.getString("sha256").lowercase(), it.getString("url"))
            }
        } finally { c.disconnect() }
    }.getOrNull()

    /** The published update if it is newer than this install (blocking; call off the main thread). */
    fun available(ctx: Context): Info? = fetch()?.takeIf {
        it.versionCode > installedVersion(ctx) && it.url.startsWith("https://") &&
            it.sha256.matches(Regex("[0-9a-f]{64}"))
    }

    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

    @Suppress("DEPRECATION")
    private fun certDigests(pi: PackageInfo?): Set<String> {
        if (pi == null) return emptySet()
        val sigs = if (Build.VERSION.SDK_INT >= 28) pi.signingInfo?.let {
            if (it.hasMultipleSigners()) it.apkContentsSigners else it.signingCertificateHistory
        } else pi.signatures
        val md = MessageDigest.getInstance("SHA-256")
        return sigs.orEmpty().map { hex(md.digest(it.toByteArray())) }.toSet()
    }

    /** The downloaded APK is this app (same package) signed with the installed app's certificate. */
    @Suppress("DEPRECATION")
    fun sameSigner(ctx: Context, apk: File): Boolean {
        val pm = ctx.packageManager
        val flags = if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES else PackageManager.GET_SIGNATURES
        val installed = certDigests(pm.getPackageInfo(ctx.packageName, flags))
        val archive = pm.getPackageArchiveInfo(apk.path, flags) ?: return false
        if (archive.packageName != ctx.packageName) return false
        var a = certDigests(archive)
        if (a.isEmpty()) a = certDigests(pm.getPackageArchiveInfo(apk.path, PackageManager.GET_SIGNATURES))
        return installed.isNotEmpty() && a.isNotEmpty() && a.any { it in installed }
    }

    /** Download and verify; returns the verified APK or throws. Blocking. */
    fun download(ctx: Context, info: Info, progress: (Long, Long) -> Unit = { _, _ -> }): File {
        val dir = File(ctx.cacheDir, "updates").apply { mkdirs() }
        dir.listFiles()?.forEach { it.delete() }
        val out = File(dir, "hone-${info.versionCode}.apk")
        val md = MessageDigest.getInstance("SHA-256")
        val c = URL(info.url).openConnection() as HttpURLConnection
        c.connectTimeout = 10_000; c.readTimeout = 30_000
        try {
            check(c.responseCode in 200..299) { "download failed (HTTP ${c.responseCode})" }
            val total = c.contentLengthLong
            c.inputStream.use { ins ->
                out.outputStream().use { os ->
                    val buf = ByteArray(64 * 1024); var got = 0L
                    while (true) {
                        val n = ins.read(buf); if (n < 0) break
                        os.write(buf, 0, n); md.update(buf, 0, n); got += n; progress(got, total)
                    }
                }
            }
        } finally { c.disconnect() }
        if (hex(md.digest()) != info.sha256) { out.delete(); error("checksum mismatch") }
        if (!sameSigner(ctx, out)) { out.delete(); error("signing certificate does not match this app") }
        return out
    }

    fun canInstall(ctx: Context) = ctx.packageManager.canRequestPackageInstalls()

    fun openInstallPermission(ctx: Context) = ctx.startActivity(
        Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + ctx.packageName))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))

    /** Hand the verified APK to the system installer; the user confirms there. */
    fun install(ctx: Context, apk: File) {
        val uri = FileProvider.getUriForFile(ctx, ctx.packageName + ".updates", apk)
        ctx.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, "application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    /** Background check every 12 h on Wi-Fi (the APK is large): installs the update itself, or notifies. */
    fun schedule(ctx: Context) {
        val req = PeriodicWorkRequestBuilder<UpdateWorker>(12, TimeUnit.HOURS)
            .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.UNMETERED)
                .setRequiresBatteryNotLow(true).setRequiresStorageNotLow(true).build())
            .build()
        WorkManager.getInstance(ctx).enqueueUniquePeriodicWork(WORK, ExistingPeriodicWorkPolicy.UPDATE, req)
    }

    internal fun notify(ctx: Context) {
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS)
            != PackageManager.PERMISSION_GRANTED) return
        val nm = ctx.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CHANNEL, "App updates", NotificationManager.IMPORTANCE_DEFAULT))
        val pi = PendingIntent.getActivity(ctx, 7, Intent(ctx, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP), PendingIntent.FLAG_IMMUTABLE)
        nm.notify(7101, NotificationCompat.Builder(ctx, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_sys_download_done)
            .setContentTitle("HONE update available")
            .setContentText("Open HONE to download and install it.")
            .setContentIntent(pi).setAutoCancel(true).build())
    }
}

class UpdateWorker(ctx: Context, params: WorkerParameters) : CoroutineWorker(ctx, params) {
    override suspend fun doWork(): Result {
        withContext(Dispatchers.IO) { runCatching { AppUpdate.autoUpdate(applicationContext) } }
        return Result.success()
    }
}

/** Result of a self-update session. Success replaces the app (BootReceiver restarts the node on MY_PACKAGE_REPLACED). */
class UpdateStatusReceiver : android.content.BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        when (val st = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_SUCCESS -> AppUpdate.setStatus(ctx, "updated")
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {   // Android wants a tap after all: ask in a notification
                AppUpdate.setStatus(ctx, "waiting for you to confirm")
                @Suppress("DEPRECATION")
                val confirm = (if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                    else intent.getParcelableExtra(Intent.EXTRA_INTENT)) ?: return
                if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED) return
                val nm = ctx.getSystemService(NotificationManager::class.java)
                nm.createNotificationChannel(NotificationChannel("hone_update", "App updates", NotificationManager.IMPORTANCE_DEFAULT))
                val pi = PendingIntent.getActivity(ctx, 7102, confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
                nm.notify(7101, NotificationCompat.Builder(ctx, "hone_update")
                    .setSmallIcon(android.R.drawable.stat_sys_download_done)
                    .setContentTitle("HONE update ready").setContentText("Tap to install it.")
                    .setContentIntent(pi).setAutoCancel(true).build())
            }
            else -> AppUpdate.setStatus(ctx, "update failed ($st): " +
                (intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "unknown").take(120))
        }
    }
}

/** "Update available" bar: checks on start and every 24 h while open. */
@Composable
fun UpdateBanner() {
    val ctx = LocalContext.current
    var info by remember { mutableStateOf<AppUpdate.Info?>(null) }
    var status by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(Unit) {
        runCatching { AppUpdate.schedule(ctx) }
        while (true) {
            info = withContext(Dispatchers.IO) { AppUpdate.available(ctx) }
            delay(TimeUnit.DAYS.toMillis(1))
        }
    }
    val i = info ?: return
    Surface(color = MaterialTheme.colorScheme.primaryContainer, modifier = Modifier.fillMaxWidth().statusBarsPadding()) {
        Row(Modifier.padding(horizontal = 16.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(status.ifEmpty { "Update available" }, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
            TextButton(enabled = !busy, onClick = {
                if (!AppUpdate.canInstall(ctx)) { status = "Allow installs from HONE, then tap Install"; AppUpdate.openInstallPermission(ctx); return@TextButton }
                busy = true
                scope.launch {
                    status = "Downloading…"
                    val r = withContext(Dispatchers.IO) {
                        runCatching { AppUpdate.download(ctx, i) { got, total -> if (total > 0) status = "Downloading ${got * 100 / total}%" } }
                    }
                    busy = false
                    r.onSuccess {
                        if (AppUpdate.installSilently(ctx, it)) status = "Verified, installing (HONE restarts)"
                        else { status = "Verified, opening installer"; AppUpdate.install(ctx, it) }
                    }
                        .onFailure { status = "Update failed: ${it.message}" }
                }
            }) { Text("Install") }
        }
    }
}

/** The Settings "Updates" section body (direct builds only). */
@Composable
fun ColumnScope.UpdateSettings() {
    val ctx = LocalContext.current
    val up = network.hone.app.update.AppUpdate
    var auto by remember { mutableStateOf(up.auto(ctx)) }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Install updates automatically", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
        Switch(auto, { auto = it; up.setAuto(ctx, it) })
    }
    Text(when {
        !auto -> "You'll get a notification and tap Install."
        up.silentPossible(ctx) -> "On Wi-Fi, HONE installs new versions itself, only when they're signed with the same key as this app."
        android.os.Build.VERSION.SDK_INT < 31 -> "This Android version needs a tap for each update."
        else -> "Allow HONE to install apps once, then updates install themselves."
    }, style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
    if (auto && android.os.Build.VERSION.SDK_INT >= 31 && !up.canInstall(ctx))
        OutlinedButton({ up.openInstallPermission(ctx) }) { Text("Allow installs from HONE") }
    up.lastStatus(ctx)?.let { Text("Last update: $it", style = MaterialTheme.typography.labelSmall, color = HoneTextFaint) }
}
