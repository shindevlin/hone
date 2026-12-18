package network.hone.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Josh, 5 Dec 2026: no reading without when it was taken, which device heard it, and where. */
class ObservationTest {
    private val dev = Observation.Device("3f5a20e4742c09a3", "Pixel 9 Pro XL", "ble")
    private val fix = Observation.Fix(30.1, -97.7, 8f, 3, "phone_gnss", "896d75d96ffffff")
    private val key = ByteArray(32) { it.toByte() }

    @Test(expected = Observation.Missing::class) fun refusedWithoutObservedAt() { Observation.build(0, dev, fix, fix, false, key) }
    @Test(expected = Observation.Missing::class) fun refusedWithoutDevice() { Observation.build(1L, null, fix, fix, false, key) }
    @Test(expected = Observation.Missing::class) fun refusedWithBlankTransport() {
        Observation.build(1L, dev.copy(transport = ""), fix, fix, false, key)
    }

    @Test fun awayReadingEncryptsTheFixAndRevealsAfter24h() {
        val (m, s) = Observation.build(1_000L, dev, fix, fix, atHome = false, key = key)
        assertEquals(1_000L, m["observed_at"])
        assertEquals("ble", (m["device"] as Map<*, *>)["transport"])
        assertEquals("896d75d96ffffff", m["cell"])
        assertEquals(1_000L + 24 * 3600_000L, m["reveal_after"])
        assertEquals(Observation.keyId(key), m["fix_key_id"])
        val plain = org.json.JSONObject(Observation.decrypt(key, m["fix_enc"] as String))
        assertEquals(30.1, plain.getDouble("lat"), 1e-9)
        assertEquals(s!!.revealAfterMs, m["reveal_after"])
        assertTrue(!(m["fix_enc"] as String).contains("30.1"))
    }

    @Test fun homeReadingIsNeverRevealed() {
        val (m, s) = Observation.build(1_000L, dev, fix, fix, atHome = true, key = key)
        assertNull(m["reveal_after"])
        assertNull(s!!.revealAfterMs)
    }

    @Test fun noFreshFixIsSaidPlainlyWithTheLastFix() {
        val (m, _) = Observation.build(1_000L, dev, null, fix.copy(ageS = 900), atHome = false, key = key)
        assertEquals(true, m["no_fix"])
        assertEquals(900L, m["last_fix_age_s"])
        assertTrue(m.containsKey("fix_enc"))
    }

    @Test fun noFixEverStillMakesAReading() {
        val (m, s) = Observation.build(1_000L, dev, null, null, atHome = false, key = key)
        assertEquals(true, m["no_fix"])
        assertTrue(m.containsKey("last_fix_age_s"))
        assertNull(s)
    }
}
