package network.hone.app.data

import network.hone.app.data.BoardRelay.Pure
import org.bouncycastle.crypto.params.Ed25519PrivateKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BoardRelayTest {
    private val key = Ed25519PrivateKeyParameters(java.security.SecureRandom())
    private val pub = key.generatePublicKey().encoded.joinToString("") { "%02x".format(it) }
    private fun sign(m: ByteArray) = Ed25519Signer().run { init(true, key); update(m, 0, m.size); generateSignature() }

    private fun reading(owner: String = "alice"): MeshProto.HoneReading {
        val batch = "{\"t\":1,\"v\":21.5}".toByteArray()
        val unsigned = MeshProto.HoneReading("alice/hone-mesh-1", owner, "sampled", 3, batch, null, 0)
        val msg = SensorWire.sensorDataCommit("hone", SensorReadingBatch(unsigned.sensorId, owner, unsigned.batchHash, 3, "sampled"))
        return MeshProto.HoneReading(unsigned.sensorId, owner, "sampled", 3, batch, sign(msg.toByteArray()), 0)
    }

    @Test fun onlyAReadingSignedByTheEnrolledKeyIsSubmitted() {
        val s = Pure.fromMesh(reading())!!
        assertEquals(Pure.Verdict.SUBMIT, Pure.verdict(s, BoardRelay.Key(pub, "alice")))
        assertEquals(Pure.Verdict.HOLD, Pure.verdict(s, null))                                     // no node answered
        assertEquals(Pure.Verdict.HOLD, Pure.verdict(s, BoardRelay.Key("", "")))                   // no key enrolled yet: kept
        assertEquals(Pure.Verdict.RECORD_ONLY, Pure.verdict(s, BoardRelay.Key(pub, "mallory")))    // enrolled to someone else
        val other = Ed25519PrivateKeyParameters(java.security.SecureRandom()).generatePublicKey().encoded.joinToString("") { "%02x".format(it) }
        assertEquals(Pure.Verdict.RECORD_ONLY, Pure.verdict(s, BoardRelay.Key(other, "alice")))     // wrong key
        assertEquals(Pure.Verdict.RECORD_ONLY, Pure.verdict(s.copy(count = 4), BoardRelay.Key(pub, "alice")))
        assertNull(Pure.fromMesh(MeshProto.HoneReading("x", "alice", "sampled", 1, ByteArray(1), null, 0)))  // unsigned
    }

    @Test fun bodyCarriesTheBoardSignatureUnchangedPlusTheStamp() {
        val s = Pure.fromMesh(reading())!!
        val stamp = JSONObject().put("payload", "{}").put("sig", "00")
        val b = JSONObject(Pure.body(s, "bob", stamp))
        assertEquals(s.sigHex, b.getString("signature"))
        assertEquals("alice", b.getString("owner"))
        assertEquals(s.batchHash, b.getString("batch_hash"))
        assertEquals(3L, b.getLong("reading_count"))
        assertEquals("bob", b.getString("gateway_account"))
        assertEquals("00", b.getJSONObject("heard_at").getString("sig"))
        val anon = JSONObject(Pure.body(s, null, null))                                            // phone without an account
        assertFalse(anon.has("gateway_account") || anon.has("heard_at"))
    }

    @Test fun ratePerBoard() {
        val r = Pure.Rate(limit = 2, windowMs = 1000)
        assertTrue(r.take("a", 0)); assertTrue(r.take("a", 10)); assertFalse(r.take("a", 20))
        assertTrue(r.take("b", 20))                                                                // another board is not slowed
        assertTrue(r.take("a", 1000))                                                              // window moved on
    }

    @Test fun aPhoneWithoutAnAccountStampsWithItsAnonymousKey() {
        val seed = ByteArray(32) { it.toByte() }
        val payload = linkedMapOf<String, Any?>("v" to 2, "kind" to "heard_at", "sensor_id" to "s", "batch_hash" to "h", "gw" to null)
        val e = HeardAt.envelope(payload, network.hone.app.telemetry.Telemetry.Signer("anon", seed))
        assertEquals("anon", e["key"])
        val p = e["payload"] as String
        assertFalse("\"gw\"" in p)
        val pub = Ed25519PrivateKeyParameters(seed, 0).generatePublicKey().encoded
        assertEquals(pub.joinToString("") { "%02x".format(it) }, e["pub"])
        assertTrue(FlipperFrames.verify(pub, p.toByteArray(), FlipperSync.unhex(e["sig"] as String)))
    }

    @Test fun oneRateConstant() {
        val r = Pure.Rate()
        repeat(BoardRelay.BOARD_RATE_LIMIT) { assertTrue(r.take("a", 0)) }
        assertFalse(r.take("a", 1))
        assertTrue(r.take("a", BoardRelay.BOARD_RATE_WINDOW_MS))
    }

    @Test fun aStampForAnotherRecordDoesNotRide() {
        val s = Pure.fromMesh(reading())!!
        fun st(sid: String, bh: String) = JSONObject().put("payload", JSONObject().put("sensor_id", sid).put("batch_hash", bh).toString())
        assertTrue(Pure.stampFits(st(s.sensorId, s.batchHash), s))
        assertFalse(Pure.stampFits(st(s.sensorId, "other"), s))
        assertFalse(Pure.stampFits(st("other", s.batchHash), s))
        assertFalse(Pure.stampFits(JSONObject().put("payload", "not json"), s))
        assertFalse(Pure.stampFits(null, s))
    }
}
