package network.hone.app.service

import network.hone.app.sound.MicSync
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** The microphone is for while HONE is on screen; background listening only when the owner opted in. */
class MicPrivacyTest {
    private val manifest = File("src/main/AndroidManifest.xml").readText()
    private val langs = Regex("<locale android:name=\"([^\"]+)\"")
        .findAll(File("src/main/res/xml/locales_config.xml").readText()).map { it.groupValues[1] }.toList()

    @Test fun micOnlyOnScreenUnlessOptedIn() {
        assertTrue(MicSync.mayOpenMic(enabled = true, hasPermission = true, onScreen = true))
        assertFalse(MicSync.mayOpenMic(enabled = true, hasPermission = true, onScreen = false))   // closed, background, screen off
        assertTrue(MicSync.mayOpenMic(enabled = true, hasPermission = true, onScreen = false, background = true))
        assertFalse(MicSync.mayOpenMic(enabled = false, hasPermission = true, onScreen = true, background = true))   // switch off
        assertFalse(MicSync.mayOpenMic(enabled = true, hasPermission = false, onScreen = true, background = true))
    }

    @Test fun microphoneServiceTypeOnlyForTheOptIn() {
        assertFalse(MicSync.wantsMicType(enabled = true, hasPermission = true, background = false))
        assertFalse(MicSync.wantsMicType(enabled = false, hasPermission = true, background = true))
        assertTrue(MicSync.wantsMicType(enabled = true, hasPermission = true, background = true))
    }

    @Test fun turnAppOffReceiverIsPrivate() {
        val at = manifest.indexOf("android:name=\".service.AppOff\$Receiver\"")
        assertTrue(at > 0)
        assertTrue(manifest.substring(at, manifest.indexOf("/>", at)).contains("android:exported=\"false\""))
    }

    @Test fun everyMicStringShipsInEveryAppLanguage() {
        fun names(dir: String) = Regex("<string name=\"([^\"]+)\"")
            .findAll(File("src/main/res/$dir/strings_mic.xml").readText()).map { it.groupValues[1] }.toSet()
        val en = names("values")
        assertTrue(en.containsAll(listOf("nt_turn_app_off", "bg_title", "sound_notice")))
        assertEquals(listOf("en", "es", "pt", "fr", "de", "zh", "ar"), langs)
        langs.filter { it != "en" }.forEach { assertEquals(it, en, names("values-$it")) }
    }
}
