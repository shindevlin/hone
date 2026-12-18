package network.hone.app.data

import network.hone.app.fw.Pb
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Codec round trips against the field numbers in spec 05a, built with the app's own Pb writer. */
class MeshProtoTest {
    /** Spec 05 §1.1. A wrong UUID silently breaks the radio link: pinned here. */
    @Test fun bleUuids() {
        assertEquals("6ba1b218-15a8-461f-9fa8-5dcae273eafd", MeshRadio.SERVICE.toString())
        assertEquals("f75c76d2-129e-4dad-a1dd-7866124401e7", MeshRadio.TO_RADIO.toString())
        assertEquals("2c55e69e-4993-11ed-b878-0242ac120002", MeshRadio.FROM_RADIO.toString())
        assertEquals("ed9da18c-a800-4f66-a670-aa7547e34453", MeshRadio.FROM_NUM.toString())
    }

    private fun f32(v: Float) = java.lang.Float.floatToIntBits(v).toLong() and 0xFFFFFFFFL
    private fun one(m: Map<Int, List<Any>>, f: Int) = m[f]!!.single()

    @Test fun toRadioEnvelopes() {
        assertArrayEquals(byteArrayOf(0x18, 0xAC.toByte(), 0x9E.toByte(), 0x04), MeshProto.wantConfig(69420))  // ToRadio 3
        assertEquals(69421L, one(Pb.read(MeshProto.wantConfig(69421)), 3))
        assertEquals(0L, one(Pb.read(MeshProto.wantConfig(0)), 3))                                           // oneof: written when zero
        assertEquals(7L, one(Pb.read(one(Pb.read(MeshProto.heartbeat(7)), 7) as ByteArray), 1))               // ToRadio 7 Heartbeat.nonce
        assertEquals(1L, one(Pb.read(MeshProto.disconnect()), 4))
    }

    @Test fun getOwnerIsALocalAdminRequest() {
        val pkt = Pb.read(one(Pb.read(MeshProto.getOwner(0xa35c39e0L, 0x1234L)), 1) as ByteArray)            // ToRadio 1 packet
        assertEquals(0xa35c39e0L, one(pkt, 2))                                                                // to = own node
        assertEquals(0x1234L, one(pkt, 6))                                                                    // id
        assertFalse(pkt.containsKey(1)); assertFalse(pkt.containsKey(9)); assertFalse(pkt.containsKey(10))    // from 0, hop_limit 0, no ack
        val data = Pb.read(one(pkt, 4) as ByteArray)
        assertEquals(6L, one(data, 1)); assertEquals(1L, one(data, 3))                                        // ADMIN, want_response
        assertEquals(1L, one(Pb.read(one(data, 2) as ByteArray), 3))                                          // get_owner_request
    }

    private fun packet(from: Long = 0xa35ac7e4L, port: Int = 67, payload: ByteArray = byteArrayOf(1, 2, 3),
                       hopStart: Long = 3, hopLimit: Long = 1, relay: Long = 0, rssi: Long? = -90): ByteArray {
        val data = Pb.W().u(1, port.toLong()).bytes(2, payload)
        val w = Pb.W().fx32(1, from).fx32(2, 0xffffffffL).msg(4, data).fx32(6, 0x12345678L).fx32(7, 1796500000L)
            .fx32(8, f32(6.5f)).u(9, hopLimit).u(15, hopStart).u(19, relay).u(21, 1)
        rssi?.let { w.u(12, it) }
        return w.toBytes()
    }
    private fun fr(variant: Int, body: ByteArray) = Pb.W().u(1, 9).bytes(variant, body).toBytes()

