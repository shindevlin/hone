package network.hone.app.ui.map

import android.content.Context
import android.os.PowerManager
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import org.json.JSONArray
import org.json.JSONObject
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.camera.CameraUpdateFactory
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.maps.MapLibreMap
import org.maplibre.android.maps.Style
import org.maplibre.android.style.expressions.Expression
import org.maplibre.android.style.expressions.Expression.get
import org.maplibre.android.style.expressions.Expression.interpolate
import org.maplibre.android.style.expressions.Expression.literal
import org.maplibre.android.style.expressions.Expression.product
import org.maplibre.android.style.expressions.Expression.stop
import org.maplibre.android.style.expressions.Expression.zoom
import org.maplibre.android.style.layers.BackgroundLayer
import org.maplibre.android.style.layers.FillExtrusionLayer
import org.maplibre.android.style.layers.FillLayer
import org.maplibre.android.style.layers.HeatmapLayer
import org.maplibre.android.style.layers.LineLayer
import org.maplibre.android.style.layers.Property
import org.maplibre.android.style.layers.PropertyFactory as P
import org.maplibre.android.style.layers.SymbolLayer
import org.maplibre.android.style.sources.GeoJsonSource
import kotlin.math.PI
import kotlin.math.floor
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.sqrt
import kotlin.math.tan

/**
 * Hone glow map, the same look as the website (website/js/glow-map.js): a dark base map tilted
 * about 45 degrees, activity as a soft teal glow, contour rings on the glow, glowing borders per
 * area in its own colour, upright full-size labels, the busiest areas raised with a lit top rim.
 * Flat, without raised areas, in battery saver.
 */
class GlowMap(private val style: Style, private val saver: Boolean) {
    /** ring: the area's corners as (lat, lng), as Cells.boundary gives them. */
    data class Item(val lat: Double, val lng: Double, val value: Double, val color: String = TEAL,
                    val ring: List<Pair<Double, Double>>? = null, val label: String? = null)

    private var pts: List<Contours.Pt> = emptyList()
    private var latLngW: List<Triple<Double, Double, Double>> = emptyList()
    private var ringsZoom = -1

    init {
        darken(style)
        for (id in listOf(PTS, AREAS, RINGS, TOP, RIM)) style.addSource(GeoJsonSource(id, EMPTY))
        style.addLayer(HeatmapLayer("glow-heat", PTS).withProperties(
            P.heatmapWeight(get("w")),
            P.heatmapIntensity(interpolate(Expression.linear(), zoom(), stop(2, 1.4), stop(10, 2.2))),
            P.heatmapRadius(interpolate(Expression.linear(), zoom(), *RADIUS.map { stop(it.first, it.second) }.toTypedArray())),
            P.heatmapOpacity(0.9f),
            P.heatmapColor(interpolate(Expression.linear(), Expression.heatmapDensity(),
                stop(0, Expression.rgba(14, 20, 32, 0)), stop(0.12, Expression.rgba(20, 70, 70, 0.35)),
                stop(0.35, Expression.rgba(32, 140, 118, 0.6)), stop(0.65, Expression.color(android.graphics.Color.parseColor(TEAL))),
                stop(0.9, Expression.color(android.graphics.Color.parseColor("#A8F5DA"))),
                stop(1, Expression.color(android.graphics.Color.parseColor("#F2FFF9"))))),
        ))
        style.addLayer(FillLayer("glow-fill", AREAS).withProperties(P.fillColor(get("color")), P.fillOpacity(0.06f)))
        style.addLayer(LineLayer("glow-border-glow", AREAS).withProperties(
            P.lineColor(get("color")), P.lineWidth(7f), P.lineBlur(6f), P.lineOpacity(0.55f)))
        style.addLayer(LineLayer("glow-border", AREAS).withProperties(P.lineColor(get("color")), P.lineWidth(1.1f), P.lineOpacity(0.95f)))
        style.addLayer(LineLayer("glow-ring-glow", RINGS).withProperties(
            P.lineColor(TEAL), P.lineWidth(4f), P.lineBlur(3f),
            P.lineOpacity(Expression.sum(literal(0.15), product(literal(0.1), get("level"))))))
        style.addLayer(LineLayer("glow-ring", RINGS).withProperties(
            P.lineColor(interpolate(Expression.linear(), get("level"),
                stop(0, Expression.color(android.graphics.Color.parseColor("#2A9C80"))),
                stop(3, Expression.color(android.graphics.Color.parseColor("#D8FFF0"))))),
            P.lineWidth(0.9f), P.lineOpacity(0.9f)))
        style.addLayer(FillExtrusionLayer("glow-raised", TOP).withProperties(
            P.fillExtrusionColor(get("color")), P.fillExtrusionOpacity(0.55f),
            P.fillExtrusionHeight(get("h")), P.fillExtrusionVerticalGradient(true),
            P.visibility(if (saver) Property.NONE else Property.VISIBLE)))
        style.addLayer(FillExtrusionLayer("glow-rim", RIM).withProperties(
            P.fillExtrusionColor("#E9FFF7"), P.fillExtrusionOpacity(0.9f),
            P.fillExtrusionBase(product(get("h"), literal(0.965))), P.fillExtrusionHeight(get("h")),
            P.visibility(if (saver) Property.NONE else Property.VISIBLE)))
    }

