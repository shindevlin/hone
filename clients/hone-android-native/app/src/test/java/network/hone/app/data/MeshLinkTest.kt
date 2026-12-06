package network.hone.app.data

import network.hone.app.fw.Pb
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Spec 05 §3 handshake as a state machine, and the §8 record every frame becomes. */
class MeshLinkTest {
    private val own = 0xa35c39e0L
    private fun fr(variant: Int, body: ByteArray) = Pb.W().bytes(variant, body).toBytes()
    private fun complete(n: Long) = Pb.W().uAlways(7, n).toBytes()
    private fun myInfo() = fr(3, Pb.W().u(1, own).toBytes())
    private fun nodeInfo(n: Long) = fr(4, Pb.W().u(1, n).toBytes())
    private fun pkt(rssi: Boolean, from: Long = 0x1ba689b0L, transport: Long = 1) = fr(2, Pb.W().fx32(1, from).fx32(2, 0xffffffffL)
        .msg(4, Pb.W().u(1, 67).bytes(2, byteArrayOf(1))).fx32(7, 1796500000L).u(9, 2).u(15, 3).u(19, 0xe0).u(21, transport)
        .also { if (rssi) it.u(12, -80) }.toBytes())
    private fun sends(a: List<MeshLink.Act>) = a.filterIsInstance<MeshLink.Act.Send>().map { it.what }

    /** Runs a link to READY; returns it and the time. */
    private fun ready(): Pair<MeshLink, Long> {
        val l = MeshLink("ble", seed = 1)
        var t = 1_000L
        assertTrue(l.onConnected(t).contains(MeshLink.Act.Drain))
        assertTrue(l.ingest(myInfo(), t, null).record.getBoolean("stale"))          // left from an old session
        assertEquals(listOf("want_config 69420"), sends(l.onDrained(t)))
        assertEquals(MeshLink.State.STAGE1, l.state)
        l.ingest(myInfo(), t, null); l.ingest(nodeInfo(own), t, null)
        assertTrue(l.ingest(complete(69420), t, null).acts.isEmpty())
        assertEquals(MeshLink.State.BETWEEN, l.state)
        t += 100; assertEquals(listOf("heartbeat"), sends(l.tick(t)))
        t += 100; assertEquals(listOf("want_config 69421"), sends(l.tick(t)))
        assertEquals(MeshLink.State.STAGE2, l.state)
        l.ingest(myInfo(), t, null); l.ingest(nodeInfo(0x1ba689b0L), t, null)
        assertEquals(listOf("admin get_owner"), sends(l.ingest(complete(69421), t, null).acts))
        assertEquals(MeshLink.State.READY, l.state)
        assertEquals(own, l.ownNode)
        return l to t
    }

    @Test fun twoStageHandshake() { ready() }

    @Test fun wrongCompleteIdIsIgnored() {
        val l = MeshLink("ble", 1); l.onConnected(0); l.onDrained(0)
        l.ingest(complete(69421), 0, null)
        assertEquals(MeshLink.State.STAGE1, l.state)
    }

    @Test fun stalledStagesReconnect() {
        val l = MeshLink("ble", 1); l.onConnected(0); l.onDrained(0)
        assertFalse(l.tick(19_000).contains(MeshLink.Act.Reconnect))
        assertTrue(l.tick(20_001).contains(MeshLink.Act.Reconnect))
        assertEquals(MeshLink.State.DISCONNECTED, l.state)
        // progress keeps stage 1 alive, but not past the 200 s cap
        val m = MeshLink("ble", 1); m.onConnected(0); m.onDrained(0)
        var t = 0L
        while (t < 199_000) { t += 10_000; m.ingest(nodeInfo(5), t, null); assertFalse(m.tick(t).contains(MeshLink.Act.Reconnect)) }
        t += 2_000; m.ingest(nodeInfo(5), t, null)
        assertTrue(m.tick(t).contains(MeshLink.Act.Reconnect))
    }

    @Test fun rebootedRunsBothStagesAgain() {
        val (l, t) = ready()
        assertEquals(listOf("want_config 69420"), sends(l.ingest(Pb.W().uAlways(8, 1).toBytes(), t, null).acts))
        assertEquals(MeshLink.State.STAGE1, l.state)
        // pre-2.8: a rebooted before stage 1's my_info belongs to the previous boot
        val m = MeshLink("ble", 1); m.onConnected(0); m.onDrained(0)
        assertTrue(m.ingest(Pb.W().uAlways(8, 1).toBytes(), 0, null).acts.isEmpty())
    }

