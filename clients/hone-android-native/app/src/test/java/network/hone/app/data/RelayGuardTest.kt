package network.hone.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RelayGuardTest {
    private var t = 0L
    private val clock = { t }

    @Test fun unknownDeviceBacksOffAndIsNotHammered() {
        val k = RelayGuard.KeyCache(clock)
        assertTrue(k.due("d"))
        k.missing("d", offline = false)                // chain does not know it
        assertFalse(k.due("d"))
        t += 600_000; assertTrue(k.due("d"))
        k.missing("d", offline = false)                // second miss: 20 min
        t += 600_000; assertFalse(k.due("d"))
        t += 600_000; assertTrue(k.due("d"))
        repeat(20) { k.missing("d", offline = false) } // capped at 6 h
        t += RelayGuard.KEY_TTL_MS; assertTrue(k.due("d"))
    }

    @Test fun offlineOnlyWaitsBrieflyAndFoundKeysExpire() {
        val k = RelayGuard.KeyCache(clock)
        k.missing("d", offline = true)
        assertFalse(k.due("d")); t += RelayGuard.OFFLINE_RETRY_MS; assertTrue(k.due("d"))
        k.found("d", "pk", "josh")
        assertEquals("pk" to "josh", k.get("d")); assertFalse(k.due("d"))
        t += RelayGuard.KEY_TTL_MS
        assertNull(k.get("d")); assertTrue(k.due("d"))
    }

    @Test fun capPerDeviceThenTotalOldestFirst() {
        val l = mutableListOf("a1", "a2", "a3", "b1", "b2")
        assertEquals(1, RelayGuard.cap(l, { it.take(1) }, perDevice = 2, total = 10))
        assertEquals(listOf("a2", "a3", "b1", "b2"), l)
        assertEquals(1, RelayGuard.cap(l, { it.take(1) }, perDevice = 2, total = 3))
        assertEquals(listOf("a3", "b1", "b2"), l)
    }

    @Test fun ownAndVerifiedAreNeverCappedOnlyUnknownThirdParty() {
        // "m" = mine, "v" = key verified on chain, "x"/"y" = unknown sensors (could be made-up ids on the mesh)
        val l = mutableListOf("m1", "x1", "m2", "x2", "x3", "v1", "y1", "v2", "m3")
        val dropped = RelayGuard.capUnprotected(l, { it.take(1) }, { it[0] in "mv" }, perDevice = 2, total = 2)
        assertEquals(2, dropped)
        assertEquals(listOf("m1", "m2", "x3", "v1", "y1", "v2", "m3"), l)
    }

    @Test fun forgetMakesALookupDueAgain() {
        val k = RelayGuard.KeyCache(clock)
        repeat(5) { k.missing("flipper-ab-subghz", offline = false) }
        k.missing("flipper-cd-subghz", offline = false)
        k.forget("flipper-ab-")
        assertTrue(k.due("flipper-ab-subghz")); assertFalse(k.due("flipper-cd-subghz"))
    }
}