    fun setData(map: MapLibreMap, items: List<Item>) {
        if (!style.isFullyLoaded) return // the map moved on to a newer style; that one has its own GlowMap
        val max = maxOf(1.0, items.maxOfOrNull { it.value } ?: 1.0)
        latLngW = items.filter { it.value > 0 }.map { Triple(it.lat, it.lng, sqrt(it.value / max)) }
        source(PTS).setGeoJson(fc(latLngW.map { (la, lo, w) -> feature(JSONObject().put("w", w), point(la, lo)) }))
        val withRing = items.filter { (it.ring?.size ?: 0) > 2 }
        source(AREAS).setGeoJson(fc(withRing.map { feature(JSONObject().put("color", it.color), polygon(it.ring!!)) }))
        val top = withRing.sortedByDescending { it.value }.take(RAISED)
        // Height in proportion to the area's own width, so it rises "slightly" at every zoom and cell size.
        val h = { i: Item ->
            val r = i.ring!!
            val w = maxOf((r.maxOf { it.second } - r.minOf { it.second }) * 111320 * kotlin.math.cos(Math.toRadians(i.lat)),
                (r.maxOf { it.first } - r.minOf { it.first }) * 110540)
            w * (0.25 + 0.75 * sqrt(i.value / max))
        }
        source(TOP).setGeoJson(fc(top.map { feature(JSONObject().put("color", it.color).put("h", h(it)), polygon(it.ring!!)) }))
        source(RIM).setGeoJson(fc(top.map { feature(JSONObject().put("h", h(it)), polygon(it.ring!!, shrink(it.ring, 0.93))) }))
        ringsZoom = -1; onCamera(map)
    }

    /** Rings depend on zoom (their width matches the glow's), so redraw when the whole zoom level changes. */
    fun onCamera(map: MapLibreMap) {
        val z = floor(map.cameraPosition.zoom).toInt().coerceAtLeast(0)
        if (z == ringsZoom || !style.isFullyLoaded) return
        ringsZoom = z
        val world = 512.0 * 2.0.pow(z)
        pts = latLngW.map { (la, lo, w) -> Contours.Pt((lo + 180) / 360 * world, mercY(la) * world, w) }
        val segs = Contours.segments(pts, radiusAt(z.toDouble()) / 2.2)
        source(RINGS).setGeoJson(fc(segs.map { s ->
            feature(JSONObject().put("level", s.level), JSONObject().put("type", "LineString").put("coordinates", JSONArray()
                .put(JSONArray().put(s.x1 / world * 360 - 180).put(latOf(s.y1 / world)))
                .put(JSONArray().put(s.x2 / world * 360 - 180).put(latOf(s.y2 / world)))))
        }))
    }

