package network.hone.app.telemetry

import org.junit.Assert.assertEquals
import org.junit.Test

class CoverageMergeTest {
    @Test fun `two rows in one cell and window merge by the rule`() {
        val a = mapOf("wifi.ap_count" to 5L, "wifi.scans" to 3L, "wifi.rssi_p50" to -70L, "wifi.rssi_max" to -50L,
            "ble.crowd" to 2L, "loc.samples" to 1L, "env.pressure_pa" to 100000L, "wifi.fp:aa" to 1L)
        val b = mapOf("wifi.ap_count" to 9L, "wifi.scans" to 10L, "wifi.rssi_p50" to -60L, "wifi.rssi_max" to -45L,
            "ble.crowd" to 1L, "loc.samples" to 4L, "env.pressure_pa" to 100100L, "wifi.fp:bb" to 1L)
        val m = CoverageSubmitter.mergeMetrics(listOf(a, b))
        assertEquals(9L, m["wifi.ap_count"]); assertEquals(13L, m["wifi.scans"]); assertEquals(5L, m["loc.samples"])
        assertEquals(-45L, m["wifi.rssi_max"]); assertEquals(2L, m["ble.crowd"])
        assertEquals(-60L, m["wifi.rssi_p50"]); assertEquals(100100L, m["env.pressure_pa"])   // row with most samples
        assertEquals(1L, m["wifi.fp:aa"]); assertEquals(1L, m["wifi.fp:bb"])
    }

    @Test fun `rows in different cells or windows stay separate groups`() {
        val rows = listOf(("c1" to 1L) to "a", ("c1" to 2L) to "b", ("c2" to 1L) to "c", ("c1" to 1L) to "d")
        val g = rows.groupBy({ it.first }, { it.second })
        assertEquals(3, g.size); assertEquals(listOf("a", "d"), g["c1" to 1L])
    }
}
