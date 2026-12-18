package network.hone.app

import android.os.Bundle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.launch
import network.hone.app.ui.HoneApp
import network.hone.app.ui.theme.HoneTheme

// FragmentActivity (not plain ComponentActivity) so BiometricPrompt can attach
// to it for the wallet's sign-request gate. Compose works the same either way.
class MainActivity : FragmentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        network.hone.app.telemetry.Telemetry.installCrashHandler(this)
        // Signed status every 15 min even when the sensor service is not running.
        runCatching { network.hone.app.telemetry.StatusWorker.schedule(this) }
        network.hone.app.data.ChainFreshness.init(this)
        handleJoin(intent)
        network.hone.app.engage.Engagement.scheduleDigest(this)
        // "Turn app off" from the notification closes the screen too, even when it is in the background.
        lifecycleScope.launch { network.hone.app.service.AppOff.close.collect { finishAndRemoveTask() } }
        enableEdgeToEdge()
        setContent {
            HoneTheme {
                HoneApp()
            }
        }
    }

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent); handleJoin(intent)
    }

    /** hone://join?ref=josh (from https://honemesh.net/join) carries the invite code. */
    private fun handleJoin(i: android.content.Intent?) {
        val u = i?.data ?: return
        if (!network.hone.app.dist.Dist.STORE && u.scheme == "hone" && u.host == "join")   // no invite rewards in store builds
            u.getQueryParameter("ref")?.let { network.hone.app.account.AccountStore.setPendingRef(this, it) }
    }

    override fun onStart() {
        super.onStart()
        network.hone.app.service.AppOff.shown(this)
    }

    /** Back, home, a recents swipe or the screen going off all land here: the mic is released now. */
    override fun onStop() {
        network.hone.app.service.AppOff.hidden(this)
        // Leaving HONE (not a rotation, not Turn app off) with the node running: say the sensors are still on,
        // how to turn them off and what that stops. The full notice stays in the node notification.
        if (!isChangingConfigurations && network.hone.app.service.NodeService.running &&
            !network.hone.app.service.AppOff.isOff(this))
            android.widget.Toast.makeText(applicationContext,
                getString(R.string.sensors_still_on) + "\n" + getString(R.string.sensors_still_on_body),
                android.widget.Toast.LENGTH_LONG).show()
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        network.hone.app.station.StationService.start(this)
        if (network.hone.app.sound.SoundSensing.isEnabled(this)) network.hone.app.service.NodeService.start(this)
    }
}
