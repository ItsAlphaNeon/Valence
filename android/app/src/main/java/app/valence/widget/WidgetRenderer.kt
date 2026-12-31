package app.valence.widget

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.os.Build
import android.util.TypedValue
import android.view.View
import android.widget.RemoteViews
import androidx.annotation.RequiresApi
import app.valence.MainActivity
import app.valence.R
import app.valence.ui.components.formatDuration

/**
 * Turns a [WidgetState] into the views a home screen shows. [scrolls]: the queue is a list that
 * scrolls; Android 11 can't, nor can a widget drawn inside the app (the settings' preview).
 */
class WidgetRenderer(private val context: Context, private val scrolls: Boolean = Build.VERSION.SDK_INT >= 31) {

    fun render(kind: WidgetKind, s: WidgetState, art: Bitmap?, look: WidgetLook, o: WidgetOptions, spec: WidgetSpec): RemoteViews {
        val v = RemoteViews(context.packageName, layout(kind))
        val empty = s.song == null
        val background = if (kind == WidgetKind.Queue) R.id.widget_player_bg else android.R.id.background
        v.setInt(background, "setImageAlpha", o.alpha)
        color(v, background, "setColorFilter", look) { it.bg }
        v.setOnClickPendingIntent(R.id.widget_root, openApp())

        height(v, R.id.widget_panel, spec.panel)
        v.setViewVisibility(R.id.widget_title, shown(spec.title))
        v.setTextViewText(R.id.widget_title, s.song?.title ?: "No songs in the queue")
        color(v, R.id.widget_title, "setTextColor", look) { it.text }
        if (kind != WidgetKind.Player) {
            v.setViewVisibility(R.id.widget_artist, shown(spec.artist))
            v.setTextViewText(R.id.widget_artist, s.song?.artist ?: "Tap to open Valence")
            color(v, R.id.widget_artist, "setTextColor", look) { it.text2 }
        }

        v.setViewVisibility(R.id.widget_art, shown(spec.art > 0))
        if (spec.art > 0) {
            size(v, R.id.widget_art, spec.art)
            if (art != null) v.setImageViewBitmap(R.id.widget_art, art) else v.setImageViewResource(R.id.widget_art, R.drawable.widget_no_art)
        }

        buttons(v, kind, s, look, overArt = spec.art > 0)
        v.setViewVisibility(R.id.widget_previous, shown(spec.previous))
        button(v, R.id.widget_previous, look, if (empty) openApp() else action(WidgetActions.PREVIOUS))
        button(v, R.id.widget_next, look, if (empty) openApp() else action(WidgetActions.NEXT))
        v.setOnClickPendingIntent(R.id.widget_play, if (empty) openApp() else action(WidgetActions.TOGGLE))
        if (kind == WidgetKind.Simple) {
            size(v, R.id.widget_play, if (spec.art > 0) spec.art else 48.coerceAtMost(spec.panel))
            // The veil that makes the button readable on the art; none without art.
            v.setInt(R.id.widget_play, "setBackgroundColor", if (spec.art > 0) VEIL else Color.TRANSPARENT)
        } else {
            v.setViewVisibility(R.id.widget_favorite, shown(spec.favorite))
            v.setOnClickPendingIntent(R.id.widget_favorite, if (empty) openApp() else action(WidgetActions.FAVORITE))
            v.setViewVisibility(R.id.widget_playlists, shown(spec.playlists))
            button(v, R.id.widget_playlists, look, if (empty) openApp() else addToPlaylists())
            v.setViewVisibility(R.id.widget_rewind, shown(spec.seek))
            button(v, R.id.widget_rewind, look, if (empty) openApp() else action(WidgetActions.REWIND))
            v.setViewVisibility(R.id.widget_forward, shown(spec.seek))
            button(v, R.id.widget_forward, look, if (empty) openApp() else action(WidgetActions.FORWARD))
        }
        if (kind == WidgetKind.Queue) queue(v, s, look, o, spec)
        return v
    }