    @Test fun packetHeaderAndRawKept() {
        val raw = fr(2, packet())
        val j = MeshProto.frameJson(MeshProto.fromRadio(raw))
        assertEquals("packet", j.getString("kind")); assertEquals(9L, j.getLong("frame_id"))
        assertEquals(MeshProto.b64(raw), j.getString("raw"))
        val p = j.getJSONObject("packet")
        assertEquals("!a35ac7e4", p.getString("from")); assertEquals("!ffffffff", p.getString("to"))
        assertEquals(0x12345678L, p.getLong("id")); assertEquals(6.5, p.getDouble("rx_snr"), 1e-6)
        assertEquals(-90, p.getInt("rx_rssi")); assertEquals(2L, p.getLong("hops"))
        assertEquals("TELEMETRY_APP", p.getString("port")); assertEquals(1L, p.getLong("transport_mechanism"))
        assertEquals(1796500000L, MeshProto.packet(packet()).rxTime)
    }

    @Test fun telemetryAndPositionDecode() {
        val dm = Pb.W().u(1, 87).fx32(2, f32(4.1f)).fx32(3, f32(12.5f)).u(5, 3600)
        val tel = Pb.W().fx32(1, 1796500000L).msg(2, dm).u(99, 5).toBytes()                     // field 99: unknown, kept
        val d = MeshProto.packetJson(MeshProto.packet(packet(payload = tel))).getJSONObject("decoded")
        val m = d.getJSONObject("device_metrics")
        assertEquals(87L, m.getLong("battery_level")); assertEquals(4.1, m.getDouble("voltage"), 1e-5)
        assertEquals(3600L, m.getLong("uptime_seconds")); assertEquals(5L, d.getLong("f99"))
        val pos = Pb.W().fx32(1, (-338_000_000).toLong() and 0xFFFFFFFFL).fx32(2, 1_512_000_000L).u(3, 40).fx32(4, 1796500000L).u(23, 32).toBytes()
        val pj = MeshProto.packetJson(MeshProto.packet(packet(port = 3, payload = pos))).getJSONObject("decoded")
        assertEquals(-338_000_000, pj.getInt("latitude_i")); assertEquals(32L, pj.getLong("precision_bits"))
        val fix = MeshProto.positionFix(pos, 1L)!!
        assertEquals(-33.8, fix.lat, 1e-9); assertEquals(151.2, fix.lon, 1e-9); assertEquals(1796500000_000L, fix.atMs)
        assertFalse(fix.ageUnknown)
    }

    @Test fun packedRepeatedAndSint() {
        val routes = java.io.ByteArrayOutputStream().apply { for (n in listOf(0x11223344L, 0x55667788L)) for (k in 0 until 4) write(((n shr (8 * k)) and 0xFF).toInt()) }.toByteArray()
        val rd = Pb.W().bytes(1, routes).toBytes()
        val j = MeshProto.packetJson(MeshProto.packet(packet(port = 70, payload = rd))).getJSONObject("decoded")
        assertEquals(0x55667788L, j.getJSONArray("route").getLong(1))
        val pos = Pb.W().fx32(1, 1).fx32(2, 1).u(9, 3).toBytes()   // altitude_hae sint32: zigzag 3 = -2
        assertEquals(-2, MeshProto.packetJson(MeshProto.packet(packet(port = 3, payload = pos))).getJSONObject("decoded").getInt("altitude_hae"))
    }

    @Test fun encryptedPacketKept() {
        val raw = Pb.W().fx32(1, 0x1ba689b0L).fx32(2, 0xffffffffL).bytes(5, byteArrayOf(9, 8, 7)).toBytes()
        val p = MeshProto.frameJson(MeshProto.fromRadio(fr(2, raw))).getJSONObject("packet")
        assertEquals(MeshProto.b64(byteArrayOf(9, 8, 7)), p.getString("encrypted"))
        assertFalse(p.has("port"))
    }

    private fun has(hay: ByteArray, needle: ByteArray) = (0..hay.size - needle.size).any { i -> needle.indices.all { hay[i + it] == needle[it] } }
    private fun rawOf(j: org.json.JSONObject) = java.util.Base64.getDecoder().decode(j.getString("raw"))

