package app.valence.widget

import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow

/** A widget's colours (ARGB, opaque; the background's transparency is separate). */
data class WidgetColors(val bg: Int, val text: Int, val text2: Int, val divider: Int)

/** The colours by day and by night; the home screen picks, so they follow the system without an update. */
data class WidgetLook(val day: WidgetColors, val night: WidgetColors) {
    constructor(both: WidgetColors) : this(both, both)
}

/** Picking readable colours to go with album art or the wallpaper. Plain integer maths, no Android. */
object Tones {
    private const val INK = 0xFF16181D.toInt()
    private const val WHITE = 0xFFFFFFFF.toInt()

    /** The colour an image is mostly made of, leaning to colourful ones over greys; null if it has no opaque pixels. */
    fun dominant(pixels: IntArray): Int? {
        // 4 bits a channel: close shades count together.
        val n = IntArray(4096)
        val r = LongArray(4096)
        val g = LongArray(4096)
        val b = LongArray(4096)
        for (p in pixels) {
            if (p ushr 24 < 128) continue
            val pr = p shr 16 and 0xFF
            val pg = p shr 8 and 0xFF
            val pb = p and 0xFF
            val k = (pr shr 4 shl 8) or (pg shr 4 shl 4) or (pb shr 4)
            n[k]++
            r[k] += pr.toLong()
            g[k] += pg.toLong()
            b[k] += pb.toLong()
        }
        var best = -1
        var bestScore = 0.0
        for (k in n.indices) {
            if (n[k] == 0) continue
            val hi = max(k shr 8, max(k shr 4 and 15, k and 15))
            val lo = min(k shr 8, min(k shr 4 and 15, k and 15))
            val score = n[k] * (0.4 + (hi - lo) / 15.0)
            if (score > bestScore) { bestScore = score; best = k }
        }
        if (best < 0) return null
        return rgb((r[best] / n[best]).toInt(), (g[best] / n[best]).toInt(), (b[best] / n[best]).toInt())
    }

    /** Colours on [bg]: text in [accent] when that's readable there, else white or ink. */
    fun on(bg: Int, accent: Int? = null): WidgetColors {
        val base = bg or (0xFF shl 24)
        val text = accent?.or(0xFF shl 24)?.takeIf { contrast(it, base) >= 4.5 }
            ?: if (contrast(WHITE, base) >= contrast(INK, base)) WHITE else INK
        return WidgetColors(base, text, mix(text, base, 0.25), mix(text, base, 0.8))
    }

    fun contrast(a: Int, b: Int): Double {
        val x = luminance(a)
        val y = luminance(b)
        return (max(x, y) + 0.05) / (min(x, y) + 0.05)
    }

    private fun luminance(c: Int): Double {
        fun lin(v: Int): Double = (v / 255.0).let { if (it <= 0.03928) it / 12.92 else ((it + 0.055) / 1.055).pow(2.4) }
        return 0.2126 * lin(c shr 16 and 0xFF) + 0.7152 * lin(c shr 8 and 0xFF) + 0.0722 * lin(c and 0xFF)
    }

    /** [a] with [t] (0..1) of [b] mixed in. */
    fun mix(a: Int, b: Int, t: Double): Int {
        fun ch(shift: Int) = ((a shr shift and 0xFF) * (1 - t) + (b shr shift and 0xFF) * t).toInt()
        return rgb(ch(16), ch(8), ch(0))
    }

    private fun rgb(r: Int, g: Int, b: Int): Int = (0xFF shl 24) or (r shl 16) or (g shl 8) or b
}
