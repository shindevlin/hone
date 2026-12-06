package network.hone.app.service

import android.content.Context

/**
 * Store build: the owner's visible "recording" switch (store plan section 7). Location is used in the background
 * (the foreground service's location type) only while it is on. The direct build does not use it.
 */
object Recording {
    private fun prefs(ctx: Context) = ctx.getSharedPreferences("recording", Context.MODE_PRIVATE)
    fun on(ctx: Context) = prefs(ctx).getBoolean("on", false)
    /** Saves the switch and restarts the foreground service so its types follow it at once. */
    fun set(ctx: Context, on: Boolean) {
        prefs(ctx).edit().putBoolean("on", on).apply()
        NodeService.start(ctx)
    }
}
