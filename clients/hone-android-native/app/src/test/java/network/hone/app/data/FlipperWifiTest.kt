package network.hone.app.data

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Wire format of the Flipper's Wi-Fi requests (firmware hone_uplink.h). Test credentials are made up. */
class FlipperWifiTest {
    private val seed = ByteArray(32) { 1 }
    private val devId = ByteArray(8) { it.toByte() }
    private val nonce = ByteArray(12) { 9 }

    /** Same bytes as the firmware's hone_wifi_req_build and a Python reference (HKDF-SHA256 + AES-256-GCM). */
    @Test fun matchesFirmwareGolden() {
        val k = FlipperWifi.ownerKey(seed)
        assertEquals("9ebd085a232d18e136a910092d78558e8af4656e41a3173e76b87887e8d048a5", FlipperSync.hex(k))
        val req = FlipperWifi.request(1000, FlipperWifi.OP_ADD, "TestNet-A".toByteArray(), "not-a-real-pass1".toByteArray(), FlipperWifi.NF_HOTSPOT)
        assertEquals(
            "e803000001091001546573744e65742d41" + "00".repeat(23) + "6e6f742d612d7265616c2d7061737331" + "00".repeat(48),
            FlipperSync.hex(req))
        val box = FlipperWifi.seal(k, "HWF2", devId, req, nonce)
        assertEquals(136, box.size)
        assertEquals(
            "4857463209090909090909090909090937c8ff6c27b7e0bf2d5b52139ee12ed22f158d887f9458e65966f3f0b30b28af9e1d60a1" +
                "34f8ab6fc74a57941ec6ebcf5911f30013a7deb82a6a5855e522dbc259580a375107f20b1ddcefb708fc65a895595763047ad246d9" +
                "02436a2d2be43ac23e2a7c9d3f3fa5ebbbc4ce41369cf547fca373824ae34f",
            FlipperSync.hex(box))
        assertArrayEquals(req, FlipperWifi.open(k, "HWF2", devId, box))
        // wrong device, wrong key, wrong direction: nothing opens
        assertNull(FlipperWifi.open(k, "HWF2", ByteArray(8), box))
        assertNull(FlipperWifi.open(FlipperWifi.ownerKey(ByteArray(32)), "HWF2", devId, box))
        assertNull(FlipperWifi.open(k, "HWO2", devId, box))
    }

    @Test fun replyListsNamesOnly() {
        val pt = ByteBuffer.allocate(FlipperWifi.REP_LEN).order(ByteOrder.LITTLE_ENDIAN)
        pt.putInt(77).put(FlipperWifi.OP_LIST.toByte()).put(0).put(2).put(0)
        fun entry(s: String, rssi: Int, f: Int) { val b = s.toByteArray(); pt.put(b.size.toByte()).put(rssi.toByte()).put(f.toByte()).put(0)
            pt.put(b); pt.position(pt.position() + 32 - b.size) }
        entry("TestNet-A", 0, 3); entry("TestHotspot", -50, 7)
        val r = FlipperWifi.parseReply(pt.array())!!
        assertEquals(77, r.ts); assertEquals(FlipperWifi.Result.OK, r.result)
        assertEquals(listOf("TestNet-A", "TestHotspot"), r.nets.map { it.ssid })
        assertTrue(r.nets[1].hotspot && r.nets[1].saved && r.nets[1].secured)
        assertFalse(r.nets[0].hotspot)
        assertEquals(-50, r.nets[1].rssi)
        assertNull(FlipperWifi.parseReply(ByteArray(10)))
    }

    @Test fun shareTextAndPasswords() {
        assertEquals("Test Net" to "made;up\\pw", FlipperWifi.parseShare("WIFI:T:WPA;S:Test Net;P:made\\;up\\\\pw;;"))
        assertEquals("Cafe" to "", FlipperWifi.parseShare("WIFI:S:Cafe;T:nopass;;"))
        assertNull(FlipperWifi.parseShare("https://example.com"))
        assertTrue(FlipperWifi.validPassword("") && FlipperWifi.validPassword("12345678") && FlipperWifi.validPassword("a".repeat(63)))
        assertTrue(FlipperWifi.validPassword("0123456789abcdef".repeat(4)))
        assertFalse(FlipperWifi.validPassword("short") || FlipperWifi.validPassword("z".repeat(64)))
    }
}
