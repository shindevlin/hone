package network.hone.app.data

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Golden vectors for every Flipper frame format (tests/vectors/flipper_frames.jsonl at the hone repo root, a copy of
 * hone-firmware tests/vectors/, also read by the node test, checked identical by scripts/hone_compat_gate.sh). The app must accept every
 * format it has a vector for, through the same code HoneAnnounceScanner runs. With HONE_LIVE_VECTORS set (the
 * gate's live check), frames just captured from the real Flipper go through the same checks.
 */
class FlipperFramesTest {
    private data class V(val name: String, val kind: String, val pubkey: String, val owner: String, val frame: ByteArray,
                         val fragments: List<ByteArray>, val expect: Boolean)

    private fun str(line: String, key: String): String? = Regex("\"$key\":\"([^\"]*)\"").find(line)?.groupValues?.get(1)

    private fun load(text: String): List<V> = text.lines().filter { it.isNotBlank() }.map { l ->
        V(str(l, "name")!!, str(l, "kind")!!, str(l, "pubkey_hex")!!, str(l, "owner") ?: "", FlipperSync.unhex(str(l, "frame_hex")!!),
            Regex("\"fragments\":\\[([^\\]]*)\\]").find(l)?.groupValues?.get(1)?.split(",")?.map { FlipperSync.unhex(it.trim('"')) } ?: emptyList(),
            l.contains("\"expect\":true"))
    }

    private fun golden(): List<V> =
        load(javaClass.classLoader!!.getResource("flipper_frames.jsonl")!!.readText())

    /** What HoneAnnounceScanner decides for one whole frame. */
    private fun accepted(v: V): Boolean = when (v.kind) {
        "announce" -> FlipperFrames.parseAnnounce(v.frame)?.let { it.sigOk && FlipperSync.hex(it.pubkey) == v.pubkey } ?: false
        "commit_c" -> FlipperFrames.parseLegacy(v.frame)?.let { FlipperFrames.verifyLegacy(it, v.pubkey, v.owner) } ?: false
        "commit_s" -> FlipperSync.parseS(v.frame)?.let { FlipperFrames.verifySynced(it, v.pubkey, v.owner) } ?: false
        else -> error("unknown kind ${v.kind}")
    }

    private fun checkAll(vs: List<V>) {
        assertTrue("no vectors", vs.isNotEmpty())
        for (v in vs) {
            assertEquals("vector ${v.name}", v.expect, accepted(v))
            if (v.fragments.isNotEmpty()) {
                val a = FlipperFrames.Assembler(60_000, 25_000)
                var out: ByteArray? = null
                v.fragments.forEach { f -> out = a.add("k", (f[3].toInt() and 0xFF) shr 4, f[3].toInt() and 0x0F, f.copyOfRange(4, f.size), 1000) ?: out }
                assertArrayEquals("reassembly ${v.name}", v.frame, out)
            }
        }
    }

    @Test fun goldenVectors() {
        val vs = golden()
        checkAll(vs)
        // every format the firmware has shipped is covered
        for (k in listOf("announce", "commit_c", "commit_s")) assertTrue("no $k vector", vs.any { it.kind == k && it.expect })
        assertTrue("no captured vector", vs.any { it.fragments.isNotEmpty() })
        assertTrue("all six commit groups decode", (0..5).all { g -> FlipperFrames.GROUPS.size > g })
    }

    @Test fun liveVectors() {
        val p = System.getenv("HONE_LIVE_VECTORS") ?: return
        checkAll(load(File(p).readText()))
    }

    /** The field bug: after a Flipper reboot (seq restarts) or a seq wrap, old app versions glued fragments of two
     *  different frames together (bad signature) or skipped new frames as "already done". */
    @Test fun staleFragmentsNeverMix() {
        val commits = golden().filter { it.kind == "commit_c" && it.fragments.size == 5 && it.expect }
        assertTrue(commits.size >= 2)
        val (a, b) = commits[0] to commits[1]
        fun idx(f: ByteArray) = (f[3].toInt() and 0xFF) shr 4
        fun data(f: ByteArray) = f.copyOfRange(4, f.size)
        // 1. old frame left 4 of 5 fragments, a new frame reuses the seq: the stale ones expire
        var asm = FlipperFrames.Assembler(ttlMs = 60_000, doneMs = 16 * 60_000)
        a.fragments.take(4).forEach { assertNull(asm.add("C/addr/7", idx(it), 5, data(it), 0)) }
        var got: ByteArray? = null
        b.fragments.forEach { got = asm.add("C/addr/7", idx(it), 5, data(it), 120_000) ?: got }
        assertArrayEquals(b.frame, got)
        // 2. inside the window, a differing fragment for an index already held starts over
        asm = FlipperFrames.Assembler(ttlMs = 60_000, doneMs = 16 * 60_000)
        a.fragments.take(4).forEach { asm.add("C/addr/9", idx(it), 5, data(it), 0) }
        got = null
        b.fragments.forEach { got = asm.add("C/addr/9", idx(it), 5, data(it), 1_000) ?: got }
        assertArrayEquals(b.frame, got)
        // 3. a finished key is skipped while it repeats, then a new frame under it is taken again
        asm = FlipperFrames.Assembler(ttlMs = 60_000, doneMs = 30_000)
        got = null
        a.fragments.forEach { got = asm.add("C/addr/1", idx(it), 5, data(it), 0) ?: got }
        assertNotNull(got)
        assertNull(asm.add("C/addr/1", idx(b.fragments[0]), 5, data(b.fragments[0]), 10_000))
        got = null
        b.fragments.forEach { got = asm.add("C/addr/1", idx(it), 5, data(it), 40_000) ?: got }
        assertArrayEquals(b.frame, got)
        // 4. a frame that failed verification is rejected and can complete again at once
        asm.reject("C/addr/1")
        got = null
        a.fragments.forEach { got = asm.add("C/addr/1", idx(it), 5, data(it), 41_000) ?: got }
        assertArrayEquals(a.frame, got)
    }

    @Test fun mixedFrameIsRejectedNotTrusted() {
        val c = golden().filter { it.kind == "commit_c" && it.fragments.size == 5 && it.expect }
        val mixed = c[0].fragments.take(4).fold(ByteArray(0)) { x, f -> x + f.copyOfRange(4, f.size) } +
            c[1].fragments[4].copyOfRange(4, c[1].fragments[4].size)
        val v = c[0].copy(frame = mixed, fragments = emptyList(), expect = false)
        if (!mixed.contentEquals(c[0].frame)) assertEquals(false, accepted(v))
    }
}
