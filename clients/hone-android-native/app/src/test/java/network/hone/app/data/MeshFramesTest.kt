package network.hone.app.data

import network.hone.app.fw.Pb
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.io.ByteArrayOutputStream

/** Meshtastic phone-API frames as a board sends them over BLE (fromRadio), decoded the way MeshRadio records them. */
class MeshFramesTest {
    /** Meshtastic's BLE phone API (meshtastic.org docs, firmware src/BluetoothCommon). A wrong UUID silently
     *  breaks the radio link: pinned here. */
    @Test fun bleUuidsAreMeshtastics() {
        assertEquals("6ba1b218-15a8-461f-9fa8-5dcae273eafd", MeshRadio.SERVICE.toString())
        assertEquals("f75c76d2-129e-4dad-a1dd-7866124401e7", MeshRadio.TO_RADIO.toString())
        assertEquals("2c55e69e-4993-11ed-b878-0242ac120002", MeshRadio.FROM_RADIO.toString())
        assertEquals("ed9da18c-a800-4f66-a670-aa7547e34453", MeshRadio.FROM_NUM.toString())
    }

    private val b64: (ByteArray) -> String = { java.util.Base64.getEncoder().encodeToString(it) }

    private fun fixed32(o: ByteArrayOutputStream, field: Int, v: Long) {
        o.write((field shl 3) or 5)
        for (k in 0 until 4) o.write(((v shr (8 * k)) and 0xFF).toInt())
    }

    private fun packet(): ByteArray {
        val o = ByteArrayOutputStream()
        fixed32(o, 1, 0xa35ac7e4L)                                   // from
        fixed32(o, 2, 0xffffffffL)                                   // to: broadcast
        val data = Pb.W().u(1, 67).bytes(2, byteArrayOf(1, 2, 3)).toBytes() // TELEMETRY_APP
        o.write(Pb.W().bytes(4, data).toBytes())
        fixed32(o, 6, 0x12345678L)                                   // id
        fixed32(o, 7, 1796500000L)                                   // rx_time
        fixed32(o, 8, java.lang.Float.floatToIntBits(6.5f).toLong() and 0xFFFFFFFFL) // rx_snr
        o.write(Pb.W().u(12, -90L).u(15, 3).toBytes())               // rx_rssi (negative int32), hop_start
        return o.toByteArray()
    }

    @Test fun packetFromOtherNodeIsRecordedWithHeaderAndPayload() {
        val fr = Pb.W().bytes(2, packet()).toBytes()
        val r = MeshRadio.Frames.fromRadio(fr, b64)!!
        assertEquals("packet", r.getString("kind"))
        assertEquals("!a35ac7e4", r.getString("from"))
        assertEquals("!ffffffff", r.getString("to"))
        assertEquals(0x12345678L, r.getLong("id"))
        assertEquals(1796500000L, r.getLong("rx_time"))
        assertEquals(6.5, r.getDouble("rx_snr"), 1e-6)
        assertEquals(-90, r.getInt("rx_rssi"))
        assertEquals(3L, r.getLong("hop_start"))
        assertEquals(67, r.getInt("portnum"))
        assertEquals("TELEMETRY_APP", r.getString("port"))
        assertEquals(b64(byteArrayOf(1, 2, 3)), r.getString("payload"))
    }

    @Test fun myInfoNamesTheBoard() {
        val mi = Pb.W().u(1, 0x1ba689b0L).toBytes()
        val r = MeshRadio.Frames.fromRadio(Pb.W().bytes(3, mi).toBytes(), b64)!!
        assertEquals("my_info", r.getString("kind"))
        assertEquals("!1ba689b0", r.getString("node"))
    }

    @Test fun nodeInfoKeepsIdentityAndHops() {
        val user = Pb.W().str(1, "!ba0a157b").str(2, "SenseCAP").str(3, "SC").u(5, 71).toBytes()
        val o = ByteArrayOutputStream()
        o.write(Pb.W().u(1, 0xba0a157bL).bytes(2, user).u(9, 1).toBytes())
        fixed32(o, 5, 1796499000L)                                   // last_heard
        val r = MeshRadio.Frames.fromRadio(Pb.W().bytes(4, o.toByteArray()).toBytes(), b64)!!
        assertEquals("node_info", r.getString("kind"))
        assertEquals("!ba0a157b", r.getString("node"))
        assertEquals("SenseCAP", r.getString("long_name"))
        assertEquals(1796499000L, r.getLong("last_heard"))
        assertEquals(1L, r.getLong("hops_away"))
    }

    @Test fun settingsAndChannelsAreNotRecorded() {
        assertNull(MeshRadio.Frames.fromRadio(Pb.W().bytes(5, byteArrayOf(8, 1)).toBytes(), b64))   // config
        assertNull(MeshRadio.Frames.fromRadio(Pb.W().bytes(10, byteArrayOf(8, 1)).toBytes(), b64))  // channel (holds keys)
    }

    @Test fun configCompleteAndWantConfig() {
        val r = MeshRadio.Frames.fromRadio(Pb.W().u(7, 42).toBytes(), b64)!!
        assertEquals("config_complete", r.getString("kind"))
        // ToRadio field 3 (want_config_id) is the only thing MeshRadio ever writes
        assertArrayEquals(byteArrayOf(0x18, 42), MeshRadio.Frames.wantConfig(42))
    }
}