    private fun buttons(v: RemoteViews, kind: WidgetKind, s: WidgetState, look: WidgetLook, overArt: Boolean) {
        v.setImageViewResource(R.id.widget_play, if (s.playing) R.drawable.ic_widget_pause else R.drawable.ic_widget_play)
        v.setContentDescription(R.id.widget_play, if (s.playing) "Pause" else "Play")
        if (kind == WidgetKind.Simple && overArt) v.setInt(R.id.widget_play, "setColorFilter", Color.WHITE)
        else color(v, R.id.widget_play, "setColorFilter", look) { it.text }
        if (kind == WidgetKind.Simple) return
        v.setImageViewResource(R.id.widget_favorite, if (s.liked) R.drawable.ic_widget_favorite else R.drawable.ic_widget_favorite_border)
        v.setContentDescription(R.id.widget_favorite, if (s.liked) "Remove from favorites" else "Add to favorites")
        color(v, R.id.widget_favorite, "setColorFilter", look) { it.text }
    }

    // ---- The queue -----------------------------------------------------------------------------

    private fun queue(v: RemoteViews, s: WidgetState, look: WidgetLook, o: WidgetOptions, spec: WidgetSpec) {
        val show = spec.rows > 0 && s.rows.isNotEmpty()
        v.setViewVisibility(R.id.widget_queue_panel, shown(show))
        if (!show) return
        v.setInt(R.id.widget_queue_bg, "setImageAlpha", o.alpha)
        color(v, R.id.widget_queue_bg, "setColorFilter", look) { it.bg }
        v.setTextViewText(R.id.widget_queue_title, "Current queue (${s.index + 1}/${s.total})")
        color(v, R.id.widget_queue_title, "setTextColor", look) { it.text2 }
        if (Build.VERSION.SDK_INT >= 31 && scrolls) {
            v.setViewVisibility(R.id.widget_rows, View.GONE)
            v.setViewVisibility(R.id.widget_list, View.VISIBLE)
            list(v, s, look)
        } else {
            v.removeAllViews(R.id.widget_rows)
            // It can't be scrolled, so it starts just above the playing song.
            val from = (s.index - s.first - 1).coerceIn(0, (s.rows.size - spec.rows).coerceAtLeast(0))
            for (i in from until (from + spec.rows).coerceAtMost(s.rows.size)) {
                v.addView(R.id.widget_rows, row(s, i, look).apply {
                    val at = PendingIntent.getBroadcast(context, i, rowIntent(s, i).setAction(WidgetActions.PLAY_AT).setClass(context, WidgetActions::class.java), IMMUTABLE)
                    setOnClickPendingIntent(R.id.widget_row, at)
                })
            }
        }
    }

    @RequiresApi(31)
    private fun list(v: RemoteViews, s: WidgetState, look: WidgetLook) {
        val items = RemoteViews.RemoteCollectionItems.Builder().setHasStableIds(true).setViewTypeCount(1)
        for (i in s.rows.indices) items.addItem((s.first + i).toLong(), row(s, i, look).apply { setOnClickFillInIntent(R.id.widget_row, rowIntent(s, i)) })
        v.setRemoteAdapter(R.id.widget_list, items.build())
        // Mutable: each row fills in which song it is.
        v.setPendingIntentTemplate(
            R.id.widget_list,
            PendingIntent.getBroadcast(context, 0, intent(WidgetActions.PLAY_AT), PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT),
        )
        v.setScrollPosition(R.id.widget_list, (s.index - s.first).coerceIn(0, s.rows.size - 1))
    }

