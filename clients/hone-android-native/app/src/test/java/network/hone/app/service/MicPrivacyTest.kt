package network.hone.app.service

import network.hone.app.sound.MicSync
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** The microphone is for while HONE is on screen; nothing may hold it in the background. */
class MicPrivacyTest {
    private val manifest = File("src/main/AndroidManifest.xml").readText()

    @Test fun micOnlyOnScreenWithSwitchAndPermission() {
        assertTrue(MicSync.mayOpenMic(enabled = true, hasPermission = true, onScreen = true))
        assertFalse(MicSync.mayOpenMic(enabled = true, hasPermission = true, onScreen = false))   // closed, background, screen off
        assertFalse(MicSync.mayOpenMic(enabled = false, hasPermission = true, onScreen = true))   // switch off
        assertFalse(MicSync.mayOpenMic(enabled = true, hasPermission = false, onScreen = true))
    }

    // The background-listening design came back before through the microphone service type: keep it out.
    @Test fun noServiceHoldsTheMicrophoneType() {
        assertFalse(Regex("foregroundServiceType=\"[^\"]*microphone").containsMatchIn(manifest))
        assertFalse(manifest.contains("FOREGROUND_SERVICE_MICROPHONE"))
    }

    @Test fun turnAppOffReceiverIsPrivate() {
        val at = manifest.indexOf("android:name=\".service.AppOff\$Receiver\"")
        assertTrue(at > 0)
        assertTrue(manifest.substring(at, manifest.indexOf("/>", at)).contains("android:exported=\"false\""))
    }

    @Test fun everyMicStringShipsInSpanish() {
        fun names(f: String) = Regex("<string name=\"([^\"]+)\"").findAll(File(f).readText()).map { it.groupValues[1] }.toSet()
        val en = names("src/main/res/values/strings_mic.xml")
        assertTrue(en.contains("nt_turn_app_off"))
        org.junit.Assert.assertEquals(en, names("src/main/res/values-es/strings_mic.xml"))
    }
}
