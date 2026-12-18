package network.hone.app.data

import network.hone.app.fw.Pb
import org.json.JSONObject

/**
 * Store review demo (store plan section 7): replays a recorded radio session so a reviewer without a radio sees the
 * link work. Recordings come from our own radios only, and a demo never records to the chain.
 *
 * Everything from other people's radios that could identify or say something about them is replaced (spec 09 §24):
 * node numbers (stable made-up numbers, with the derived "!xxxxxxxx" ids, relay and next-hop bytes re-encoded to
 * agree), long/short names, text (ports 1, 10, 11, 66), status (36) and beacon (37) messages, waypoint names and
 * descriptions, and positions (moved by one fixed offset into the open Pacific, so the map shape stays). Our own radios,
 * signal values, hops, timing and the port mix are kept.
 *
 * File format (jsonl): a header {"demo": 1, "ours": ["!a35c39e0", ...], "fixture": true|false}, then one
 * {"t_ms": offset from start, "raw": base64 FromRadio} per frame.
 */
class MeshDemo(lines: List<String>) {
    val fixture: Boolean
    private val ours = HashSet<Long>()
    private val fakes = LinkedHashMap<Long, Long>()
    private var shift: Pair<Long, Long>? = null
    /** (offset ms, FromRadio bytes with other people's details replaced), in order. A frame that cannot be decoded is
     *  dropped rather than shown as recorded. */
    val frames: List<Pair<Long, ByteArray>>

    init {
        val head = JSONObject(lines.first())
        fixture = head.optBoolean("fixture", true)
        head.optJSONArray("ours")?.let { a -> for (i in 0 until a.length()) ours += a.getString(i).trimStart('!').toLong(16) }
        val raw = lines.drop(1).filter { it.isNotBlank() }.map { JSONObject(it) }
            .map { it.getLong("t_ms") to java.util.Base64.getDecoder().decode(it.getString("raw")) }
        val decoded = raw.map { (_, b) -> runCatching { MeshProto.fromRadio(b) }.getOrNull() }
        decoded.forEach { f -> if (f?.variant == 3) (Pb.read(f.body as ByteArray)[1]?.firstOrNull() as? Long)?.let { ours += it } }
        // stable fakes in order of first appearance, so relay bytes can be resolved before any frame is rewritten
        decoded.forEach { f ->
            if (f?.variant == 4) (Pb.read(f.body as ByteArray)[1]?.firstOrNull() as? Long)?.let(::fake)
            f?.packet?.let { p -> fake(p.from); p.to?.let(::fake) }
        }
        frames = raw.map { (t, b) -> t to runCatching { anonymize(b) }.getOrNull() } .filter { it.second != null }.map { it.first to it.second!! }
    }

    private fun other(n: Long) = n != 0L && n != MeshProto.BROADCAST && n !in ours

    /** A stable made-up number for another person's radio: 0xde5a00kk, last byte unique and not one of ours. */
    private fun fake(n: Long): Long {
        if (!other(n)) return n
        return fakes.getOrPut(n) {
            val taken = (ours + fakes.values).map { it and 0xFF }.toSet()
            val k = (1L..255L).first { it !in taken }
            0xde5a0000L or (fakes.size.toLong() shl 8 and 0xFF00) or k
        }
    }

    /** relay_node / next_hop: one byte, mapped from the other radio it came from (first one with that byte). */
    private fun fakeByte(b: Long): Long {
        if (b == 0L || ours.any { (it and 0xFF) == b }) return b
        return fakes.entries.firstOrNull { (it.key and 0xFF) == b }?.value?.and(0xFF) ?: b
    }

    private fun placeholder(len: Int): ByteArray {
        val base = "Sample message from the demo. "
        return (base.repeat(len / base.length + 1)).take(len.coerceAtLeast(1)).toByteArray()
    }

    private fun signed32(v: Long) = v.toInt().toLong()
    private fun moved(lat: Long, lon: Long): Pair<Long, Long> {
        val s = shift ?: (targetLat - signed32(lat) to targetLon - signed32(lon)).also { shift = it }
        return ((signed32(lat) + s.first) and 0xFFFFFFFFL) to ((signed32(lon) + s.second) and 0xFFFFFFFFL)
    }

