package network.hone.app.data

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DeviceClockTest {
    private val H = 3_600_000L

    private fun run(samples: List<Pair<Long, Long>>, local: Boolean = false): JSONObject =
        samples.fold(null as JSONObject?) { s, (dev, rx) -> DeviceClock.Pure.update(s, dev, rx, local) }!!

    @Test fun lateFramesDoNotSkewTheEstimate() {
        // true offset +2 s; re-broadcast / replayed frames arrive 30 s and 10 min late
        val s = run(listOf(1_000L + 2_000 to 1_000L, 2_000L to 32_000L, 3_000L + 2_000 to 3_000L, 4_000L to 604_000L))
        assertEquals(2_000L, s.getLong("est"))
        assertEquals(2_000L, s.getLong("error_ms"))
    }

    @Test fun flipperLocalClockSplitsTimeZoneFromError() {
        // RTC on UTC-6 local time, 7 s fast
        val off = -6 * H + 7_000
        val s = run(listOf(100_000L + off to 100_000L, 200_000L + off to 200_000L, 300_000L + off to 300_000L), local = true)
        assertEquals(-360, s.getInt("tz_min"))
        assertEquals(7_000L, s.getLong("error_ms"))
    }

    @Test fun driftAppearsAfterAnHourAndAClockSetRestarts() {
        // gains 1 s per hour = 24 s/day
        val pts = (0..4).map { i -> val rx = i * H; (rx + i * 1_000L) to rx }
        val s = run(pts)
        assertEquals(24_000L, s.getLong("drift_ms_day"))
        val reset = DeviceClock.Pure.update(s, 5 * H + 120_000, 5 * H, false)   // set forward 2 min
        assertEquals(120_000L, reset.getLong("est"))
        assertNull(DeviceClock.Pure.summary(reset)["drift_ms_day"])
    }

    @Test fun deviceTimeReadsBackAsUtc() {
        val s = run(listOf(10_000L + 5_000 to 10_000L))
        assertEquals(10_000L, DeviceClock.Pure.toUtc(s, 15_000L))
        assertNull(DeviceClock.Pure.toUtc(null, 15_000L))
    }

    @Test fun announceCarriesTheFlipperRtc() {
        val line = javaClass.classLoader!!.getResource("flipper_frames.jsonl")!!.readText().lines()
            .first { it.contains("\"kind\":\"announce\"") }
        val hex = Regex("\"frame_hex\":\"([0-9a-f]+)\"").find(line)!!.groupValues[1]
        assertEquals(1_763_300_000L, FlipperFrames.parseAnnounce(FlipperSync.unhex(hex))!!.rtcUnix)
    }
}
