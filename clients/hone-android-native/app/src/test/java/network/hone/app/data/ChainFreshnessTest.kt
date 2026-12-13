package network.hone.app.data

import network.hone.app.data.ChainFreshness.State
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.ZoneOffset

class ChainFreshnessTest {
    private val utc = ZoneOffset.UTC
    private val t = 1_796_000_000_000L          // 2026-11-30 00:53:20 UTC
    private val min = 60_000L

    @Test fun freshShowsRelativeTime() {
        val s = State(lastOkMs = t, failing = false)
        assertFalse(ChainFreshness.isStale(s, t + 2 * min))
        assertEquals("updated just now", ChainFreshness.label(s, t + 3_000, utc))
        assertEquals("updated 45 s ago", ChainFreshness.label(s, t + 45_000, utc))
        assertEquals("updated 2 min ago", ChainFreshness.label(s, t + 2 * min, utc))
    }

    @Test fun failedRefreshIsStaleWithLastSuccessTime() {
        val s = State(lastOkMs = t, failing = true)
        assertTrue(ChainFreshness.isStale(s, t + 1_000))
        assertEquals("out of date: couldn't reach the chain since 00:53", ChainFreshness.label(s, t + 5 * min, utc))
    }

    @Test fun silenceTooLongIsStaleEvenWithoutAFailure() {
        val s = State(lastOkMs = t, failing = false)
        assertTrue(ChainFreshness.isStale(s, t + ChainFreshness.STALE_AFTER_MS + 1))
    }

    @Test fun olderThanTodayShowsTheDate() {
        val s = State(lastOkMs = t, failing = true)
        assertEquals("out of date: couldn't reach the chain since 30 Nov 00:53",
            ChainFreshness.label(s, t + 21 * 24 * 60 * min, utc))
    }

    @Test fun neverReached() {
        assertFalse(ChainFreshness.isStale(State(), t))
        assertEquals("checking the chain…", ChainFreshness.label(State(), t, utc))
        assertEquals("out of date: couldn't reach the chain yet", ChainFreshness.label(State(0, true), t, utc))
    }

    @Test fun okAndFailDriveTheState() {
        ChainFreshness.ok(t)
        assertEquals(State(t, false), ChainFreshness.state.value)
        ChainFreshness.fail()
        assertEquals(State(t, true), ChainFreshness.state.value)
        ChainFreshness.ok(t + min)
        assertEquals(State(t + min, false), ChainFreshness.state.value)
    }
}
