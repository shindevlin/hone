package network.hone.app.service

import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow

/**
 * Whether HONE is on screen, and the "Turn app off" switch.
 *
 * The microphone is open only while HONE is on screen (Sound sensing on). Leaving it any way (back, home,
 * recents swipe, screen off) ends the clip in progress at once (MainActivity.onStop -> SoundSensing.appHidden),
 * unless the owner turned on "Listen in the background": then the node notification says so and carries
 * Turn app off.
 *
 * "Turn app off" (notification action, no confirm): mic switch off, every service stopped, notifications
 * cancelled, wake locks gone with the services, the screen closed. Nothing starts again by itself (boot,
 * self-update, the 15-min worker, a sticky restart) until the owner opens HONE.
 */
object AppOff {
    const val ACTION = "network.hone.action.TURN_APP_OFF"

    @Volatile var visible = false
        private set

    private val _close = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    /** MainActivity finishes its task when this fires. */
    val close: SharedFlow<Unit> = _close

    private fun p(c: Context) = c.getSharedPreferences("hone_app_off", Context.MODE_PRIVATE)
    fun isOff(c: Context) = p(c).getBoolean("off", false)

    /** HONE came on screen: the owner opened it, so it is on again. */
    fun shown(c: Context) {
        visible = true
        if (isOff(c)) p(c).edit().putBoolean("off", false).commit()
        network.hone.app.sound.SoundSensing.appShown()
    }

    /** HONE left the screen: the mic is released now (unless the owner opted in to background listening). */
    fun hidden(c: Context) {
        visible = false
        network.hone.app.sound.SoundSensing.appHidden(c)
    }

    fun turnOff(c: Context) {
        val app = c.applicationContext
        p(app).edit().putBoolean("off", true).commit()
        network.hone.app.sound.SoundSensing.disable(app)
        runCatching { network.hone.app.sightings.SightingsEngine.stop() }
        runCatching { network.hone.app.data.HoneAnnounceScanner.stop(app) }
        runCatching { network.hone.app.station.StationService.stop(app) }
        runCatching { NodeService.stop(app) }
        runCatching { app.getSystemService(NotificationManager::class.java).cancelAll() }
        _close.tryEmit(Unit)
    }

    /** The notification's "Turn app off" button. */
    class Receiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action == ACTION) turnOff(context)
        }
    }
}
