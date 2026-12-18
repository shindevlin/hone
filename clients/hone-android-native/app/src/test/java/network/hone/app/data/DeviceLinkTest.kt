package network.hone.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class DeviceLinkTest {
    private val key = "0123456789abcdef".repeat(4)
    private fun body(seat: String, stake: Long = 50_000_000_000, approved: Boolean = false) =
        """{"seat":"$seat","approved":$approved,"expires_in":599,"stake":$stake}"""

    @Test fun readsWhatTheOwnerApproves() {
        assertEquals(DeviceLink.Ask("josh@$key", false, 50_000_000_000), DeviceLink.read("josh", body("josh@$key")))
        assertEquals("0123 4567 89ab cdef", DeviceLink.check("josh@$key"))
        assertEquals("AB23CD45", DeviceLink.clean(" ab23-cd45"))
    }

    @Test fun refusesAnythingThatIsNotThisAccountsDevice() {
        for (seat in listOf("sam@$key", "josh", "josh@", "josh@${key}0", "josh@${key.uppercase()}", "josh2@$key"))
            assertThrows(seat, IllegalArgumentException::class.java) { DeviceLink.read("josh", body(seat)) }
        assertThrows(IllegalArgumentException::class.java) { DeviceLink.read("josh", body("josh@$key", stake = 0)) }
    }
}
