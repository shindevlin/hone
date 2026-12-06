package network.hone.app.data

import network.hone.app.fw.Pb
import org.bouncycastle.crypto.params.Ed25519PrivateKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.security.SecureRandom

/** Spec 05 §5 sending and acks, §6 admin edits, and hone-radio boards (spec 03, HoneMsg on port 256). */
class MeshSendTest {
    private val own = 0xa35c39e0L
    private val peer = 0x1ba689b0L
    private fun fr(variant: Int, body: ByteArray) = Pb.W().bytes(variant, body).toBytes()
    private fun complete(n: Long) = Pb.W().uAlways(7, n).toBytes()
    private fun cfg(section: Int, body: ByteArray) = fr(5, Pb.W().bytes(section, body).toBytes())

    /** A link through both stages; [stage1] adds frames to the config download. Hone-radio boards send everything there. */
    private fun ready(stage1: List<ByteArray> = emptyList()): MeshLink {
        val l = MeshLink("ble", seed = 7)
        l.onConnected(0); l.onDrained(0)
        l.ingest(fr(3, Pb.W().u(1, own).toBytes()), 0, null)
        stage1.forEach { l.ingest(it, 0, null) }
        l.ingest(complete(69420), 0, null)
        l.tick(300)
        l.ingest(complete(69421), 300, null)
        assertEquals(MeshLink.State.READY, l.state)
        return l
    }

    private fun out(s: MeshLink.Act.Send) = MeshProto.packet(Pb.read(s.bytes)[1]!!.first() as ByteArray)
    private fun reply(requestId: Long, port: Int, payload: ByteArray, from: Long = peer) =
        fr(2, Pb.W().fx32(1, from).fx32(2, own).msg(4, Pb.W().u(1, port.toLong()).bytes(2, payload).fx32(6, requestId)).toBytes())
    private fun routing(requestId: Long, err: Long, from: Long = peer) = reply(requestId, 5, Pb.W().uAlways(3, err).toBytes(), from)
    private fun done(a: List<MeshLink.Act>) = a.filterIsInstance<MeshLink.Act.Done>()

    @Test fun packetLayoutAndLimits() {
        val b = MeshProto.meshPacket(peer, 1, "hi".toByteArray(), id = 0x1234, hopLimit = 3, wantAck = true)
        val p = out(MeshLink.Act.Send(b, ""))
        assertEquals(0L, p.from); assertEquals(peer, p.to); assertEquals(0x1234L, p.id); assertEquals(3L, p.hopLimit)
        assertEquals(1, p.port); assertArrayEquals("hi".toByteArray(), p.payload)
        assertEquals(1L, p.m[10]!!.first())
        assertTrue(runCatching { MeshProto.meshPacket(peer, 1, ByteArray(234), 1, 3) }.isFailure)
    }

    @Test fun nothingSendsBeforeReady() {
        val l = MeshLink("ble", 1)
        assertNull(l.sendText(peer, "x", 0)); assertNull(l.setTime(1, 0))
    }

    @Test fun ackErrorRefusedAndTimeout() {
        val l = ready(listOf(cfg(MeshProto.CFG_LORA, Pb.W().u(8, 5).toBytes())))
        assertEquals(5L, l.hopLimit)
        val a = l.sendText(peer, "hello", 1_000)!!
        assertEquals(5L, out(a).hopLimit)
        assertEquals(listOf("acked"), done(l.ingest(routing(out(a).id!!, 0), 1_500, null).acts).map { it.result })

        val b = l.sendText(peer, "again", 2_000)!!
        assertEquals("MAX_RETRANSMIT", done(l.ingest(routing(out(b).id!!, 5, from = own), 2_500, null).acts).single().result)

        val c = l.sendText(peer, "q", 3_000)!!
        val q = fr(11, Pb.W().uAlways(1, 1).u(4, out(c).id!!).toBytes())   // res 1: refused at once
        assertEquals("refused 1", done(l.ingest(q, 3_001, null).acts).single().result)

        val d = l.sendText(peer, "lost", 4_000)!!
        assertTrue(done(l.tick(33_999)).isEmpty())
        assertEquals(out(d).id, done(l.tick(34_000)).single().id)                                   // no phone retry
        assertTrue(done(l.tick(99_000)).isEmpty())

        assertTrue(done(l.tick(100_000)).isEmpty())
        val bc = l.sendText(MeshProto.BROADCAST, "all", 100_000)!!
        assertFalse(out(bc).m.containsKey(10)); assertTrue(done(l.tick(200_000)).isEmpty())     // broadcast: no ack tracked
    }

    @Test fun requestsAskForResponses() {
        val l = ready()
        val pos = out(l.requestPosition(peer, 0)!!)
        assertEquals(3, pos.port); assertEquals(10L, pos.m[11]!!.first()); assertEquals(1L, pos.data!![3]!!.first())
        assertEquals("answered", done(l.ingest(reply(pos.id!!, 3, byteArrayOf(0x0d, 1, 0, 0, 0)), 10, null).acts).single().result)
        val tr = out(l.traceroute(peer, 0)!!)
        assertEquals(70, tr.port); assertNull(tr.payload)
        assertEquals("NO_RESPONSE", done(l.ingest(routing(tr.id!!, 8), 10, null).acts).single().result)
        assertEquals(4, out(l.requestNodeInfo(peer, 0)!!).port)
    }