    @Test fun heartbeatsEvery30sWithChangingNonce() {
        val (l, t0) = ready()
        assertTrue(sends(l.tick(t0 + 29_000)).isEmpty())
        val a = l.tick(t0 + 30_000).filterIsInstance<MeshLink.Act.Send>().single()
        val b = l.tick(t0 + 60_000).filterIsInstance<MeshLink.Act.Send>().single()
        assertEquals("heartbeat", a.what)
        assertFalse(a.bytes.contentEquals(b.bytes))   // the radio drops a write identical to the last one
    }

    @Test fun replayIsLoRaWithoutRssiAtAnyTime() {
        val (l, t) = ready()
        assertTrue(l.ingest(pkt(rssi = false), t + 10, null).record.getBoolean("replay"))
        assertFalse(l.ingest(pkt(rssi = true), t + 20, null).record.getBoolean("replay"))
        l.onDrained(t + 30)
        assertTrue(l.ingest(pkt(rssi = false), t + 3_600_000, null).record.getBoolean("replay"))          // no time window
        assertFalse(l.ingest(pkt(rssi = false, from = own, transport = 0), t + 40, null).record.getBoolean("replay")) // own, internal
    }

    @Test fun ownPositionTimingAndFixedPosition() {
        val (l, t0) = ready()
        val t = 1_796_500_000_000L + t0   // a real wall-clock time, so Position.time is non-zero
        fun pos(time: Long, src: Long) = Pb.W().fx32(1, 450_000_000L).fx32(2, (-930_000_000L) and 0xFFFFFFFFL).u(5, src).fx32(4, time).toBytes()
        fun ownPos(time: Long, src: Long, rssi: Boolean) = fr(2, Pb.W().fx32(1, own).msg(4, Pb.W().u(1, 3).bytes(2, pos(time, src)))
            .u(21, if (rssi) 0 else 1).toBytes())
        val gps = l.ingest(ownPos((t - 5_000) / 1000, 2, rssi = true), t, null).record.getJSONObject("gps")
        assertEquals("radio", gps.getJSONObject("fix").getString("src"))                                     // satellite time, 5 s old
        // a replayed position with no time of its own is never fresh
        assertTrue(l.ingest(ownPos(0, 2, rssi = false), t + 1, null).record.getJSONObject("gps").getBoolean("no_fix"))
        // a manual position is "fixed", never a fresh fix
        val manual = l.ingest(ownPos(t / 1000, 1, rssi = true), t + 2, null).record.getJSONObject("gps")
        assertTrue(manual.getBoolean("no_fix")); assertEquals("fixed", manual.getJSONObject("last_fix").getString("src"))
        // a radio set to a fixed position (position config field 3) makes even GPS-sourced positions fixed
        l.ingest(fr(5, Pb.W().msg(2, Pb.W().b(3, true)).toBytes()), t + 3, null)
        assertTrue(l.ingest(ownPos(t / 1000, 2, rssi = true), t + 4, null).record.getJSONObject("gps").getBoolean("no_fix"))
    }

    @Test fun everyRecordCarriesProvenance() {
        val (l, t) = ready()
        val phone = MeshProto.Fix(45.0, -93.0, 5.0, t - 1_000, "phone")
        val recs = listOf(l.ingest(pkt(true), t, phone).record, l.ingest(nodeInfo(7), t, null).record,
            l.ingest(byteArrayOf(0x7f), t, null).record, l.outRecord(MeshProto.heartbeat(1), "heartbeat", t, null))
        for (r in recs) for (k in listOf("dir", "transport", "phone_rx_ms", "device_time_s", "radio", "relayed_by", "replay", "gps", "stage"))
            assertTrue("$k in $r", r.has(k))
        for (r in recs) assertTrue(r.has("raw") || r.has("raw_sha256"))
        val p = recs[0]
        assertEquals(1796500000L, p.getLong("device_time_s"))
        assertEquals("!a35c39e0", p.getString("radio"))
        assertEquals("!a35c39e0", p.getJSONObject("relayed_by").getString("id"))   // relay byte e0 = own radio
        assertEquals("phone", p.getJSONObject("gps").getJSONObject("fix").getString("src"))
        assertTrue(recs[1].getJSONObject("gps").getBoolean("no_fix"))
        assertEquals("out", recs[3].getString("dir"))
    }

    @Test fun packetIdsCountUpAndBackoffGrows() {
        val l = MeshLink("ble", seed = 41)
        val a = l.nextPacketId(); assertEquals(a + 1, l.nextPacketId())
        assertEquals(2_000L, MeshLink.backoffMs(0)); assertEquals(4_000L, MeshLink.backoffMs(1)); assertEquals(300_000L, MeshLink.backoffMs(20))
    }
}
