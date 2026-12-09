package network.hone.app.ui.screens

import org.junit.Assert.assertEquals
import org.junit.Test

class EventLeftTest {
    @Test fun roundsUpToWholeMinutes() {
        assertEquals(240L, eventLeftMinutes(4 * 3_600_000L))
        assertEquals(192L, eventLeftMinutes(3 * 3_600_000L + 11 * 60_000L + 1))
        assertEquals(1L, eventLeftMinutes(1))
        assertEquals(0L, eventLeftMinutes(-5))
    }
}
