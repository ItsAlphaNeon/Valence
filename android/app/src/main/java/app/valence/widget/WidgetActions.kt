package app.valence.widget

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import app.valence.ValenceApp
import app.valence.data.Db
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Taps on a widget. The app may not be running: a tap starts it, and the last queue is loaded
 * first. Each does what the same button in the app does, through the same [app.valence.playback.Playback].
 */
class WidgetActions : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext as ValenceApp
        val pending = goAsync()
        app.scope.launch(Dispatchers.Main) {
            try {
                // The system gives a tap 10 seconds.
                withTimeoutOrNull(8_000) { perform(app, intent) } ?: Log.w("ValenceWidgets", "${intent.action} took too long")
            } catch (e: Exception) {
                Log.w("ValenceWidgets", "${intent.action} failed", e)
            } finally {
                pending.finish()
            }
        }
    }

    private suspend fun perform(app: ValenceApp, intent: Intent) {
        val pb = app.playback
        val wasReady = pb.ready.value
        pb.awaitRestored()
        if (pb.queue.value.isEmpty()) {
            app.widgets.update() // the songs are gone since it was drawn
            return
        }
        when (intent.action) {
            TOGGLE -> {
                val play = !pb.isPlaying.value
                pb.toggle()
                if (play) started(app)
            }
            NEXT -> pb.next()
            PREVIOUS -> pb.previous()
            REWIND -> pb.player.seekBack()
            FORWARD -> pb.player.seekForward()
            FAVORITE -> pb.current.value?.let { t ->
                val liked = withContext(Dispatchers.IO) { app.library.isLiked("t", t.trackKey) }
                val version = app.db.version(Db.Topic.Favorites)
                val before = version.value
                app.sync.setTrackLiked(t, !liked)
                withTimeoutOrNull(3_000) { version.first { it != before } }
            }
            PLAY_AT -> {
                // The queue may have changed since the list was drawn: play the song that was tapped.
                val id = intent.getLongExtra(EXTRA_TRACK, -1)
                val index = intent.getIntExtra(EXTRA_INDEX, -1)
                val at = if (pb.queue.value.getOrNull(index)?.id == id) index else pb.queue.value.indexOfFirst { it.id == id }
                if (at >= 0) {
                    pb.playAt(at)
                    started(app)
                }
            }
        }
        // Without this the phone may put the app back to sleep before the change is saved and drawn.
        if (!wasReady) {
            pb.persist()
            delay(400)
        }
    }

    /** Waits for the music to start: from then on the playback service keeps the app running. */
    private suspend fun started(app: ValenceApp) {
        withTimeoutOrNull(5_000) { app.playback.isPlaying.first { it } }
    }

    companion object {
        const val TOGGLE = "app.valence.widget.TOGGLE"
        const val NEXT = "app.valence.widget.NEXT"
        const val PREVIOUS = "app.valence.widget.PREVIOUS"
        const val REWIND = "app.valence.widget.REWIND"
        const val FORWARD = "app.valence.widget.FORWARD"
        const val FAVORITE = "app.valence.widget.FAVORITE"
        const val PLAY_AT = "app.valence.widget.PLAY_AT"
        const val EXTRA_INDEX = "index"
        const val EXTRA_TRACK = "track"
    }
}
