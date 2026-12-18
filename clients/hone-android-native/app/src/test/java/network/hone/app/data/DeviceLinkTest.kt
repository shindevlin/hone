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

    @Test fun otherJobsOnlyWhenTheChainOpensThem() {
        assertEquals(false, DeviceLink.read("josh", body("josh@$key")).rolesOpen)
        val open = """{"seat":"josh@$key","approved":true,"stake":0,"roles_open":true,"role_stake":7}"""
        assertEquals(DeviceLink.Ask("josh@$key", true, 0, true, 7), DeviceLink.read("josh", open))
        assertThrows(IllegalArgumentException::class.java) { DeviceLink.read("josh", open.replace("\"role_stake\":7", "\"role_stake\":0")) }
        assertEquals(listOf("clock", "storage", "miner"), DeviceLink.JOBS.map { it.first })
    }

    @Test fun refusesAnythingThatIsNotThisAccountsDevice() {
        for (seat in listOf("sam@$key", "josh", "josh@", "josh@${key}0", "josh@${key.uppercase()}", "josh2@$key"))
            assertThrows(seat, IllegalArgumentException::class.java) { DeviceLink.read("josh", body(seat)) }
        assertThrows(IllegalArgumentException::class.java) { DeviceLink.read("josh", body("josh@$key", stake = 0)) }
    }
}
