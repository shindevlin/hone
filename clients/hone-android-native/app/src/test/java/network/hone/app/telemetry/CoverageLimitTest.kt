package network.hone.app.telemetry

import org.junit.Assert.assertEquals
import org.junit.Test

class CoverageLimitTest {
    private val now = 200_000L   // 15-min windows: 96 a day

    @Test fun `claims are flagged a day before the 7-day earning limit, never dropped`() {
        assertEquals("ok", CoverageSubmitter.limitStatus(now, now))
        assertEquals("ok", CoverageSubmitter.limitStatus(now - 6 * 96 + 1, now))
        assertEquals("near_limit", CoverageSubmitter.limitStatus(now - 6 * 96, now))
        assertEquals("near_limit", CoverageSubmitter.limitStatus(now - 7 * 96 + 1, now))
        assertEquals("past_limit", CoverageSubmitter.limitStatus(now - 7 * 96, now))
    }
}
