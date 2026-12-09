package network.hone.app.sound

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MicSyncTest {
    @Test fun newerChangeWins() = assertTrue(MicSync.applies(2_000, 1_000, 2_000))
    @Test fun olderOrSameChangeIsIgnored() {
        assertFalse(MicSync.applies(1_000, 1_000, 5_000))   // our own change echoed back
        assertFalse(MicSync.applies(900, 1_000, 5_000))
    }
    @Test fun clockFarAheadIsRefused() = assertFalse(MicSync.applies(5_000 + 61_000, 0, 5_000))
}
