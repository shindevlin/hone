package network.hone.app.storage

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.util.Base64

/** Pins the phone to tests/vectors/storage_proof.json, which the node's tests also check. */
class PhoneStorageTest {
    private val v = JSONObject(javaClass.classLoader!!.getResource("storage_proof.json")!!.readText())
    private val seg = Base64.getDecoder().decode(v.getString("segment_b64"))

    @Test fun rootAndPathsMatchTheNode() {
        assertEquals(v.getInt("chunks"), PhoneStorage.Pure.chunks(seg).size)
        assertArrayEquals(seg, PhoneStorage.Pure.chunks(seg).reduce { a, b -> a + b })
        assertEquals(v.getString("root"), PhoneStorage.Pure.root(seg))
        for (i in 0 until v.getInt("chunks")) {
            val want = v.getJSONArray("paths").getJSONArray(i)
            assertEquals((0 until want.length()).map { want.getString(it) }, PhoneStorage.Pure.path(seg, i))
        }
        assertNotEquals(v.getString("root"), PhoneStorage.Pure.root(seg.clone().also { it[5] = 0 }))
    }

    @Test fun signedMessageMatchesTheNode() {
        val i = v.getInt("index")
        val chunk = Base64.getEncoder().encodeToString(PhoneStorage.Pure.chunks(seg)[i])
        assertEquals(v.getString("chunk_b64"), chunk)
        assertEquals(v.getString("message"), PhoneStorage.Pure.message("hone", v.getString("node_id"), v.getLong("window"),
            v.getLong("cap_bytes"), v.getLong("segment"), i.toLong(), chunk, PhoneStorage.Pure.path(seg, i), listOf(v.getJSONObject("seen")), v.getLong("epoch")))
    }

    @Test fun capAndFreeSpaceAreRespected() {
        val cap = PhoneStorage.DEFAULT_GB * 1_000_000_000L
        assertEquals(10_000_000_000L, cap)
        assertTrue(PhoneStorage.Pure.fits(0, 250_000, cap, 50_000_000_000))
        assertFalse(PhoneStorage.Pure.fits(cap - 1, 250_000, cap, 50_000_000_000))
        assertFalse(PhoneStorage.Pure.fits(0, 250_000, cap, PhoneStorage.KEEP_FREE))
    }

    @Test fun spaceIsGivenBackWhenOverTheCapOrShortOfRoom() {
        val held = listOf("3" to 10L, "1" to 10L, "2" to 10L)
        val room = PhoneStorage.KEEP_FREE
        assertEquals(emptyList<String>(), PhoneStorage.Pure.evict(held, 30, room))
        assertEquals(listOf("1"), PhoneStorage.Pure.evict(held, 25, room))
        assertEquals(listOf("1", "2"), PhoneStorage.Pure.evict(held, 30, room - 11))
        assertEquals(listOf("1", "2", "3"), PhoneStorage.Pure.evict(held, 30, 0))
    }

    @Test fun aBadConnectionNoteIsDropped() {
        val node = v.getString("node_id"); val w = v.getLong("window")
        val good = v.getJSONObject("seen")
        fun with(k: String, x: Any) = JSONObject(good.toString()).put(k, x)
        assertNotNull(PhoneStorage.Pure.seen(good, node, w))
        for (bad in listOf(null, JSONObject(), with("sig", "zz"), with("tag", "A".repeat(96)), with("node", "x"), with("window", w + 1)))
            assertNull(PhoneStorage.Pure.seen(bad, node, w))
    }
}