    private fun source(id: String) = style.getSourceAs<GeoJsonSource>(id)!!

    companion object {
        const val TEAL = "#36D3A0"
        const val BASE = "#0E1420"
        const val STYLE = "https://tiles.openfreemap.org/styles/dark"
        private const val PTS = "glow-pts"; private const val AREAS = "glow-areas"; private const val RINGS = "glow-rings"
        private const val TOP = "glow-top"; private const val RIM = "glow-rim"
        private const val RAISED = 3
        private const val EMPTY = """{"type":"FeatureCollection","features":[]}"""
        private val RADIUS = listOf(2.0 to 22.0, 5.0 to 48.0, 7.0 to 72.0, 10.0 to 110.0, 13.0 to 160.0)

        fun radiusAt(z: Double): Double {
            if (z <= RADIUS.first().first) return RADIUS.first().second
            for (i in 1 until RADIUS.size) {
                val (z1, r1) = RADIUS[i]; val (z0, r0) = RADIUS[i - 1]
                if (z <= z1) return r0 + (r1 - r0) * (z - z0) / (z1 - z0)
            }
            return RADIUS.last().second
        }

        /** Battery saver keeps the map flat and drops the raised areas. */
        fun isSaver(ctx: Context) = (ctx.getSystemService(Context.POWER_SERVICE) as PowerManager).isPowerSaveMode

        fun setTilt(map: MapLibreMap, on: Boolean, animate: Boolean) {
            val cam = CameraUpdateFactory.newCameraPosition(CameraPosition.Builder(map.cameraPosition).tilt(if (on) 45.0 else 0.0).build())
            if (animate) map.animateCamera(cam, 600) else map.moveCamera(cam)
        }

        /** Dim the base map into Hone's dark blue so the glow carries the picture. */
        private fun darken(style: Style) {
            for (l in style.layers) runCatching {
                when (l) {
                    is BackgroundLayer -> l.setProperties(P.backgroundColor(BASE))
                    is FillLayer -> if (Regex("water|ocean").containsMatchIn(l.id)) l.setProperties(P.fillColor("#0A0F19")) else l.setProperties(P.fillOpacity(0.35f))
                    is LineLayer -> l.setProperties(P.lineOpacity(if (Regex("boundary|admin").containsMatchIn(l.id)) 0.45f else 0.22f))
                    is SymbolLayer -> l.setProperties(P.textColor("#8A96A8"), P.textHaloColor(BASE), P.textOpacity(0.75f), P.iconOpacity(0.4f))
                }
            }
        }

        private fun mercY(lat: Double) = (1 - ln(tan(PI / 4 + lat * PI / 360)) / PI) / 2
        private fun latOf(y: Double) = Math.toDegrees(2 * kotlin.math.atan(kotlin.math.exp((1 - 2 * y) * PI)) - PI / 2)
        private fun fc(fs: List<JSONObject>) = JSONObject().put("type", "FeatureCollection").put("features", JSONArray(fs)).toString()
        private fun feature(props: JSONObject, geom: JSONObject) = JSONObject().put("type", "Feature").put("properties", props).put("geometry", geom)
        private fun point(lat: Double, lng: Double) = JSONObject().put("type", "Point").put("coordinates", JSONArray().put(lng).put(lat))
        private fun ringJson(r: List<Pair<Double, Double>>, reverse: Boolean = false) = JSONArray().apply {
            val rr = if (reverse) r.reversed() else r
            (rr + rr.first()).forEach { (la, lo) -> put(JSONArray().put(lo).put(la)) }
        }
        private fun polygon(outer: List<Pair<Double, Double>>, hole: List<Pair<Double, Double>>? = null) =
            JSONObject().put("type", "Polygon").put("coordinates", JSONArray().put(ringJson(outer)).apply { if (hole != null) put(ringJson(hole, true)) })
        private fun shrink(r: List<Pair<Double, Double>>, k: Double): List<Pair<Double, Double>> {
            val cy = r.sumOf { it.first } / r.size; val cx = r.sumOf { it.second } / r.size
            return r.map { (la, lo) -> (cy + (la - cy) * k) to (cx + (lo - cx) * k) }
        }
    }
}

