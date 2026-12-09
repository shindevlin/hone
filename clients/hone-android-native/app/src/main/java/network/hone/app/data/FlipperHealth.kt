package network.hone.app.data

import android.content.Context

/**
 * Field alarm: frames from a Flipper that this phone could not verify ("bad signature" drops), per Flipper.
 * One failure can be a radio glitch; many failures and no success since means this app and the Flipper's
 * firmware no longer agree, so the Flipper screen shows "Flipper data rejected: update needed".
 */
object FlipperHealth {
    const val ALARM_AFTER = 5

    data class State(val bad: Int, val good: Int, val lastBadMs: Long, val lastGoodMs: Long) {
        /** Failing now: enough recent drops and nothing verified since the first of them. */
        val alarm: Boolean get() = bad >= ALARM_AFTER && lastBadMs > lastGoodMs
    }

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_flipper_health", Context.MODE_PRIVATE)

    fun get(ctx: Context, devId: String): State {
        val p = prefs(ctx)
        return State(p.getInt("bad_$devId", 0), p.getInt("good_$devId", 0), p.getLong("tbad_$devId", 0), p.getLong("tgood_$devId", 0))
    }

    /** Groups whose commits are held because the chain has no device key for them ("sensor <group> not registered on chain"). */
    fun unregistered(ctx: Context, devId: String): Set<String> =
        prefs(ctx).getStringSet("unreg_$devId", emptySet()) ?: emptySet()

    fun reasons(ctx: Context, devId: String): List<String> =
        unregistered(ctx, devId).sorted().map { ctx.getString(network.hone.app.R.string.dev_held_reason, it) }

    @Synchronized
    fun noteUnregistered(ctx: Context, devId: String, group: String) {
        val s = unregistered(ctx, devId)
        if (group !in s) prefs(ctx).edit().putStringSet("unreg_$devId", s + group).apply()
    }

    @Synchronized
    fun clearUnregistered(ctx: Context, devId: String, group: String) {
        val s = unregistered(ctx, devId)
        if (group in s) prefs(ctx).edit().putStringSet("unreg_$devId", s - group).apply()
    }

    @Synchronized
    fun record(ctx: Context, devId: String, ok: Boolean) {
        val p = prefs(ctx)
        val now = System.currentTimeMillis()
        if (ok) {
            // a verified frame clears the streak (the count of drops since the last success)
            p.edit().putInt("good_$devId", p.getInt("good_$devId", 0) + 1).putLong("tgood_$devId", now).putInt("bad_$devId", 0).apply()
        } else {
            p.edit().putInt("bad_$devId", p.getInt("bad_$devId", 0) + 1).putLong("tbad_$devId", now).apply()
        }
    }
}