    @Test fun secretFieldsStrippedRestKeptRaw() {
        val psk = "hunter2-wifi".toByteArray()
        val net = Pb.W().b(1, true).bytes(3, "homenet".toByteArray()).bytes(4, psk).bytes(5, "pool.ntp.org".toByteArray())
        val j = MeshProto.frameJson(MeshProto.fromRadio(fr(5, Pb.W().msg(4, net).toBytes())))
        assertEquals(4, j.getInt("section"))
        assertEquals(listOf("wifi_ssid", "wifi_psk"), (0 until j.getJSONArray("stripped").length()).map { j.getJSONArray("stripped").getString(it) })
        val kept = rawOf(j)
        assertFalse(has(kept, psk)); assertFalse(has(kept, "homenet".toByteArray())); assertTrue(has(kept, "pool.ntp.org".toByteArray()))
        val inner = Pb.read(Pb.read(Pb.read(kept)[5]!!.single() as ByteArray)[4]!!.single() as ByteArray)
        assertEquals(1L, inner[1]!!.single()); assertFalse(inner.containsKey(4))                            // still a valid message
        assertEquals(64, j.getString("orig_sha256").length)

        val sec = MeshProto.frameJson(MeshProto.fromRadio(fr(5, Pb.W().msg(8, Pb.W().bytes(1, byteArrayOf(1)).bytes(2, byteArrayOf(2, 2))
            .bytes(3, byteArrayOf(3)).bytes(3, byteArrayOf(4))).toBytes())))
        assertEquals(2, sec.getJSONArray("stripped").length())
        assertTrue(Pb.read(Pb.read(Pb.read(rawOf(sec))[5]!!.single() as ByteArray)[8]!!.single() as ByteArray).keys == setOf(1))

        val chPsk = ByteArray(16) { 7 }
        val ch = MeshProto.frameJson(MeshProto.fromRadio(fr(10, Pb.W().u(1, 1).msg(2, Pb.W().bytes(2, chPsk).str(3, "Hone")).u(3, 2).toBytes())))
        assertFalse(has(rawOf(ch), chPsk)); assertTrue(has(rawOf(ch), "Hone".toByteArray()))
        val mqtt = MeshProto.frameJson(MeshProto.fromRadio(fr(9, Pb.W().msg(1, Pb.W().b(1, true).str(4, "pw").str(8, "msh")).toBytes())))
        assertEquals(2, mqtt.getJSONArray("stripped").length())

        val lora = fr(5, Pb.W().msg(6, Pb.W().u(1, 1)).toBytes())                                           // nothing secret: raw as is
        val lj = MeshProto.frameJson(MeshProto.fromRadio(lora))
        assertArrayEquals(lora, rawOf(lj)); assertFalse(lj.has("stripped"))

        val admin = MeshProto.frameJson(MeshProto.fromRadio(fr(2, packet(port = 6, payload = Pb.W().bytes(101, ByteArray(8)).msg(4, Pb.W().str(2, "x")).toBytes()))))
        assertTrue(admin.getBoolean("redacted")); assertFalse(admin.has("raw")); assertFalse(admin.getJSONObject("packet").has("payload"))
        assertEquals(4, admin.getJSONObject("packet").getInt("admin_variant"))
    }

    @Test fun portPayloadsFromSpec06() {
        assertEquals("hello", MeshProto.packetJson(MeshProto.packet(packet(port = 1, payload = "hello".toByteArray()))).getString("text"))
        val ni = Pb.W().u(1, 0xa35ac7e4L).msg(4, Pb.W().u(1, 0x1ba689b0L).fx32(2, f32(-7.5f))).toBytes()
        val n = MeshProto.packetJson(MeshProto.packet(packet(port = 71, payload = ni))).getJSONObject("decoded")
        assertEquals(-7.5, n.getJSONObject("neighbors").getDouble("snr"), 1e-6)
        val air = Pb.W().msg(4, Pb.W().u(2, 12).u(13, 420)).toBytes()
        val a = MeshProto.packetJson(MeshProto.packet(packet(port = 67, payload = air))).getJSONObject("decoded").getJSONObject("air_quality_metrics")
        assertEquals(12L, a.getLong("pm25_standard")); assertEquals(420L, a.getLong("co2"))
        val host = Pb.W().msg(8, Pb.W().u(2, 8_000_000_000L)).toBytes()                                     // uint64 kept whole
        assertEquals(8_000_000_000L, MeshProto.packetJson(MeshProto.packet(packet(port = 67, payload = host)))
            .getJSONObject("decoded").getJSONObject("host_metrics").getLong("freemem_bytes"))
        assertEquals("ok", MeshProto.packetJson(MeshProto.packet(packet(port = 36, payload = Pb.W().str(1, "ok").toBytes())))
            .getJSONObject("decoded").getString("status"))
    }

