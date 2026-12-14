package network.hone.app.data

import org.bouncycastle.crypto.params.Ed25519PublicKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * HONE Flipper BLE frames, pure logic (no Android), so every format the firmware ever shipped is checked
 * by unit tests against the golden vectors in tests/vectors/ at the hone repo root (a copy of
 * hone-firmware tests/vectors/, also run through the node's /api/sensor/commit path, kept in sync by the firmware's scripts/hone_compat_gate.sh).
 *
 * Advert: manufacturer data (company 0xFFFF) = 'H' | kind | seq u8 | idx<<4 | total | up to 23 bytes.
 * Kinds: 'A' signed announce (v2 frame, type 8), 'C' legacy commit (107 B, firmware >= 1.x),
 * 'S' seq'd commit (144 B, firmware >= 2.3.0 with sync on), 'H' chain head (not relayed here).
 *
 * seq is 8 bits and restarts when the Flipper reboots, so (kind, address, seq) names a frame only for a
 * short while. The assembler forgets partial frames after [ttlMs] and finished ones after [doneMs], and
 * starts over when a fragment differs from the one it holds: older app versions kept them forever, so after
 * a reboot or a seq wrap they glued fragments of two different frames together (bad signature) or ignored
 * every new frame as "already done".
 */
object FlipperFrames {
    val GROUPS = FlipperSync.GROUPS
    val TYPES = FlipperSync.TYPES
    const val LEGACY_LEN = 107

    class Assembler(private val ttlMs: Long, private val doneMs: Long, private val maxKeys: Int = 512) {
        private class Partial(val t0: Long, val total: Int, val parts: HashMap<Int, ByteArray> = HashMap())
        private val partial = LinkedHashMap<String, Partial>()
        private val done = LinkedHashMap<String, Long>()

        /** Adds one fragment; returns the whole frame once every fragment of it is in, else null. */
        @Synchronized
        fun add(key: String, idx: Int, total: Int, data: ByteArray, now: Long): ByteArray? {
            if (total <= 0 || idx !in 0 until total) return null
            done[key]?.let { t -> if (now - t < doneMs) return null; done.remove(key) }
            var p = partial[key]
            if (p != null && (now - p.t0 > ttlMs || p.total != total || p.parts[idx]?.contentEquals(data) == false)) {
                partial.remove(key); p = null      // a different frame under the same (kind, address, seq)
            }
            if (p == null) { p = Partial(now, total); partial[key] = p }
            p.parts[idx] = data
            if (p.parts.size < total) { prune(now); return null }
            partial.remove(key)
            done[key] = now
            prune(now)
            return (0 until total).fold(ByteArray(0)) { a, i -> a + p.parts.getValue(i) }
        }

        /** The finished frame did not verify: let a clean copy of it complete. */
        @Synchronized
        fun reject(key: String) { done.remove(key); partial.remove(key) }

        /** Recently finished: the same frame repeating. */
        @Synchronized
        fun isDone(key: String, now: Long): Boolean = done[key]?.let { now - it < doneMs } ?: false

        private fun prune(now: Long) {
            partial.entries.removeAll { now - it.value.t0 > ttlMs }
            done.entries.removeAll { now - it.value >= doneMs }
            while (partial.size > maxKeys) partial.remove(partial.keys.first())
            while (done.size > maxKeys) done.remove(done.keys.first())
        }
    }

    fun verify(pubkey: ByteArray, msg: ByteArray, sig: ByteArray): Boolean = runCatching {
        Ed25519Signer().run {
            init(false, Ed25519PublicKeyParameters(pubkey, 0))
            update(msg, 0, msg.size)
            verifySignature(sig)
        }
    }.getOrDefault(false)

    data class Announce(
        val devId: ByteArray, val pubkey: ByteArray, val counter: Long, val caps: Int, val newest: Long,
        val battery: Int, val flags: Int, val owner: String, val sigOk: Boolean,
        /** The Flipper's own RTC (local time as unix seconds, signed in the frame header). */
        val rtcUnix: Long = 0,
    )

    /** Signed announce (v2 frame, type 8). null if it is not one; sigOk false if the signature fails. */
    fun parseAnnounce(f: ByteArray): Announce? {
        if (f.size < 32 + 64 || f[0] != 'H'.code.toByte() || f[1] != '2'.code.toByte()) return null
        val type = f[2].toInt() and 0xFF
        val blen = f[3].toInt() and 0xFF
        if (type != 8 || f.size != 32 + blen + 64 || blen < 56) return null
        val bb = ByteBuffer.wrap(f).order(ByteOrder.LITTLE_ENDIAN)
        val devId = f.copyOfRange(4, 12)
        val body = f.copyOfRange(32, 32 + blen)
        val pk = body.copyOfRange(0, 32)
        val b = ByteBuffer.wrap(body).order(ByteOrder.LITTLE_ENDIAN)
        val sigOk = verify(pk, f.copyOfRange(0, 32 + blen), f.copyOfRange(32 + blen, f.size)) &&
            devId.contentEquals(pk.copyOfRange(0, 8))
        return Announce(devId, pk, bb.getInt(12).toLong() and 0xFFFFFFFFL, b.getShort(32).toInt() and 0xFFFF,
            b.getInt(34).toLong() and 0xFFFFFFFFL, body[38].toInt() and 0xFF, body[39].toInt() and 0xFF,
            String(body.copyOfRange(40, 56), Charsets.UTF_8).trimEnd('\u0000').trim(), sigOk,
            bb.getInt(16).toLong() and 0xFFFFFFFFL)
    }

    data class Legacy(val devId: String, val group: Int, val count: Int, val hash: String, val sig: ByteArray) {
        val sensorId get() = "flipper-$devId-${GROUPS[group]}"
    }

    /** Legacy 'C' commit (107 B): devid8 | group | count u16 | batch_hash32 | sig64. All six groups. */
    fun parseLegacy(d: ByteArray): Legacy? {
        if (d.size != LEGACY_LEN) return null
        val group = d[8].toInt() and 0xFF
        if (group >= GROUPS.size) return null
        return Legacy(FlipperSync.hex(d.copyOfRange(0, 8)), group,
            (d[9].toInt() and 0xFF) or ((d[10].toInt() and 0xFF) shl 8), FlipperSync.hex(d.copyOfRange(11, 43)), d.copyOfRange(43, 107))
    }

    /** The chain's SENSOR_DATA_COMMIT signing message (hone-node tx.rs canonical_signing_message, locked format). */
    fun legacyMessage(c: Legacy, owner: String): String =
        FlipperSync.message(c.sensorId, owner, c.hash, c.count, TYPES[c.group], null, null)

    fun verifyLegacy(c: Legacy, pubkeyHex: String, owner: String): Boolean =
        runCatching { verify(FlipperSync.unhex(pubkeyHex), legacyMessage(c, owner).toByteArray(), c.sig) }.getOrDefault(false)

    fun verifySynced(c: FlipperSync.SCommit, pubkeyHex: String, owner: String): Boolean = runCatching {
        verify(FlipperSync.unhex(pubkeyHex),
            FlipperSync.message(c.sensorId, owner, c.hash, c.count, TYPES[c.group], c.seq, c.prevHead).toByteArray(), c.sig)
    }.getOrDefault(false)
}
