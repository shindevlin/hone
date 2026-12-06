package network.hone.app.data

/**
 * Guards for relaying any nearby Hone device (Josh 2026-12-06: "a hone flipper and hone mesh should submit to
 * any hone phone"). Pure, so they are unit tested.
 *
 * [KeyCache]: a device's key and owner as the chain has them. Found keys are kept 6 h. A device the chain does
 * not know backs off 10 min, doubling to 6 h, so an unregistered device is never hammered; "no node reachable"
 * only waits 2 min. [Rate]: at most [perHour] commits a device may put in this phone's queue per hour.
 */
object RelayGuard {
    const val KEY_TTL_MS = 6 * 3_600_000L
    const val OFFLINE_RETRY_MS = 120_000L
    const val UNKNOWN_FIRST_MS = 600_000L

    class KeyCache(private val now: () -> Long = System::currentTimeMillis) {
        private class E(val pubkey: String?, val owner: String?, val at: Long, val retryAt: Long, val fails: Int)
        private val m = HashMap<String, E>()

        /** The cached key and owner, if fresh. */
        @Synchronized fun get(id: String): Pair<String, String>? =
            m[id]?.takeIf { it.pubkey != null && now() - it.at < KEY_TTL_MS }?.let { it.pubkey!! to it.owner!! }

        /** May the chain be asked about this device now? */
        @Synchronized fun due(id: String): Boolean = m[id]?.let { e ->
            if (e.pubkey != null) now() - e.at >= KEY_TTL_MS else now() >= e.retryAt
        } ?: true

        @Synchronized fun found(id: String, pubkey: String, owner: String) { m[id] = E(pubkey, owner, now(), 0, 0) }

        /** [offline] = no node answered (short wait, no back-off); else the chain does not know the device. */
        @Synchronized fun missing(id: String, offline: Boolean) {
            val prev = m[id]
            if (offline) { m[id] = E(prev?.pubkey, prev?.owner, prev?.at ?: 0, now() + OFFLINE_RETRY_MS, prev?.fails ?: 0); return }
            val fails = (prev?.fails ?: 0) + 1
            val wait = minOf(UNKNOWN_FIRST_MS shl minOf(fails - 1, 10), KEY_TTL_MS)
            m[id] = E(null, null, now(), now() + wait, fails)
        }
    }

    class Rate(private val perHour: Int, private val now: () -> Long = System::currentTimeMillis) {
        private val hits = HashMap<String, ArrayDeque<Long>>()
        @Synchronized fun allow(id: String): Boolean {
            val t = now()
            val q = hits.getOrPut(id) { ArrayDeque() }
            while (q.isNotEmpty() && t - q.first() >= 3_600_000L) q.removeFirst()
            if (q.size >= perHour) return false
            q.addLast(t); return true
        }
    }

    /** Bounded per device and in total: the oldest go first. Returns how many were dropped. */
    fun <T> cap(list: MutableList<T>, idOf: (T) -> String, perDevice: Int, total: Int): Int {
        var dropped = 0
        list.groupBy(idOf).forEach { (_, items) ->
            val over = items.size - perDevice
            if (over > 0) items.take(over).forEach { list.remove(it); dropped++ }
        }
        while (list.size > total) { list.removeAt(0); dropped++ }
        return dropped
    }
}
