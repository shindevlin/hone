package network.hone.app.sightings

import android.content.Context

/**
 * One on/off switch per phone sensor, so the owner can turn off one (say Wi-Fi) and keep the rest.
 * The microphone's switch is Sound sensing itself (SoundSensing.isEnabled, off by default); these
 * default to on, as before, and still need the master Sensor node switch and Android's permission.
 */
object SensorSwitches {
    const val LOCATION = "location"
    const val WIFI = "wifi"
    const val BLUETOOTH = "bluetooth"
    const val CELL = "cell"
    const val CLIMATE = "climate"
    const val MOTION = "motion"
    val ALL = listOf(LOCATION, WIFI, BLUETOOTH, CELL, CLIMATE, MOTION)

    private fun p(c: Context) = c.getSharedPreferences("hone_sensor_switches", Context.MODE_PRIVATE)
    fun on(c: Context, k: String): Boolean = p(c).getBoolean(k, true)

    /** Saves the switch and applies it now: the running engines restart without (or with) that sensor. */
    fun set(c: Context, k: String, v: Boolean) {
        p(c).edit().putBoolean(k, v).commit()
        val app = c.applicationContext
        if (k == CLIMATE) network.hone.app.raw.RawRecorder.climateSwitch(app)
        if (k == BLUETOOTH) {
            if (v) network.hone.app.data.HoneAnnounceScanner.start(app) else network.hone.app.data.HoneAnnounceScanner.stop(app)
        }
        if (SightingsEngine.isRunning()) { SightingsEngine.stop(); SightingsEngine.start(app) }
    }
}
