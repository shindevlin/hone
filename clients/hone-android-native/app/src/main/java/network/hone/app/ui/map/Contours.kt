package network.hone.app.ui.map

import kotlin.math.exp
import kotlin.math.max
import kotlin.math.min

/**
 * Contour rings for the glow map: a Gaussian density grid over weighted points, cut into
 * line segments at a few levels (marching squares). Pure Kotlin so it is tested on the JVM.
 * Coordinates are any flat x/y (the map uses Web Mercator pixels at the current zoom).
 */
object Contours {
    class Pt(val x: Double, val y: Double, val w: Double)
    /** One segment of the ring at [level] (0 = outermost). */
    class Seg(val level: Int, val x1: Double, val y1: Double, val x2: Double, val y2: Double)

    /** Levels as shares of the densest point; the same as the website. */
    val LEVELS = doubleArrayOf(0.12, 0.3, 0.55, 0.8)

    // ponytail: grid capped at 220 cells a side, so rings coarsen when data spans a huge area; fine for a glow.
    fun segments(pts: List<Pt>, bandwidth: Double, levels: DoubleArray = LEVELS, maxCells: Int = 220): List<Seg> {
        if (pts.isEmpty() || bandwidth <= 0) return emptyList()
        val pad = bandwidth * 4
        val minX = pts.minOf { it.x } - pad; val minY = pts.minOf { it.y } - pad
        val maxX = pts.maxOf { it.x } + pad; val maxY = pts.maxOf { it.y } + pad
        val cell = max(bandwidth / 3, max(maxX - minX, maxY - minY) / maxCells)
        val nx = ((maxX - minX) / cell).toInt() + 2; val ny = ((maxY - minY) / cell).toInt() + 2
        val g = DoubleArray(nx * ny)
        val r = (3 * bandwidth / cell).toInt() + 1; val s2 = 2 * bandwidth * bandwidth
        for (p in pts) {
            val cx = ((p.x - minX) / cell).toInt(); val cy = ((p.y - minY) / cell).toInt()
            for (j in max(0, cy - r)..min(ny - 1, cy + r)) for (i in max(0, cx - r)..min(nx - 1, cx + r)) {
                val dx = minX + i * cell - p.x; val dy = minY + j * cell - p.y
                g[j * nx + i] += p.w * exp(-(dx * dx + dy * dy) / s2)
            }
        }
        val top = g.max(); if (top <= 0) return emptyList()
        val out = ArrayList<Seg>()
        levels.forEachIndexed { li, f ->
            val t = f * top
            for (j in 0 until ny - 1) for (i in 0 until nx - 1) {
                val a = g[j * nx + i]; val b = g[j * nx + i + 1]; val c = g[(j + 1) * nx + i + 1]; val d = g[(j + 1) * nx + i]
                val idx = (if (a > t) 8 else 0) or (if (b > t) 4 else 0) or (if (c > t) 2 else 0) or (if (d > t) 1 else 0)
                if (idx == 0 || idx == 15) continue
                val x0 = minX + i * cell; val y0 = minY + j * cell
                fun lerp(v1: Double, v2: Double) = if (v1 == v2) 0.5 else (t - v1) / (v2 - v1)
                // Edge crossing points: top (a-b), right (b-c), bottom (d-c), left (a-d).
                val T = doubleArrayOf(x0 + lerp(a, b) * cell, y0)
                val R = doubleArrayOf(x0 + cell, y0 + lerp(b, c) * cell)
                val B = doubleArrayOf(x0 + lerp(d, c) * cell, y0 + cell)
                val L = doubleArrayOf(x0, y0 + lerp(a, d) * cell)
                fun seg(p: DoubleArray, q: DoubleArray) { out += Seg(li, p[0], p[1], q[0], q[1]) }
                when (idx) {
                    1, 14 -> seg(L, B); 2, 13 -> seg(B, R); 3, 12 -> seg(L, R); 4, 11 -> seg(T, R)
                    6, 9 -> seg(T, B); 7, 8 -> seg(L, T)
                    5 -> { seg(T, R); seg(L, B) }; 10 -> { seg(L, T); seg(B, R) } // saddles: two corners each
                }
            }
        }
        return out
    }
}
