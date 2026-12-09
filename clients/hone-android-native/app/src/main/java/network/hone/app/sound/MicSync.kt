package network.hone.app.sound

import android.content.Context
import android.content.Intent
import network.hone.app.birds.PartnerHeard

/**
 * One mic switch for Hone and Birderlands on the same phone: turning the mic on or off in either app
 * does the same in the other. Each switch change carries its time; the newer change wins, and an app
 * never echoes back a change it was told about.
 *
 *  Hone -> Birderlands: broadcast [ACTION] to Birderlands only (needs READ_HEARD), extras on, changed_ms;
 *    also readable any time at content://<hone app id>.heard/mic (on, changed_ms).
 *  Birderlands -> Hone: update content://<hone app id>.heard/mic with on, changed_ms (Birderlands' release
 *    signature only; see HeardProvider).
 */
object MicSync {
    const val ACTION = "network.hone.action.MIC_CHANGED"

    /** The microphone may be opened only with Sound sensing on, the permission, and HONE on screen. */
    fun mayOpenMic(enabled: Boolean, hasPermission: Boolean, onScreen: Boolean) = enabled && hasPermission && onScreen

    /** Apply a change from the other app? Only if newer than ours, and not from a clock far ahead (it would win forever). */
    fun applies(incomingMs: Long, oursMs: Long, nowMs: Long): Boolean = incomingMs > oursMs && incomingMs <= nowMs + 60_000

    fun tellPartner(ctx: Context, on: Boolean, changedMs: Long) {
        val i = Intent(ACTION).setPackage(PartnerHeard.PACKAGE).putExtra("on", on).putExtra("changed_ms", changedMs)
        runCatching { ctx.sendBroadcast(i, "network.hone.permission.READ_HEARD") }
        runCatching { ctx.contentResolver.notifyChange(android.net.Uri.parse("content://${ctx.packageName}.heard/mic"), null) }
    }
}