    @Test fun editTransactionPasskeyAndManaged() {
        val lora = Pb.W().u(2, 3).u(7, 1).u(8, 3).bytes(14, "keep".toByteArray()).toBytes()
        val l = ready(listOf(cfg(MeshProto.CFG_LORA, lora), fr(10, Pb.W().u(1, 0).bytes(2, byteArrayOf(9)).toBytes())))
        assertTrue(l.settings.containsKey("config:6")); assertTrue(l.settings.containsKey("channel:0"))

        // the get_owner reply carries the session passkey and our User
        val key = byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8)
        l.ingest(reply(1, MeshProto.PORT_ADMIN, Pb.W().bytes(4, byteArrayOf(0x12, 1, 0x41)).bytes(101, key).toBytes(), from = own), 0, null)

        val change = l.loraChange(region = 3)!!
        val newLora = Pb.read(Pb.read(Pb.read(change)[34]!!.first() as ByteArray)[6]!!.first() as ByteArray)
        assertEquals(3L, newLora[7]!!.first()); assertEquals(3L, newLora[2]!!.first())
        assertArrayEquals("keep".toByteArray(), newLora[14]!!.first() as ByteArray)   // untouched fields kept

        val tx = l.edit(listOf(change), 0)
        assertEquals(listOf("admin begin_edit", "admin set 1/1", "admin commit_edit"), tx.map { it.what })
        for (s in tx) {
            val p = out(s); assertEquals(own, p.to); assertEquals(0L, p.hopLimit); assertEquals(6, p.port)
            assertArrayEquals(key, Pb.read(p.payload!!)[101]!!.first() as ByteArray)
        }
        // the admin record never holds the bytes
        val rec = l.outRecord(tx[1].bytes, tx[1].what, 0, null)
        assertFalse(rec.has("raw")); assertTrue(rec.getBoolean("redacted"))

        // stale passkey: one get_owner, then the same request again with the new key, once
        val setId = out(tx[1]).id!!
        val r = l.ingest(routing(setId, 36, from = own), 10, null).acts
        assertTrue(done(r).isEmpty()); assertEquals(listOf("admin get_owner"), r.filterIsInstance<MeshLink.Act.Send>().map { it.what })
        val key2 = byteArrayOf(8, 7, 6, 5, 4, 3, 2, 1)
        val again = l.ingest(reply(2, MeshProto.PORT_ADMIN, Pb.W().bytes(101, key2).toBytes(), from = own), 20, null)
            .acts.filterIsInstance<MeshLink.Act.Send>().single()
        assertEquals("admin set 1/1", again.what); assertArrayEquals(key2, Pb.read(out(again).payload!!)[101]!!.first() as ByteArray)
        assertEquals("ADMIN_BAD_SESSION_KEY", done(l.ingest(routing(out(again).id!!, 36, from = own), 30, null).acts).single().result)

        // node info requests carry our own User from the get_owner reply
        assertArrayEquals(byteArrayOf(0x12, 1, 0x41), out(l.requestNodeInfo(peer, 0)!!).payload)

        // a managed radio ignores local admin: refuse to send
        val m = ready(listOf(cfg(MeshProto.CFG_SECURITY, Pb.W().b(4, true).toBytes())))
        assertTrue(m.managed); assertTrue(m.edit(listOf(change), 0).isEmpty()); assertNull(m.setTime(1, 0))
    }

    @Test fun setTimeOnlyIsFixed32() {
        val a = MeshProto.Admin.setTimeOnly(1_796_500_000L)
        assertEquals(1_796_500_000L, Pb.read(a)[43]!!.first())
        assertEquals(listOf(0xDD, 0x02), listOf(a[0].toInt() and 0xFF, a[1].toInt()))   // tag (43 << 3) | 5: fixed32
        assertEquals(6, a.size)
    }

    @Test fun honeRadioBoardWithEverythingInStageOne() {
        val nodes = listOf(fr(4, Pb.W().u(1, own).toBytes()), fr(4, Pb.W().u(1, peer).toBytes()), fr(13, Pb.W().u(2, 1).toBytes()))
        val l = ready(nodes)
        assertTrue(l.known.containsAll(listOf(own, peer)))
    }

    @Test fun honeMsgVerifiesAgainstDeviceKey() {
        val sk = Ed25519PrivateKeyParameters(SecureRandom())
        val batch = byteArrayOf(1, 2, 3, 4, 5)
        val base = MeshProto.HoneReading("hone1owner/card-1", "hone1owner", "sampled", 5, batch, null, 0)
        val msg = SensorWire.sensorDataCommit("hone", SensorReadingBatch(base.sensorId, base.owner, base.batchHash, 5, "sampled")).toByteArray()
        val sig = Ed25519Signer().run { init(true, sk); update(msg, 0, msg.size); generateSignature() }
        val wire = Pb.W().u(1, 2).bytes(2, base.sensorId.toByteArray()).bytes(3, base.owner.toByteArray()).u(5, 5)
            .bytes(6, batch).bytes(8, sig).toBytes()
        val r = MeshProto.honeReading(wire)!!
        assertEquals(MeshProto.sha256(batch), r.batchHash)
        assertTrue(MeshProto.honeVerify(r, sk.generatePublicKey().encoded))
        val tampered = MeshProto.honeReading(Pb.W().u(1, 2).bytes(2, base.sensorId.toByteArray()).bytes(3, base.owner.toByteArray())
            .u(5, 6).bytes(6, batch).bytes(8, sig).toBytes())!!
        assertFalse(MeshProto.honeVerify(tampered, sk.generatePublicKey().encoded))
        assertNull(MeshProto.honeReading(Pb.W().u(1, 1).toBytes()))                                   // not v2
        // recorded with its hash on port 256
        val rec = MeshProto.frameJson(MeshProto.fromRadio(reply(0, 256, wire)))
        assertEquals(r.batchHash, rec.toString().substringAfter("\"batch_hash\":\"").substringBefore("\""))
    }
}
