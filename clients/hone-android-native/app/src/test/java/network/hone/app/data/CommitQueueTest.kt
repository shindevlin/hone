package network.hone.app.data

import network.hone.app.data.CommitQueue.Pure
import org.junit.Assert.assertEquals
import org.junit.Test

class CommitQueueTest {
    @Test fun onlyPermanentRefusalsLeaveTheQueue() {
        assertEquals(Pure.Verdict.RETRY, Pure.verdict(null))   // offline
        assertEquals(Pure.Verdict.DONE, Pure.verdict(200))
        assertEquals(Pure.Verdict.RETRY, Pure.verdict(429))
        assertEquals(Pure.Verdict.RETRY, Pure.verdict(502))
        assertEquals(Pure.Verdict.REJECT, Pure.verdict(400))
        assertEquals(Pure.Verdict.REJECT, Pure.verdict(403))
    }

    @Test fun capKeepsTheNewest() {
        val lines = (1..10).map { "line$it" }          // 5 or 6 chars + newline each
        val keep = Pure.trim(lines, 22)
        assertEquals(listOf("line8", "line9", "line10"), keep)
        assertEquals(lines, Pure.trim(lines, 1_000))
    }

    @Test fun backoffDoublesToFifteenMinutes() {
        assertEquals(120_000L, Pure.backoffMs(1))
        assertEquals(15 * 60_000L, Pure.backoffMs(10))
    }
}
