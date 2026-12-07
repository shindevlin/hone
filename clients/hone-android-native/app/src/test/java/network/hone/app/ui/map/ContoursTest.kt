package network.hone.app.ui.map

import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.hypot

class ContoursTest {
    @Test fun one_point_gives_nested_rings_around_it() {
        val segs = Contours.segments(listOf(Contours.Pt(100.0, 100.0, 1.0)), bandwidth = 10.0)
        for (level in Contours.LEVELS.indices) {
            val r = segs.filter { it.level == level }.map { hypot(it.x1 - 100, it.y1 - 100) }
            assertTrue("level $level has segments", r.isNotEmpty())
            // Gaussian: density f at radius sqrt(-2 ln f) * bandwidth; rings are circles within a grid cell.
            val want = Math.sqrt(-2 * Math.log(Contours.LEVELS[level])) * 10
            assertTrue("level $level radius ${r.average()} ~ $want", r.all { Math.abs(it - want) < 2.0 })
        }
    }

    @Test fun nothing_in_nothing_out() {
        assertTrue(Contours.segments(emptyList(), 10.0).isEmpty())
    }
}
