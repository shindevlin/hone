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

    private fun qs(id: Long, res: Long = 0) = fr(11, Pb.W().uAlways(1, res).u(4, id).toBytes())
    private fun sends(a: List<MeshLink.Act>) = a.filterIsInstance<MeshLink.Act.Send>()
    private val getOwnerReply = { user: ByteArray?, key: ByteArray? ->
        reply(1, MeshProto.PORT_ADMIN, Pb.W().apply { user?.let { bytes(4, it) }; key?.let { bytes(101, it) } }.toBytes(), from = own) }

    @Test fun ackErrorRefusedAndTimeout() {
        val l = ready(listOf(cfg(MeshProto.CFG_LORA, Pb.W().u(8, 5).toBytes())))
        assertEquals(5L, l.hopLimit)
        val a = l.sendText(peer, "hello", 1_000)!!
        val b = l.sendText(peer, "again", 1_000)!!
        assertEquals(listOf(a), sends(l.tick(1_000)))                      // §12: one on-air packet until its queue_status
        assertEquals(5L, out(a).hopLimit)
        assertTrue(sends(l.tick(1_500)).isEmpty())
        assertEquals(listOf(b), sends(l.ingest(qs(a.id), 1_600, null).acts))
        assertEquals(listOf("acked"), done(l.ingest(routing(a.id, 0), 1_700, null).acts).map { it.result })
        assertEquals("MAX_RETRANSMIT", done(l.ingest(routing(b.id, 5, from = own), 2_500, null).acts).single().result)

        val c = l.sendText(peer, "q", 3_000)!!
        assertEquals(listOf(c), sends(l.ingest(qs(b.id), 3_000, null).acts))   // b's queue_status lets c go
        assertEquals("refused 1", done(l.ingest(qs(c.id, 1), 3_001, null).acts).single().result)

        val d = l.sendText(peer, "lost", 4_000)!!
        assertEquals(listOf(d), sends(l.tick(4_000)))
        assertTrue(done(l.tick(33_999)).isEmpty())
        assertEquals(d.id, done(l.tick(34_000)).single().id)                                       // no phone retry
        assertTrue(done(l.tick(99_000)).isEmpty())

        val bc = l.sendText(MeshProto.BROADCAST, "all", 100_000)!!
        assertFalse(out(bc).m.containsKey(10)); l.tick(100_000)                                        // no ack tracked
        assertEquals(listOf("handed to radio, not confirmed"), done(l.tick(200_000)).map { it.result })     // no queue_status

        // link lost with a packet still waiting: reported, never sent later
        val e = l.sendText(peer, "x", 200_000)!!; l.sendText(peer, "y", 200_000)
        l.tick(200_000); l.onDisconnected()
        assertEquals(listOf("not sent: link lost"), done(l.tick(200_100)).map { it.result })
        assertTrue(e.id != 0L)
    }

    @Test fun requestsAskForResponses() {
        val l = ready()
        val pos = out(l.requestPosition(peer, 0)!!); l.tick(0)
        assertEquals(3, pos.port); assertEquals(10L, pos.m[11]!!.first()); assertEquals(1L, pos.data!![3]!!.first())
        assertEquals("answered", done(l.ingest(reply(pos.id!!, 3, byteArrayOf(0x0d, 1, 0, 0, 0)), 10, null).acts).single().result)
        l.ingest(qs(pos.id!!), 10, null)
        val tr = out(l.traceroute(peer, 20)!!); l.tick(20)
        assertEquals(70, tr.port); assertNull(tr.payload)
        assertEquals("NO_RESPONSE", done(l.ingest(routing(tr.id!!, 8), 30, null).acts).single().result)
        l.ingest(qs(tr.id!!), 30, null)
        // §8: node info carries our own User; before the get_owner reply it waits, then goes
        assertNull(l.requestNodeInfo(peer, 40))
        val user = byteArrayOf(0x12, 1, 0x41)
        val ni = sends(l.ingest(getOwnerReply(user, null), 50, null).acts).single()
        assertEquals(4, out(ni).port); assertArrayEquals(user, out(ni).payload)
    }

    @Test fun editTransactionReadBackPasskeyAndManaged() {
        val lora = Pb.W().u(2, 3).u(7, 1).u(8, 3).bytes(14, "keep".toByteArray()).toBytes()
        val l = ready(listOf(cfg(MeshProto.CFG_LORA, lora), fr(10, Pb.W().u(1, 0).bytes(2, byteArrayOf(9)).toBytes())))
        assertTrue(l.settings.containsKey("config:6")); assertTrue(l.settings.containsKey("channel:0"))
        val key = byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8)
        l.ingest(getOwnerReply(byteArrayOf(0x12, 1, 0x41), key), 0, null)

        val change = l.loraChange(region = 3)!!
        val newLora = Pb.read(Pb.read(Pb.read(change)[34]!!.first() as ByteArray)[6]!!.first() as ByteArray)
        assertEquals(3L, newLora[7]!!.first()); assertEquals(3L, newLora[2]!!.first())
        assertArrayEquals("keep".toByteArray(), newLora[14]!!.first() as ByteArray)   // untouched fields kept

        val tx = l.edit(listOf(change), 1_000)
        assertEquals(listOf("admin begin_edit", "admin set 1/1", "admin commit_edit"), tx.map { it.what })
        // §12: admin writes 100 ms apart, a drain after each
        val t0 = l.tick(1_000); assertEquals(listOf(tx[0]), sends(t0)); assertTrue(t0.contains(MeshLink.Act.Drain))
        assertTrue(sends(l.tick(1_050)).isEmpty())
        assertEquals(listOf(tx[1]), sends(l.tick(1_100))); assertEquals(listOf(tx[2]), sends(l.tick(1_200)))
        for (s in tx) {
            val p = out(s); assertEquals(own, p.to); assertEquals(0L, p.hopLimit); assertEquals(6, p.port)
            assertArrayEquals(key, Pb.read(p.payload!!)[101]!!.first() as ByteArray)
        }
        val rec = l.outRecord(tx[1].bytes, tx[1].what, 0, null)
        assertFalse(rec.has("raw")); assertTrue(rec.getBoolean("redacted"))
        assertTrue(done(l.tick(40_000)).isEmpty())                  // local admin: no ack expected, no timeout reported

        // §10: the commit drops the link; the next config download shows what was saved
        fun reconnect(loraBack: ByteArray): List<MeshLink.Act.Done> {
            l.onDisconnected(); l.onConnected(50_000); l.onDrained(50_000)
            l.ingest(fr(3, Pb.W().u(1, own).toBytes()), 50_000, null)
            l.ingest(cfg(MeshProto.CFG_LORA, loraBack), 50_000, null)
            return done(l.ingest(complete(69420), 50_000, null).acts)
        }
        val saved = reconnect(Pb.W().u(2, 3).u(7, 3).u(8, 3).bytes(14, "keep".toByteArray()).toBytes()).single()
        assertEquals("admin edit" to "saved", saved.what to saved.result); assertEquals(tx[2].id, saved.id)
        l.tick(50_300); l.ingest(complete(69421), 50_300, null)
        assertEquals(MeshLink.State.READY, l.state)
        l.ingest(getOwnerReply(null, key), 50_300, null)
        l.edit(listOf(l.loraChange(region = 5)!!), 51_000); l.tick(51_000); l.tick(51_100); l.tick(51_200)
        assertEquals("not saved: config:6", reconnect(lora).single().result)

        // error 36 (remote admin path): one get_owner, then the same request again with the new key, once
        l.tick(50_300); l.ingest(complete(69421), 50_300, null); l.ingest(getOwnerReply(null, key), 50_300, null)
        val tx2 = l.edit(listOf(change), 60_000); l.tick(60_000); l.tick(60_100); l.tick(60_200)
        val r = l.ingest(routing(tx2[1].id, 36, from = own), 60_300, null).acts
        assertTrue(done(r).isEmpty()); assertEquals(listOf("admin get_owner"), sends(r).map { it.what })
        val key2 = byteArrayOf(8, 7, 6, 5, 4, 3, 2, 1)
        val again = sends(l.ingest(getOwnerReply(null, key2), 60_400, null).acts).single()
        assertEquals("admin set 1/1", again.what); assertArrayEquals(key2, Pb.read(out(again).payload!!)[101]!!.first() as ByteArray)
        assertEquals("ADMIN_BAD_SESSION_KEY", done(l.ingest(routing(again.id, 36, from = own), 60_500, null).acts).single().result)

        // §11: managed (either place) refuses, until a lockdown_status says the radio decides
        val m = ready(listOf(cfg(MeshProto.CFG_DEVICE, Pb.W().b(9, true).toBytes())))
        m.ingest(getOwnerReply(null, null), 0, null)
        assertTrue(m.managed); assertTrue(m.edit(listOf(change), 0).isEmpty()); assertNull(m.setTime(1, 0))
        m.ingest(fr(18, Pb.W().u(1, 5).toBytes()), 0, null)                       // spec 08 §20: state 5 = lockdown off
        assertTrue(m.lockdown); assertEquals(3, m.edit(listOf(change), 0).size)
    }
    private fun loraReady(): MeshLink {
        val l = ready(listOf(cfg(MeshProto.CFG_LORA, Pb.W().u(2, 3).u(7, 1).u(8, 3).toBytes())))
        l.ingest(getOwnerReply(byteArrayOf(0x12, 1, 0x41), null), 0, null)
        l.edit(listOf(l.loraChange(region = 3)!!), 1_000); l.tick(1_000); l.tick(1_100); l.tick(1_200)   // commit leaves at 1.2 s
        return l
    }
    private fun configReply(id: Long, lora: ByteArray) =
        reply(id, MeshProto.PORT_ADMIN, Pb.W().msg(6, Pb.W().bytes(MeshProto.CFG_LORA, lora)).toBytes(), from = own)

    @Test fun readBackWithGetRequestsWhenTheLinkStaysUp() {
        fun getReq(l: MeshLink): MeshLink.Act.Send {
            assertTrue(sends(l.tick(3_100)).isEmpty())                                      // waits 2 s after the commit
            val g = sends(l.tick(3_200)).single()
            assertEquals("admin get config:6", g.what)
            assertEquals(5L, Pb.read(out(g).payload!!)[5]!!.first())                       // lora = oneof field 6 minus 1
            return g
        }
        var l = loraReady(); var g = getReq(l)
        // re-encoded by the radio: other field order, still equal
        assertEquals("saved", done(l.ingest(configReply(g.id, Pb.W().u(8, 3).u(7, 3).u(2, 3).toBytes()), 3_300, null).acts).single().result)
        l = loraReady(); g = getReq(l)
        val clamped = done(l.ingest(configReply(g.id, Pb.W().u(2, 3).u(7, 3).u(8, 7).toBytes()), 3_300, null).acts).single().result
        assertTrue(clamped, clamped.startsWith("saved with changes by the radio: config:6") && clamped.contains("8 sent 3 got 7"))
        l = loraReady(); g = getReq(l)
        assertEquals("not saved: config:6", done(l.ingest(configReply(g.id, Pb.W().u(2, 3).u(7, 1).u(8, 3).toBytes()), 3_300, null).acts).single().result)
        l = loraReady(); getReq(l)
        assertTrue(done(l.tick(13_199)).isEmpty())
        assertEquals("not confirmed: config:6", done(l.tick(13_200)).single().result)            // 10 s per request
    }

    @Test fun packedFixed32AndMixedRepeated() {
        val unpacked = Pb.W().fx32(5, 7).fx32(5, 9).u(103, 1).u(103, 2).u(103, 3).toBytes()
        val packed = Pb.W().bytes(5, byteArrayOf(7, 0, 0, 0, 9, 0, 0, 0)).u(103, 1).bytes(103, byteArrayOf(2, 3)).toBytes()
        assertTrue(MeshProto.diffFields(unpacked, packed).isEmpty())
        assertEquals(listOf(103), MeshProto.diffFields(unpacked, Pb.W().bytes(5, byteArrayOf(7, 0, 0, 0, 9, 0, 0, 0))
            .bytes(103, byteArrayOf(1, 2, 4)).toBytes()).map { it.first })
    }

    @Test fun channelReadBackHidesThePsk() {
        val psk = "printable-key-16".toByteArray()
        val ch = Pb.W().u(1, 1).msg(2, Pb.W().bytes(2, psk).bytes(3, "home".toByteArray())).u(3, 2).toBytes()
        val l = ready(listOf(fr(10, ch)))
        l.ingest(getOwnerReply(null, null), 0, null)
        val sent = Pb.W().u(1, 1).msg(2, Pb.W().bytes(2, "another-key-1234".toByteArray()).bytes(3, "hike".toByteArray())).u(3, 2).toBytes()
        l.edit(listOf(MeshProto.Admin.setChannel(sent)), 1_000); l.tick(1_000); l.tick(1_100); l.tick(1_200)
        val g = sends(l.tick(3_200)).single()
        assertEquals("admin get channel:1", g.what); assertEquals(2L, Pb.read(out(g).payload!!)[1]!!.first())   // index + 1
        val back = Pb.W().u(1, 1).msg(2, Pb.W().bytes(2, psk).bytes(3, "hike".toByteArray())).u(3, 2).toBytes()
        val r = done(l.ingest(reply(g.id, MeshProto.PORT_ADMIN, Pb.W().bytes(2, back).toBytes(), from = own), 3_300, null).acts).single().result
        assertTrue(r, r.startsWith("saved with changes by the radio: channel:1") && r.contains("psk differs"))
        assertFalse(r.contains("printable") || r.contains("another-key"))
    }

    @Test fun diffFieldByField() {
        val sent = Pb.W().u(1, 0).u(2, 5).msg(3, Pb.W().u(1, 2)).u(4, 1).u(4, 2).toBytes()
        val packed = Pb.W().bytes(4, byteArrayOf(1, 2)).msg(3, Pb.W().u(1, 2).u(9, 9)).u(2, 5).u(7, 1).toBytes()
        assertTrue(MeshProto.diffFields(sent, packed).isEmpty())   // zero missing, packed repeated, fields not sent ignored
        val d = MeshProto.diffFields(sent, Pb.W().u(2, 5).msg(3, Pb.W().u(1, 4)).u(4, 1).u(4, 2).toBytes())
        assertEquals(listOf(3), d.map { it.first }); assertTrue(d.single().second, d.single().second.startsWith("3.1 sent 2 got 4"))
    }

    private fun meta(v: String) = fr(13, Pb.W().bytes(1, v.toByteArray()).toBytes())

    @Test fun firmwareVersionGate() {
        assertTrue(MeshLink.firmwareBelow("2.7.3.abc", 2, 7, 4)); assertTrue(MeshLink.firmwareBelow("2.5.20", 2, 7, 4))
        assertFalse(MeshLink.firmwareBelow("2.7.4.1", 2, 7, 4)); assertFalse(MeshLink.firmwareBelow("2.7.15.567b8ea", 2, 7, 4))
        assertFalse(MeshLink.firmwareBelow(null, 2, 7, 4)); assertFalse(MeshLink.firmwareBelow("dev", 2, 7, 4))
    }

    @Test fun idZeroNeverConfirmsOnNewOrUnknownFirmware() {
        for (v in listOf(null, "2.7.15.567b8ea")) {
            val l = ready(listOfNotNull(v?.let(::meta)))
            val a = l.sendText(MeshProto.BROADCAST, "a", 0)!!; val b = l.sendText(MeshProto.BROADCAST, "b", 0)!!
            assertEquals(listOf(a), sends(l.tick(0)))
            assertTrue(sends(l.ingest(qs(0), 500, null).acts).isEmpty())       // a heartbeat's, even within 2 s
            assertEquals(listOf(b), sends(l.ingest(qs(a.id), 600, null).acts))
        }
    }

    @Test fun heartbeatWaitsForAPendingQueueStatus() {
        val l = ready()
        val hb0 = sends(l.tick(30_300)).map { it.what }; assertEquals(listOf("heartbeat"), hb0)
        val a = l.sendText(MeshProto.BROADCAST, "a", 60_000)!!
        assertEquals(listOf(a), sends(l.tick(60_000)))
        assertTrue(sends(l.tick(60_400)).none { it.what == "heartbeat" })                // due at 60.3 s, held back
        assertEquals(listOf("heartbeat"), sends(l.ingest(qs(a.id), 61_000, null).acts.let { l.tick(61_000) }).map { it.what })
    }

    @Test fun queueStatusIdZeroAndUnconfirmed() {
        val l = ready(listOf(meta("2.5.0.abc")))
        val a = l.sendText(MeshProto.BROADCAST, "a", 0)!!; val b = l.sendText(MeshProto.BROADCAST, "b", 0)!!
        assertEquals(listOf(a), sends(l.tick(0)))
        // id 0 after 2 s answers a heartbeat, not our packet
        assertTrue(sends(l.ingest(qs(0), 2_500, null).acts).isEmpty())
        // after 10 s: handed to the radio, not confirmed, never resent; the next one goes
        val t = l.tick(10_000)
        assertEquals("handed to radio, not confirmed", done(t).single().result); assertEquals(listOf(b), sends(t))
        // old firmware: id 0 within 2 s of the write confirms the one pending packet
        val c = l.sendText(MeshProto.BROADCAST, "c", 10_500)!!
        assertEquals(listOf(c), sends(l.ingest(qs(0), 11_000, null).acts))   // b written at 10 s: confirmed, c goes
        l.ingest(qs(0), 11_500, null)                                          // confirms c
        assertTrue(done(l.tick(30_000)).isEmpty())
    }

    @Test fun storageLockdownStopsEdits() {
        val l = ready(listOf(cfg(MeshProto.CFG_LORA, Pb.W().u(7, 1).toBytes())))
        l.ingest(getOwnerReply(null, null), 0, null)
        l.ingest(fr(18, Pb.W().u(1, 2).bytes(2, "passphrase needed".toByteArray()).u(5, 30).toBytes()), 0, null)
        assertEquals("radio storage locked: passphrase needed (retry in 30 s)", l.storageLocked)
        assertTrue(l.edit(listOf(l.loraChange(region = 3)!!), 0).isEmpty()); assertNull(l.setTime(1, 0))
        l.ingest(fr(18, Pb.W().u(1, 3).toBytes()), 0, null)                                    // unlocked by the owner elsewhere
        assertNull(l.storageLocked); assertEquals(3, l.edit(listOf(l.loraChange(region = 3)!!), 0).size)
    }

    @Test fun beaconOfferChannelPskIsStripped() {
        val psk = ByteArray(16) { 0x5a }
        val beacon = Pb.W().bytes(1, "hi".toByteArray()).msg(2, Pb.W().bytes(2, psk).bytes(3, "x".toByteArray())).toBytes()
        val f = MeshProto.fromRadio(reply(0, MeshProto.PORT_MESH_BEACON, beacon))
        val rec = MeshProto.frameJson(f)
        val raw = java.util.Base64.getDecoder().decode(rec.getString("raw"))
        assertFalse(String(raw, Charsets.ISO_8859_1).contains(String(psk, Charsets.ISO_8859_1)))
        assertTrue(String(raw, Charsets.ISO_8859_1).contains("x"))
        assertEquals("offer_channel.psk", rec.getJSONArray("stripped").getString(0)); assertTrue(rec.has("orig_sha256"))
        assertFalse(rec.toString().contains(java.util.Base64.getEncoder().encodeToString(psk)))
    }

    @Test fun locationSourceUnsetIsUnknownNotGps() {
        val now = 1_796_500_000_000L
        fun pos(src: Long) = Pb.W().fx32(1, 450_000_000L).fx32(2, 1L).u(5, src).fx32(4, now / 1000).toBytes()
        val unknown = MeshProto.positionFix(pos(0), now)!!
        assertEquals("unknown", unknown.src)
        assertTrue(MeshProto.gps(unknown, null, now).getBoolean("no_fix"))
        assertEquals("radio", MeshProto.positionFix(pos(3), now)!!.src)                        // external GPS
        assertFalse(MeshProto.gps(MeshProto.positionFix(pos(2), now), null, now).has("no_fix"))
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
