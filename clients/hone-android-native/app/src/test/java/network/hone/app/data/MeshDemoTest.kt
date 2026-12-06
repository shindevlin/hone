package network.hone.app.data

import network.hone.app.fw.Pb
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** Store review demo (spec 09 §24): replays to READY with everything from other people's radios replaced. */
class MeshDemoTest {
    private val lines = File("src/main/assets/${MeshDemo.ASSET}").readLines()
    private val d = MeshDemo(lines)
    private val orig = lines.drop(1).map { java.util.Base64.getDecoder().decode(org.json.JSONObject(it).getString("raw")) }

    @Test fun nothingOfOtherPeopleSurvives() {
        assertTrue(d.fixture)                                       // a real capture from our own radios is still needed
        val all = d.frames.joinToString("") { String(it.second, Charsets.ISO_8859_1) }
        for (s in listOf("Somebody", "Another Person", "house", "door code", "walking", "meet at", "!11223344", "!55667788",
                String(byteArrayOf(0x44, 0x33, 0x22, 0x11), Charsets.ISO_8859_1), String(byteArrayOf(0x88.toByte(), 0x77, 0x66, 0x55), Charsets.ISO_8859_1),
                String(byteArrayOf(1, 2, 3, 4, 5, 6), Charsets.ISO_8859_1)))
            assertFalse(s, all.contains(s))
        assertTrue(all.contains("Hone demo radio")); assertTrue(all.contains("Hone base"))   // ours stay
    }

    @Test fun replaysConsistently() {
        val l = MeshLink("demo", seed = 1)
        l.onConnected(0); l.onDrained(0)
        val recs = d.frames.map { (t, raw) -> l.tick(t); l.ingest(raw, t, null).record }
        assertEquals(MeshLink.State.READY, l.state)
        assertFalse(l.oldFirmware)                                                 // 2.7.15: id-0 statuses are heartbeats'
        val ni = recs[3].getJSONObject("node_info")
        val fake = ni.getLong("num")
        assertEquals("Node 1", ni.getJSONObject("user").getString("long_name"))
        assertEquals(MeshProto.nodeId(fake), ni.getJSONObject("user").getString("id"))     // derived id agrees
        val text = recs[8].getJSONObject("packet")
        assertEquals(MeshProto.nodeId(fake), text.getString("from"))
        assertEquals("hello mesh, meet at my place".length, text.getString("text").length)
        assertEquals(-80, text.getInt("rx_rssi"))                                         // signal kept
        // relay byte 0x88 came from the second person's radio: re-encoded from its fake number
        val fake2 = recs[4].getJSONObject("node_info").getLong("num")
        assertEquals("node", recs[8].getJSONObject("relayed_by").getString("by"))
        assertEquals(MeshProto.nodeId(fake2), recs[8].getJSONObject("relayed_by").getString("id"))
        // positions moved by one offset into the open Pacific; their spacing is kept
        val p1 = recs[3].getJSONObject("node_info").getJSONObject("position")
        val p2 = recs[10].getJSONObject("packet").getJSONObject("decoded")
        assertEquals(100_000_000L, p1.getLong("latitude_i")); assertEquals(-1_400_000_000L, p1.getLong("longitude_i"))
        assertEquals(100_000L, p2.getLong("latitude_i") - p1.getLong("latitude_i"))
        // traceroute from our radio names the other radio by its fake number
        val route = Pb.read(MeshProto.packet(Pb.read(d.frames[12].second)[2]!!.first() as ByteArray).payload!!)[1]!!.first() as ByteArray
        assertEquals(fake, (0 until 4).fold(0L) { a, k -> a or ((route[k].toLong() and 0xFF) shl (8 * k)) })
        // our own telemetry passes untouched
        assertTrue(d.frames[11].second.contentEquals(orig[11]))
    }
}
