package network.hone.app.data

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/**
 * When the app last reached the chain. Every chain read goes through [ChainHttp], which reports here, so any
 * screen showing a chain number can say how old it is and flag it once the chain stops answering (a balance
 * that silently stayed put for weeks looked like a frozen account). The last success survives restarts.
 */
object ChainFreshness {
    /** lastOkMs: last time a node answered (0 = never). failing: the latest read got no answer. */
    data class State(val lastOkMs: Long = 0L, val failing: Boolean = false)

    /** Pollers run every 30-60 s, so no answer for this long means out of date even without a recorded failure. */
    const val STALE_AFTER_MS = 3 * 60_000L

    fun isStale(s: State, now: Long): Boolean =
        s.failing || (s.lastOkMs != 0L && now - s.lastOkMs > STALE_AFTER_MS)

    /** The line shown under a chain number. */
    fun label(s: State, now: Long, zone: ZoneId = ZoneId.systemDefault()): String = when {
        s.lastOkMs == 0L -> if (s.failing) "out of date: couldn't reach the chain yet" else "checking the chain…"
        isStale(s, now) -> "out of date: couldn't reach the chain since ${since(s.lastOkMs, now, zone)}"
        else -> "updated ${ago(now - s.lastOkMs)}"
    }

    fun ago(ms: Long): String {
        val s = ms.coerceAtLeast(0) / 1000
        return when {
            s < 10 -> "just now"
            s < 60 -> "$s s ago"
            s < 3600 -> "${s / 60} min ago"
            s < 86_400 -> "${s / 3600} h ago"
            else -> "${s / 86_400} d ago"
        }
    }

    /** "14:05" today, "3 Dec 14:05" on an earlier day. */
    fun since(at: Long, now: Long, zone: ZoneId): String {
        val t = Instant.ofEpochMilli(at).atZone(zone)
        val sameDay = t.toLocalDate() == Instant.ofEpochMilli(now).atZone(zone).toLocalDate()
        return t.format(DateTimeFormatter.ofPattern(if (sameDay) "HH:mm" else "d MMM HH:mm"))
    }

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state.asStateFlow()

    /** Bumped by Retry; chain pollers wake on it instead of waiting out their delay. */
    val kicks = MutableStateFlow(0)
    fun retry() { kicks.value++ }

    /** Sleep [ms], or less if Retry is tapped. */
    suspend fun waitOrRetry(ms: Long) { withTimeoutOrNull(ms) { kicks.drop(1).first() } }

    @Volatile private var prefs: SharedPreferences? = null

    fun init(ctx: Context) {
        if (prefs != null) return
        val p = ctx.applicationContext.getSharedPreferences("hone_chain_fresh", Context.MODE_PRIVATE)
        prefs = p
        if (_state.value == State()) _state.value = State(p.getLong("last_ok", 0L), p.getBoolean("failing", false))
    }

    fun ok(now: Long = System.currentTimeMillis()) {
        val old = _state.value
        _state.value = State(now, false)
        if (old.failing || now - old.lastOkMs > 60_000) save()   // at most one write a minute while healthy
    }

    fun fail() {
        val old = _state.value
        if (!old.failing) { _state.value = old.copy(failing = true); save() }
    }

    private fun save() {
        val s = _state.value
        prefs?.edit()?.putLong("last_ok", s.lastOkMs)?.putBoolean("failing", s.failing)?.apply()
    }
}
