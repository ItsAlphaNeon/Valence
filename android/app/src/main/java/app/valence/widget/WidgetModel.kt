package app.valence.widget

import kotlin.math.max
import kotlin.math.min

/** Musicolet's three widgets: "Simple", "Advanced" and "Current queue". */
enum class WidgetKind { Simple, Player, Queue }

enum class WidgetTheme(val key: String) {
    Light("light"), Dark("dark"), System("system"), AlbumArt("art"), Wallpaper("wallpaper");

    companion object {
        fun of(key: String?): WidgetTheme = entries.firstOrNull { it.key == key } ?: System
    }
}

/** Which of the optional parts a widget shows. The playback buttons and the title are always there. */
data class WidgetParts(val art: Boolean = true, val favorite: Boolean = true, val playlists: Boolean = true, val seek: Boolean = false)

/** The widget settings, shared by every placed widget (as in Musicolet); the parts are per kind. */
data class WidgetOptions(
    val theme: WidgetTheme = WidgetTheme.System,
    /** 0 = solid, 100 = only the text and buttons show. */
    val transparency: Int = 10,
    val parts: Map<WidgetKind, WidgetParts> = WidgetKind.entries.associateWith { WidgetParts() },
) {
    fun partsOf(kind: WidgetKind): WidgetParts = parts[kind] ?: WidgetParts()

    /** The background's alpha, 0..255. */
    val alpha: Int get() = 255 - transparency.coerceIn(0, 100) * 255 / 100
}

data class WidgetSong(val id: Long, val title: String, val artist: String, val durationMs: Long, val hasArt: Boolean)

/** Everything the widgets show. [rows] is the part of the queue the list holds, starting at position [first]. */
data class WidgetState(
    val song: WidgetSong? = null,
    val playing: Boolean = false,
    val liked: Boolean = false,
    val index: Int = -1,
    val total: Int = 0,
    val first: Int = 0,
    val rows: List<WidgetSong> = emptyList(),
    /** Changes when the art's file did, though the song is the same. */
    val artKey: String = "",
)

/**
 * Which songs of a queue of [total] go in the widget's list. The whole widget travels to the home
 * screen as one message with a size limit, so a long queue is cut to a stretch around song [index].
 * It moves in steps: most song changes leave the list as it was.
 */
fun queueWindow(total: Int, index: Int, size: Int = 100, step: Int = 25): IntRange {
    if (total <= size) return 0 until total
    val first = ((index.coerceIn(0, total - 1) / step - 1) * step).coerceIn(0, total - size)
    return first until first + size
}

/** How a widget of some size is laid out: what fits, and how tall. Two sizes with the same spec look the same. */
data class WidgetSpec(
    /** The player panel's height, dp. */
    val panel: Int,
    /** The art's side, dp; 0 = no art. */
    val art: Int,
    val title: Boolean,
    val artist: Boolean,
    val previous: Boolean,
    val favorite: Boolean,
    val playlists: Boolean,
    val seek: Boolean,
    /** The queue's rows that fit, for Android 11's fixed list; 0 = no queue panel. */
    val rows: Int,
)

/** The smallest space a button gets before something is left out, dp. */
private const val BUTTON = 32

/** Lays out [kind] in [width] x [height] dp (0 = unknown: a usual size). Optional parts that don't fit are left out. */
fun widgetSpec(kind: WidgetKind, width: Int, height: Int, parts: WidgetParts): WidgetSpec {
    val w = if (width > 0) width else 320
    return when (kind) {
        WidgetKind.Simple -> {
            val panel = min(if (height > 0) height else 64, 64).coerceAtLeast(32)
            WidgetSpec(
                panel = panel, art = if (parts.art) max(24, panel - 16) else 0, title = true, artist = panel >= 44,
                previous = w >= 170, favorite = false, playlists = false, seek = false, rows = 0,
            )
        }
        WidgetKind.Player -> {
            val panel = min(if (height > 0) height else 72, 72).coerceAtLeast(32)
            controls(w, panel, artist = false, rows = 0, parts)
        }
        WidgetKind.Queue -> {
            val h = if (height > 0) height else 260
            val room = h - QUEUE_PANEL - QUEUE_GAP - QUEUE_HEADER
            // Less than two rows isn't a list; the player gets the space instead.
            val rows = if (room >= 2 * QUEUE_ROW) room / QUEUE_ROW else 0
            controls(w, min(h, QUEUE_PANEL).coerceAtLeast(32), artist = h >= 88, rows, parts)
        }
    }
}

private const val QUEUE_PANEL = 100
private const val QUEUE_GAP = 4
private const val QUEUE_HEADER = 36
const val QUEUE_ROW = 44

private fun controls(w: Int, panel: Int, artist: Boolean, rows: Int, parts: WidgetParts): WidgetSpec {
    val title = panel >= 56
    val margin = 28 // the panel's side padding
    var art = if (parts.art) max(24, panel - if (panel > 72) 24 else 20) else 0
    if (w - margin - art - 8 < 3 * BUTTON) art = 0
    var left = (w - margin - (if (art > 0) art + 8 else 0)) / BUTTON - 3
    // What goes first when it's narrow: seeking, then playlists, then the favorite button.
    val favorite = parts.favorite && left >= 1
    if (favorite) left--
    val playlists = parts.playlists && left >= 1
    if (playlists) left--
    val seek = parts.seek && left >= 2
    return WidgetSpec(panel, art, title, artist, previous = true, favorite, playlists, seek, rows)
}