    @Test fun otherVariantsDecodeOrStayRaw() {
        val mi = MeshProto.frameJson(MeshProto.fromRadio(fr(3, Pb.W().u(1, 0x1ba689b0L).u(15, 12).toBytes())))
        assertEquals(0x1ba689b0L, mi.getJSONObject("my_info").getLong("my_node_num"))
        assertEquals(12L, mi.getJSONObject("my_info").getLong("nodedb_count"))
        val q = MeshProto.frameJson(MeshProto.fromRadio(fr(11, Pb.W().u(1, 35).u(2, 15).u(3, 16).toBytes())))
        assertEquals(35, q.getJSONObject("queue_status").getInt("res"))
        val cc = MeshProto.frameJson(MeshProto.fromRadio(Pb.W().u(1, 3).uAlways(7, 69420).toBytes()))
        assertEquals(69420L, cc.getLong("config_complete"))
        val unknown = Pb.W().bytes(40, byteArrayOf(8, 1)).toBytes()                           // a variant newer than 05a
        val u = MeshProto.frameJson(MeshProto.fromRadio(unknown))
        assertEquals("variant_40", u.getString("kind")); assertEquals(MeshProto.b64(unknown), u.getString("raw"))
    }

    @Test fun relayResolution() {
        val known = listOf(0xa35ac7e4L, 0x1ba689b0L, 0x00000ab0L)
        fun by(hs: Long, hl: Long, relay: Long) = MeshProto.relayedBy(MeshProto.packet(packet(hopStart = hs, hopLimit = hl, relay = relay)), known)
        assertEquals("direct", by(3, 3, 0xe4).getString("by"))
        assertEquals("!a35ac7e4", by(3, 3, 0xe4).getString("id"))
        assertEquals("node", by(3, 2, 0xe4).getString("by"))
        assertEquals("ambiguous", by(3, 2, 0xb0).getString("by"))
        assertEquals(2, by(3, 2, 0xb0).getJSONArray("candidates").length())
        assertEquals("unknown", by(3, 2, 0).getString("by"))
        assertEquals("unknown", by(3, 2, 0x77).getString("by"))
        assertEquals(null, MeshProto.packet(packet(hopStart = 0, hopLimit = 3)).hops)                  // old firmware: unknown
    }

    @Test fun gpsRule() {
        val now = 1_000_000L
        val radio = MeshProto.Fix(1.0, 2.0, null, now - 5_000, "radio")
        val phone = MeshProto.Fix(3.0, 4.0, 8.0, now - 1_000, "phone")
        assertEquals("radio", MeshProto.gps(radio, phone, now).getJSONObject("fix").getString("src"))
        assertEquals("phone", MeshProto.gps(radio.copy(atMs = now - 20_000), phone, now).getJSONObject("fix").getString("src"))
        val none = MeshProto.gps(radio.copy(atMs = now - 60_000), phone.copy(atMs = now - 30_000), now)
        assertTrue(none.getBoolean("no_fix")); assertEquals("phone", none.getJSONObject("last_fix").getString("src"))
        assertEquals(30L, none.getLong("last_fix_age_s"))
        assertTrue(MeshProto.gps(radio.copy(fixed = true, src = "fixed"), null, now).getBoolean("no_fix"))          // fixed: never fresh
        val noTime = MeshProto.gps(radio.copy(ageUnknown = true), null, now).getJSONObject("fix")
        assertTrue(noTime.getBoolean("age_upper_bound_unknown"))
        val never = MeshProto.gps(null, null, now)
        assertTrue(never.getBoolean("no_fix")); assertTrue(never.has("last_fix")); assertTrue(never.isNull("last_fix"))
    }
}