    private fun row(s: WidgetState, i: Int, look: WidgetLook): RemoteViews {
        val song = s.rows[i]
        val current = s.first + i == s.index
        val v = RemoteViews(context.packageName, R.layout.widget_queue_row)
        v.setTextViewText(R.id.widget_row_title, if (current) bold(song.title) else song.title)
        v.setTextViewText(R.id.widget_row_artist, song.artist)
        v.setTextViewText(R.id.widget_row_duration, if (song.durationMs > 0) formatDuration(song.durationMs) else "")
        v.setTextViewText(R.id.widget_row_number, (s.first + i + 1).toString())
        // Always both: rows are reused as the list scrolls.
        v.setViewVisibility(R.id.widget_row_number, shown(!current))
        v.setViewVisibility(R.id.widget_row_playing, shown(current))
        color(v, R.id.widget_row_playing, "setColorFilter", look) { it.text }
        color(v, R.id.widget_row_title, "setTextColor", look) { it.text }
        color(v, R.id.widget_row_artist, "setTextColor", look) { it.text2 }
        color(v, R.id.widget_row_duration, "setTextColor", look) { it.text2 }
        color(v, R.id.widget_row_number, "setTextColor", look) { it.text2 }
        color(v, R.id.widget_row_divider, "setColorFilter", look) { it.divider }
        return v
    }

    private fun bold(s: String) = android.text.SpannableString(s).apply {
        setSpan(android.text.style.StyleSpan(android.graphics.Typeface.BOLD), 0, length, 0)
    }

    private fun rowIntent(s: WidgetState, i: Int) = Intent().putExtra(WidgetActions.EXTRA_INDEX, s.first + i).putExtra(WidgetActions.EXTRA_TRACK, s.rows[i].id)

    // ---- Helpers -------------------------------------------------------------------------------

    private fun layout(kind: WidgetKind) = when (kind) {
        WidgetKind.Simple -> R.layout.widget_simple
        WidgetKind.Player -> R.layout.widget_player
        WidgetKind.Queue -> R.layout.widget_queue
    }

    private fun shown(b: Boolean) = if (b) View.VISIBLE else View.GONE

    private fun button(v: RemoteViews, id: Int, look: WidgetLook, tap: PendingIntent) {
        color(v, id, "setColorFilter", look) { it.text }
        v.setOnClickPendingIntent(id, tap)
    }

    /** From Android 12 the home screen picks day or night itself; before, it's fixed when drawn. */
    private inline fun color(v: RemoteViews, id: Int, method: String, look: WidgetLook, pick: (WidgetColors) -> Int) {
        val day = pick(look.day)
        val night = pick(look.night)
        if (day == night) v.setInt(id, method, day)
        else if (Build.VERSION.SDK_INT >= 31) v.setColorInt(id, method, day, night)
        else {
            val dark = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
            v.setInt(id, method, if (dark) night else day)
        }
    }

    /** Android 11 can't resize a widget's views, so there they keep the layout's own sizes. */
    private fun height(v: RemoteViews, id: Int, dp: Int) {
        if (Build.VERSION.SDK_INT >= 31) v.setViewLayoutHeight(id, dp.toFloat(), TypedValue.COMPLEX_UNIT_DIP)
    }

    private fun size(v: RemoteViews, id: Int, dp: Int) {
        if (Build.VERSION.SDK_INT >= 31) v.setViewLayoutWidth(id, dp.toFloat(), TypedValue.COMPLEX_UNIT_DIP)
        height(v, id, dp)
    }

    private fun intent(action: String) = Intent(context, WidgetActions::class.java).setAction(action).addFlags(Intent.FLAG_RECEIVER_FOREGROUND)

    private fun action(action: String): PendingIntent = PendingIntent.getBroadcast(context, 0, intent(action), IMMUTABLE)

    private fun openApp(): PendingIntent = PendingIntent.getActivity(
        context, 1, Intent(context, MainActivity::class.java).putExtra(MainActivity.EXTRA_OPEN_PLAYER, true).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), IMMUTABLE,
    )

    private fun addToPlaylists(): PendingIntent = PendingIntent.getActivity(
        context, 2, Intent(context, AddToPlaylistActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK), IMMUTABLE,
    )

    private companion object {
        const val IMMUTABLE = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        const val VEIL = 0x66000000
    }
}