/**
 * Tilt button and floating labels over a glow map. Labels are plain views, so they stay upright,
 * face the viewer and keep full size when the map is tilted; biggest first, overlaps skipped.
 */
@Composable
fun GlowOverlay(map: MapLibreMap?, glow: GlowMap?, labels: List<GlowMap.Item>, saver: Boolean, modifier: Modifier = Modifier,
                buttonTop: androidx.compose.ui.unit.Dp = 12.dp) {
    val ctx = LocalContext.current
    var tick by remember { mutableIntStateOf(0) }
    var tilted by remember { mutableStateOf(!saver) }
    DisposableEffect(map) {
        if (map == null) return@DisposableEffect onDispose {}
        val move = MapLibreMap.OnCameraMoveListener { tick++ }
        val idle = MapLibreMap.OnCameraIdleListener { tick++; glow?.onCamera(map); tilted = map.cameraPosition.tilt > 10 }
        map.addOnCameraMoveListener(move); map.addOnCameraIdleListener(idle)
        onDispose { map.removeOnCameraMoveListener(move); map.removeOnCameraIdleListener(idle) }
    }
    var w by remember { mutableIntStateOf(0) }; var h by remember { mutableIntStateOf(0) }
    Box(modifier.onSizeChanged { w = it.width; h = it.height }) {
        if (map != null) {
            androidx.compose.runtime.key(tick) {
            val density = ctx.resources.displayMetrics.density
            val taken = ArrayList<Triple<Float, Float, Float>>()
            for (it in labels.filter { !it.label.isNullOrEmpty() }.sortedByDescending { it.value }) {
                if (taken.size >= 5) break
                val p = map.projection.toScreenLocation(LatLng(it.lat, it.lng))
                if (p.x < 0 || p.y < 0 || p.x > w || p.y > h) continue
                val lw = (7.2f * it.label!!.length + 20) * density
                if (taken.any { t -> kotlin.math.abs(t.first - p.x) < (t.third + lw) / 2 + 6 * density && kotlin.math.abs(t.second - p.y) < 32 * density }) continue
                taken += Triple(p.x, p.y, lw)
                val c = Color(android.graphics.Color.parseColor(it.color))
                Text(it.label, Modifier.offset { IntOffset((p.x - lw / 2).toInt(), (p.y - 36 * density).toInt()) }
                    .shadow(10.dp, RoundedCornerShape(50), ambientColor = c, spotColor = c)
                    .background(Color(0xC70E1420), RoundedCornerShape(50)).border(1.dp, c, RoundedCornerShape(50))
                    .padding(horizontal = 8.dp, vertical = 4.dp),
                    color = Color(0xFFEFFFF8), style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, maxLines = 1)
            }
            }
            Text(if (tilted) "Lay flat" else "Tilt",
                Modifier.align(Alignment.TopEnd).padding(top = buttonTop, end = 12.dp)
                    .background(Color(0xE6141C2B), RoundedCornerShape(50)).border(1.dp, Color(0x8836D3A0), RoundedCornerShape(50))
                    .clickable { tilted = !tilted; GlowMap.setTilt(map, tilted, animate = !saver) }
                    .padding(horizontal = 14.dp, vertical = 8.dp),
                color = Color(0xFFEFFFF8), style = MaterialTheme.typography.labelLarge)
        }
    }
}
