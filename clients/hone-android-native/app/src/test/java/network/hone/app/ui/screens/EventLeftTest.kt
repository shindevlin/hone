package network.hone.app.ui.screens

import org.junit.Assert.assertEquals
import org.junit.Test

class EventLeftTest {
    @Test fun formats() {
        assertEquals("4h 0m", eventLeft(4 * 3_600_000L))
        assertEquals("3h 12m", eventLeft(3 * 3_600_000L + 11 * 60_000L + 1))
        assertEquals("1m", eventLeft(1))
        assertEquals("0m", eventLeft(-5))
    }
}
