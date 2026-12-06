package network.hone.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** Store review demo: the bundled session replays to READY with other people's names replaced. */
class MeshDemoTest {
    @Test fun bundledSessionReplaysWithNamesReplaced() {
        val d = MeshDemo(File("src/main/assets/${MeshDemo.ASSET}").readLines())
        assertTrue(d.fixture)                                       // a real capture from our own radios is still needed
        val all = d.frames.joinToString("") { String(it.second, Charsets.ISO_8859_1) }
        assertFalse(all.contains("Somebody Else")); assertFalse(all.contains("\u0002SE"))
        assertTrue(all.contains("Hone demo radio")); assertTrue(all.contains("Hone base"))   // ours stay
        assertTrue(all.contains("Node 1"))

        val l = MeshLink("demo", seed = 1)
        l.onConnected(0); l.onDrained(0)
        val recs = d.frames.map { (t, raw) -> l.tick(t); l.ingest(raw, t, null).record }
        assertEquals(MeshLink.State.READY, l.state)
        assertEquals("Node 1", recs[2].getJSONObject("node_info").getJSONObject("user").getString("long_name"))
        assertEquals("hello mesh", recs[6].getJSONObject("packet").getString("text"))
        assertEquals("Node 1", recs[7].getJSONObject("packet").getJSONObject("decoded").getString("long_name"))
    }
}
