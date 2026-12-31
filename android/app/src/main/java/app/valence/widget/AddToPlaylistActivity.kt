package app.valence.widget

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.valence.ValenceApp
import app.valence.ui.LocalUi
import app.valence.ui.UiActions
import app.valence.ui.screens.AddToPlaylistDialog
import app.valence.ui.theme.ValenceTheme

/** The app's "Add to playlists" dialog for the current song, over the home screen (a widget's button). */
class AddToPlaylistActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val app = application as ValenceApp
        setContent {
            val theme by app.prefs.theme.flow.collectAsStateWithLifecycle()
            val accent by app.prefs.accent.flow.collectAsStateWithLifecycle()
            val scope = rememberCoroutineScope()
            val ui = remember { UiActions(app, scope) }
            var asked by remember { mutableStateOf(false) }
            LaunchedEffect(Unit) {
                app.playback.awaitRestored()
                ui.addToPlaylist = app.playback.current.value?.let { listOf(it) }
                asked = true
            }
            // The dialog clears this when a playlist was picked or it was closed.
            val done = asked && ui.addToPlaylist == null
            LaunchedEffect(done) { if (done) finish() }
            ValenceTheme(theme, accent) {
                CompositionLocalProvider(LocalUi provides ui) { AddToPlaylistDialog() }
            }
        }
    }
}
