package app.valence.widget

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WidgetColorsTest {
    private fun c(rgb: Int) = rgb or (0xFF shl 24)

    @Test
    fun picksTheMainColour() {
        assertEquals(c(0x90E0A0), Tones.dominant(IntArray(100) { if (it < 70) c(0x90E0A0) else c(0x202020) }))
        // A bit less of a strong colour still beats grey.
        assertEquals(c(0xD02020), Tones.dominant(IntArray(100) { if (it < 55) c(0x808080) else c(0xD02020) }))
    }

    @Test
    fun ignoresTransparentPixels() {
        assertNull(Tones.dominant(IntArray(10) { 0x00FF0000 }))
        assertEquals(c(0x0000F0), Tones.dominant(IntArray(10) { if (it == 0) c(0x0000F0) else 0x00FF0000 }))
        assertNull(Tones.dominant(IntArray(0)))
    }

    @Test
    fun textIsReadableOnAnyBackground() {
        for (r in 0..255 step 17) for (g in 0..255 step 17) for (b in 0..255 step 17) {
            val bg = c((r shl 16) or (g shl 8) or b)
            val look = Tones.on(bg)
            assertTrue(Integer.toHexString(bg), Tones.contrast(look.text, bg) >= 4.0)
        }
    }

    @Test
    fun keepsAnAccentOnlyWhenReadable() {
        assertEquals(c(0xFF6B2C), Tones.on(c(0x000000), c(0xFF6B2C)).text)
        assertTrue(Tones.on(c(0xFF6B2C), c(0xFF7030)).text != c(0xFF7030))
    }
}
