package network.hone.app.data

import network.hone.app.fw.Pb
import org.json.JSONObject

/**
 * Store review demo (store plan section 7): replays a recorded radio session so a reviewer without a radio sees the
 * link work. Recordings come from our own radios only; every node that is not ours gets its names replaced
 * ("Node 1", "N1") before anything is shown. A demo never records to the chain.
 *
 * File format (jsonl): a header {"demo": 1, "ours": ["!a35c39e0", ...], "fixture": true|false}, then one
 * {"t_ms": offset from start, "raw": base64 FromRadio} per frame.
 */
class MeshDemo(lines: List<String>) {
    val fixture: Boolean
    private val ours = HashSet<Long>()
    /** (offset ms, FromRadio bytes with other people's names replaced), in order. */
    val frames: List<Pair<Long, ByteArray>>

    init {
        val head = JSONObject(lines.first())
        fixture = head.optBoolean("fixture", true)
        head.optJSONArray("ours")?.let { a -> for (i in 0 until a.length()) ours += a.getString(i).trimStart('!').toLong(16) }
        val raw = lines.drop(1).filter { it.isNotBlank() }.map { JSONObject(it) }
            .map { it.getLong("t_ms") to java.util.Base64.getDecoder().decode(it.getString("raw")) }
        raw.forEach { (_, b) -> runCatching { MeshProto.fromRadio(b) }.getOrNull()?.takeIf { it.variant == 3 }
            ?.let { f -> (Pb.read(f.body as ByteArray)[1]?.firstOrNull() as? Long)?.let { ours += it } } }
        val names = LinkedHashMap<Long, Int>()
        frames = raw.map { (t, b) -> t to anonymize(b, names) }
    }

    private fun alias(n: Long, names: MutableMap<Long, Int>) = names.getOrPut(n) { names.size + 1 }

    private fun renamed(user: ByteArray, k: Int) =
        MeshProto.strip(user, emptyList(), setOf(2, 3)) + Pb.W().bytes(2, "Node $k".toByteArray()).bytes(3, "N$k".toByteArray()).toBytes()

    /** Other people's long and short names in node_info frames and NODEINFO packets, replaced; the rest unchanged. */
    private fun anonymize(b: ByteArray, names: MutableMap<Long, Int>): ByteArray = runCatching {
        val f = MeshProto.fromRadio(b)
        when {
            f.variant == 4 -> {
                val n = Pb.read(f.body as ByteArray)[1]?.firstOrNull() as? Long ?: 0L
                if (n in ours) b else MeshProto.rewrite(b, listOf(4, 2)) { renamed(it, alias(n, names)) }
            }
            f.packet?.port == MeshProto.PORT_NODEINFO && f.packet!!.from !in ours ->
                MeshProto.rewrite(b, listOf(2, 4, 2)) { renamed(it, alias(f.packet!!.from, names)) }
            else -> b
        }
    }.getOrDefault(b)

    companion object {
        const val ASSET = "mesh-demo/session.jsonl"
    }
}
