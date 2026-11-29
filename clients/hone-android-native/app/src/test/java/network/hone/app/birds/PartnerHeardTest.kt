package network.hone.app.birds

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PartnerHeardTest {
    private fun row(vararg kv: Pair<String, Any?>) =
        mapOf<String, Any?>("t" to 1_763_830_000_123L, "conf" to 82, "src" to "passive", "via" to "birderlands") + kv

    @Test fun speciesRowIsKeptAndMinuteRounded() {
        val j = PartnerHeard.parse(row("name" to "Turdus grayi", "cell" to "8966d8a2a2bffff"))
        assertNotNull(j)
        assertEquals(1_763_829_960_000L, j!!.getLong("t"))
        assertEquals("species", j.getString("level"))
        assertEquals("8966d8a2a2bffff", j.getString("cell"))
    }

    @Test fun genusAndGroupRows() {
        assertNotNull(PartnerHeard.parse(row("name" to "Turdus", "level" to "genus")))
        assertNotNull(PartnerHeard.parse(row("name" to "parrots", "level" to "group")))
        assertNull(PartnerHeard.parse(row("name" to "pigeons", "level" to "group")))      // not a Hone group key
        assertNull(PartnerHeard.parse(row("name" to "Turdus", "level" to "species")))     // a genus sent as species
    }

    @Test fun badRowsAreRefusedNotRetried() {
        assertNull(PartnerHeard.parse(row("name" to "Turdus grayi", "via" to "someone-else")))
        assertNull(PartnerHeard.parse(row("name" to "Turdus grayi", "src" to "radio")))
        assertNull(PartnerHeard.parse(row("name" to "Turdus grayi", "conf" to 140)))
        assertNull(PartnerHeard.parse(row("name" to null)))
    }

    @Test fun bothPartnersAreOnTheAllowlist() {
        assertNotNull(PartnerHeard.parse(row("name" to "Turdus grayi", "via" to "birderlands")))
        assertNotNull(PartnerHeard.parse(row("name" to "Turdus grayi", "via" to "fieldwork_scout")))
        assertTrue(HubPartners.viaAllowed("birderlands"))
        assertTrue(HubPartners.viaAllowed("fieldwork_scout"))
        assertFalse(HubPartners.viaAllowed("someone-else"))
    }
}
