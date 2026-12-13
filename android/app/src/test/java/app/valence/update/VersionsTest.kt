package app.valence.update

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VersionsTest {
    @Test
    fun ordersNightliesAndReleases() {
        assertTrue(Versions.isNewer("0.1.0-nightly.20261211", "0.1.0-nightly.20261210"))
        assertFalse(Versions.isNewer("0.1.0-nightly.20261210", "0.1.0-nightly.20261210"))
        assertFalse(Versions.isNewer("0.1.0-nightly.20991231", "0.1.0"))
        assertTrue(Versions.isNewer("0.1.10", "0.1.9"))
        assertTrue(Versions.isNewer("0.1.0-nightly.20261211", "my-build"))
        assertFalse(Versions.isNewer("0.1", "0.1.0"))
    }

    @Test
    fun picksThisPhonesApk() {
        val assets = listOf(
            Asset("Valence-Setup-0.1.0-nightly.20261211.exe", "u1", 1, null),
            Asset("Valence-0.1.0-nightly.20261211-x86.apk", "u2", 2, null),
            Asset("Valence-0.1.0-nightly.20261211-arm.apk", "u3", 3, "ab"),
        )
        val arm = Versions.pick(assets, "arm64-v8a")!!
        assertEquals("0.1.0-nightly.20261211", arm.version)
        assertEquals("u3", arm.url)
        assertEquals("ab", arm.sha256)
        assertEquals("u2", Versions.pick(assets, "x86_64")!!.url)
        assertNull(Versions.pick(assets.take(1), "arm64-v8a"))
    }
}