    /** Position-like message with latitude_i / longitude_i at [latF] / [lonF] (sfixed32), moved together. */
    private fun shiftPos(b: ByteArray, latF: Int = 1, lonF: Int = 2): ByteArray {
        val m = Pb.read(b)
        val lat = m[latF]?.firstOrNull() as? Long ?: return b
        val lon = m[lonF]?.firstOrNull() as? Long ?: return b
        val (nl, nn) = moved(lat, lon)
        return MeshProto.editFields(b) { f, _, v -> when (f) { latF -> nl; lonF -> nn; else -> v } }
    }

    private fun user(b: ByteArray, n: Long): ByteArray {
        val k = fakes.keys.indexOf(n) + 1
        return MeshProto.editFields(b) { f, _, v -> when (f) {
            1 -> MeshProto.nodeId(fake(n)).toByteArray()
            2 -> "Node $k".toByteArray(); 3 -> "N$k".toByteArray()
            4, 8 -> null                                     // mac address, public key: never shown
            else -> v
        } }
    }

    private fun anonymize(b: ByteArray): ByteArray {
        val f = MeshProto.fromRadio(b)
        return when (f.variant) {
            4 -> {
                val n = Pb.read(f.body as ByteArray)[1]?.firstOrNull() as? Long ?: 0L
                if (!other(n)) b else MeshProto.rewrite(b, listOf(4)) { ni -> MeshProto.editFields(ni) { fn, _, v -> when (fn) {
                    1 -> fake(n); 2 -> user(v as ByteArray, n); 3 -> shiftPos(v as ByteArray); else -> v
                } } }
            }
            2 -> MeshProto.rewrite(b, listOf(2)) { packet(it) }
            else -> b
        }
    }

    private fun packet(pk: ByteArray): ByteArray {
        val p = MeshProto.packet(pk)
        val fromOther = other(p.from)
        return MeshProto.editFields(pk) { f, _, v -> when (f) {
            1, 2 -> fake(v as Long)
            18, 19 -> fakeByte(v as Long)
            4 -> MeshProto.editFields(v as ByteArray) { df, _, dv -> when (df) {
                2 -> payload(p.port ?: 0, dv as ByteArray, fromOther, p.from)
                4, 5 -> fake(dv as Long)
                else -> dv
            } }
            else -> v
        } }
    }

    private fun ids(b: ByteArray, fields: Set<Int>): ByteArray = MeshProto.editFields(b) { f, wt, v ->
        when {
            f !in fields -> v
            wt == 2 -> idsPacked(v as ByteArray)               // packed fixed32 route lists
            else -> fake(v as Long)
        }
    }
    private fun idsPacked(b: ByteArray): ByteArray {
        val o = b.copyOf()
        for (i in 0 until b.size / 4) {
            var n = 0L; for (k in 0 until 4) n = n or ((b[i * 4 + k].toLong() and 0xFF) shl (8 * k))
            val r = fake(n); for (k in 0 until 4) o[i * 4 + k] = ((r ushr (8 * k)) and 0xFF).toByte()
        }
        return o
    }

    private fun payload(port: Int, pl: ByteArray, fromOther: Boolean, from: Long): ByteArray = when {
        port == 70 -> ids(pl, setOf(1, 3))                                                  // traceroute routes, any sender
        port == 71 -> MeshProto.editFields(ids(pl, setOf(1, 2))) { f, _, v ->              // neighbor lists, any sender
            if (f == 4) ids(v as ByteArray, setOf(1)) else v }
        !fromOther -> pl
        port in MeshProto.TEXT_PORTS -> placeholder(pl.size)
        port == MeshProto.PORT_NODEINFO -> user(pl, from)
        port == MeshProto.PORT_POSITION -> shiftPos(pl)
        port == 8 -> shiftPos(MeshProto.editFields(pl) { f, _, v -> when (f) {             // waypoint
            6 -> "Waypoint".toByteArray(); 7 -> placeholder((v as ByteArray).size); 5 -> fake(v as Long); else -> v } }, 2, 3)
        port == 36 || port == MeshProto.PORT_MESH_BEACON -> MeshProto.editFields(pl) { f, _, v ->
            if (f == 1) placeholder((v as ByteArray).size) else v }
        port == 73 -> shiftPos(MeshProto.editFields(pl) { f, _, v -> when (f) {             // map report
            1 -> "Node".toByteArray(); 2 -> "N".toByteArray(); else -> v } }, 9, 10)
        else -> pl
    }

    companion object {
        const val ASSET = "mesh-demo/session.jsonl"
        // 10.0 N, -140.0: open Pacific, no homes (constants: used while the init block runs)
        private const val targetLat = 100_000_000L
        private const val targetLon = -1_400_000_000L
    }
}
