package app.valence.widget

import android.app.WallpaperManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import app.valence.ValenceApp
import app.valence.art.ArtStore
import app.valence.art.TrackArt
import app.valence.data.Track
import app.valence.playback.QueueStore
import app.valence.playback.resumeIndex
import app.valence.ui.components.line2
import app.valence.ui.theme.DEFAULT_ACCENT
import app.valence.ui.theme.Palette
import app.valence.ui.theme.palette
import androidx.compose.ui.graphics.toArgb

/** Reads what the widgets show: the player's state, the art and the colours. Call off the main thread. */
class WidgetSource(private val app: ValenceApp) {

    fun state(): WidgetState {
        val pb = app.playback
        if (!pb.ready.value) return saved()
        val queue = pb.queue.value
        val current = pb.current.value
        return state(queue, pb.index.value, current, pb.isPlaying.value)
    }

    /**
     * The last queue as it's saved, for a widget drawn before the player has loaded it (after a
     * restart or an app update). Only reads: loading it into the player waits until it's asked for.
     */
    private fun saved(): WidgetState {
        val q = QueueStore(app.filesDir).load().current ?: return WidgetState()
        val byPath = app.library.tracksByPaths(q.paths)
        val tracks = q.paths.mapNotNull { byPath[it] }
        val index = q.resumeIndex(tracks)
        return state(tracks, index, tracks.getOrNull(index), playing = false)
    }

    private fun state(queue: List<Track>, index: Int, current: Track?, playing: Boolean): WidgetState {
        if (current == null) return WidgetState()
        val window = queueWindow(queue.size, index)
        return WidgetState(
            song = current.toWidget(),
            playing = playing,
            liked = app.library.isLiked("t", current.trackKey),
            index = index,
            total = queue.size,
            first = window.first,
            rows = queue.slice(window).map { it.toWidget() },
            artKey = if (current.hasArt) ArtStore.cacheKey(TrackArt(current.id, thumb = true)) else "",
        )
    }

    private fun Track.toWidget() = WidgetSong(id, title, line2(), durationMs, hasArt)

    // ---- Art -----------------------------------------------------------------------------------

    class Art(val key: String, val bitmap: Bitmap?, val dominant: Int?)

    @Volatile private var lastArt = Art("", null, null)

    /** The current song's art (the lists' small thumbnail), kept until the song changes. */
    fun art(s: WidgetState): Art {
        val id = s.song?.id
        if (id == null || s.artKey.isEmpty()) return Art("", null, null)
        lastArt.let { if (it.key == s.artKey) return it }
        val bmp = runCatching { ArtStore.thumbFile(id)?.let { BitmapFactory.decodeFile(it.path) } }.getOrNull()
        val dominant = bmp?.let {
            val small = Bitmap.createScaledBitmap(it, 48, 48, true)
            val px = IntArray(48 * 48)
            small.getPixels(px, 0, 48, 0, 0, 48, 48)
            Tones.dominant(px)
        }
        return Art(s.artKey, bmp, dominant).also { lastArt = it }
    }

    // ---- Colours -------------------------------------------------------------------------------

    fun look(theme: WidgetTheme, art: Art): WidgetLook {
        // The black theme is a kind of dark: the widgets follow it.
        val dark = colors(palette(if (app.prefs.theme.value == "black") "black" else "dark", true, DEFAULT_ACCENT))
        val light = colors(palette("light", false, DEFAULT_ACCENT))
        return when (theme) {
            WidgetTheme.Light -> WidgetLook(light)
            WidgetTheme.Dark -> WidgetLook(dark)
            WidgetTheme.System -> WidgetLook(light, dark)
            WidgetTheme.AlbumArt -> art.dominant?.let { WidgetLook(Tones.on(it)) } ?: WidgetLook(light, dark)
            WidgetTheme.Wallpaper -> wallpaper() ?: WidgetLook(light, dark)
        }
    }

    private fun colors(p: Palette) = WidgetColors(p.bg.toArgb(), p.text.toArgb(), p.text2.toArgb(), p.divider.toArgb())

    private fun wallpaper(): WidgetLook? {
        val wm = app.getSystemService(Context.WALLPAPER_SERVICE) as? WallpaperManager ?: return null
        val c = runCatching { wm.getWallpaperColors(WallpaperManager.FLAG_SYSTEM) }.getOrNull() ?: return null
        return WidgetLook(Tones.on(c.primaryColor.toArgb(), c.secondaryColor?.toArgb()))
    }
}
