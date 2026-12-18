package network.hone.app.data

import org.junit.Assert.assertEquals
import org.junit.Test

class SensorNodeSettingsTest {
    @Test fun `settings require explicit values and derive channel sensor id`() {
        val settings = SensorNodeSettings("test-chain", "test-owner", "http://127.0.0.1:4242", "phone-a")
        assertEquals("phone-a-test-owner-baro", settings.sensorId("baro"))
    }

    @Test(expected = IllegalArgumentException::class)
    fun `owner has no implicit default`() {
        SensorNodeSettings("test-chain", "", "http://127.0.0.1:4242", "phone-a")
    }

    @Test(expected = IllegalArgumentException::class)
    fun `node URL must be explicit and absolute`() {
        SensorNodeSettings("test-chain", "test-owner", "grouchly:4242", "phone-a")
    }

    @Test fun `raw sensor id depends on the signing owner`() {
        val a = SensorNodeSettings("hone", "josh", "http://127.0.0.1:4242", "moto-gpower").sensorId("accel")
        val b = SensorNodeSettings("hone", "shindevlin", "http://127.0.0.1:4242", "moto-gpower").sensorId("accel")
        assertEquals("moto-gpower-josh-accel", a)
        assertEquals("moto-gpower-shindevlin-accel", b)
        // an account@pubkey owner is hashed to a short stable tag
        val h = SensorNodeSettings.ownerTag("josh@" + "ab".repeat(32))
        assertEquals(8, h.length); assertEquals(h, SensorNodeSettings.ownerTag("josh@" + "ab".repeat(32)))
    }

    @Test fun `enrolled-to-other refusal is recognised`() {
        val body = "{\"error\":\"sensor 'moto-gpower-accel' is enrolled to 'josh', not 'shindevlin'\"}"
        assertEquals("josh", SensorNodeSettings.enrolledToOther(body))
        assertEquals(null, SensorNodeSettings.enrolledToOther("{\"error\":\"bad signature\"}"))
    }
}
