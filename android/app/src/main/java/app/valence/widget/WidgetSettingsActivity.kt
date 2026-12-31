package app.valence.widget

import android.app.Activity
import android.appwidget.AppWidgetManager
import android.content.Intent
import android.os.Bundle
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.Checkbox
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.PrimaryTabRow
import androidx.compose.material3.Slider
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.valence.ValenceApp
import app.valence.data.Db
import app.valence.ui.components.RadioItem
import app.valence.ui.theme.LocalPalette
import app.valence.ui.theme.ValenceTheme
import app.valence.ui.theme.palette
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.withContext
import kotlin.math.roundToInt

/**
 * How the widgets look: Musicolet's widget settings, with the widget itself on the wallpaper above.
 * Opened from a widget's own menu on the home screen, and from Settings. Changes apply at once.
 */
class WidgetSettingsActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(SystemBarStyle.dark(0), SystemBarStyle.dark(0))
        super.onCreate(savedInstanceState)
        val app = application as ValenceApp
        val id = intent?.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, 0) ?: 0
        // Leaving this screen any way at all keeps a widget that was just placed.
        setResult(Activity.RESULT_OK, Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id))
        val kind = Widgets.kindOf(runCatching { AppWidgetManager.getInstance(this).getAppWidgetInfo(id)?.provider?.className }.getOrNull())
        setContent {
            val accent by app.prefs.accent.flow.collectAsStateWithLifecycle()
            ValenceTheme("dark", accent) { WidgetSettings(app, kind ?: WidgetKind.Player) { finish() } }
        }
    }
}

private val THEMES = listOf(
    WidgetTheme.Light to "Light theme",
    WidgetTheme.Dark to "Dark theme",
    WidgetTheme.System to "Match with system",
    WidgetTheme.AlbumArt to "Adapt from album art",
    WidgetTheme.Wallpaper to "Adapt from wallpaper",
)

private val KINDS = listOf(WidgetKind.Simple to "Simple", WidgetKind.Player to "Advanced", WidgetKind.Queue to "Current queue")

@Composable
private fun WidgetSettings(app: ValenceApp, first: WidgetKind, close: () -> Unit) {
    val pal = LocalPalette.current
    val prefs = app.widgets.prefs
    val o by prefs.options.collectAsState()
    var kind by remember { mutableStateOf(first) }
    val parts = o.partsOf(kind)
    fun set(p: WidgetParts) = prefs.set(o.copy(parts = o.parts + (kind to p)))

    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        Column(Modifier.fillMaxSize()) {
            // The preview sits on the bare wallpaper; the settings on a dark veil below it.
            Box(Modifier.fillMaxWidth().statusBarsPadding().padding(horizontal = 16.dp, vertical = 16.dp), contentAlignment = Alignment.Center) {
                Preview(app, kind, o, Modifier.widthIn(max = 420.dp).fillMaxWidth().height(if (kind == WidgetKind.Queue) 240.dp else 88.dp))
            }
            Box(Modifier.fillMaxWidth().weight(1f).background(Color.Black.copy(alpha = 0.78f)), contentAlignment = Alignment.TopCenter) {
                Column(Modifier.widthIn(max = 600.dp).fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding().padding(bottom = 88.dp)) {
                    Label("Widget theme")
                    Column(Modifier.padding(start = 12.dp)) { // in line with the checkboxes below
                        for ((t, label) in THEMES) RadioItem(label, o.theme == t) { prefs.set(o.copy(theme = t)) }
                    }
                    Label("Transparency")
                    Row(Modifier.padding(start = 24.dp, end = 24.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text("${o.transparency}%", Modifier.width(56.dp), style = TextStyle(fontSize = 16.sp), color = pal.text2)
                        Slider(o.transparency.toFloat(), { prefs.set(o.copy(transparency = it.roundToInt())) }, Modifier.weight(1f), valueRange = 0f..100f)
                    }
                    Spacer(Modifier.height(8.dp))
                    PrimaryTabRow(KINDS.indexOfFirst { it.first == kind }, containerColor = Color.Transparent, contentColor = pal.text) {
                        for ((k, label) in KINDS) Tab(kind == k, { kind = k }, text = { Text(label.uppercase(), letterSpacing = 1.sp) })
                    }
                    Spacer(Modifier.height(8.dp))
                    CheckItem("Album art", parts.art) { set(parts.copy(art = it)) }
                    if (kind != WidgetKind.Simple) {
                        CheckItem("Add to playlists", parts.playlists) { set(parts.copy(playlists = it)) }
                        CheckItem("Add/Remove favorite", parts.favorite) { set(parts.copy(favorite = it)) }
                        CheckItem("Fast-forward and rewind buttons", parts.seek) { set(parts.copy(seek = it)) }
                        Text(
                            "Buttons that don't fit a narrow widget are left out.",
                            Modifier.padding(start = 24.dp, end = 24.dp, top = 8.dp), style = TextStyle(fontSize = 14.sp), color = pal.text3,
                        )
                    }
                }
            }
        }
        FloatingActionButton(close, Modifier.align(Alignment.BottomEnd).navigationBarsPadding().padding(24.dp), containerColor = pal.text, contentColor = palette("dark", true, "").bg) {
            Icon(Icons.Rounded.Check, "Done")
        }
    }
}

@Composable
private fun Label(text: String) =
    Text(text, Modifier.padding(start = 24.dp, top = 20.dp, bottom = 6.dp), style = TextStyle(fontSize = 17.sp, fontWeight = FontWeight.Bold), color = LocalPalette.current.text)

@Composable
private fun CheckItem(text: String, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().height(48.dp).clickable { onChange(!on) }.padding(start = 12.dp, end = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Checkbox(on, onCheckedChange = null, Modifier.padding(start = 12.dp, end = 14.dp))
        Text(text, style = TextStyle(fontSize = 16.sp), color = LocalPalette.current.text)
    }
}

/** The widget as the home screen would draw it, with the current song. */
@Composable
private fun Preview(app: ValenceApp, kind: WidgetKind, o: WidgetOptions, modifier: Modifier) {
    val content by produceState<Pair<WidgetState, WidgetSource.Art>?>(null) {
        val pb = app.playback
        combine(pb.ready, pb.current, pb.isPlaying, pb.index, app.db.version(Db.Topic.Favorites)) { _ -> }.conflate().collect {
            value = withContext(Dispatchers.IO) { app.widgets.source.state().let { it to app.widgets.source.art(it) } }
        }
    }
    val (state, art) = content ?: return Box(modifier) {}
    val look by produceState<WidgetLook?>(null, o.theme, art) { value = withContext(Dispatchers.IO) { app.widgets.source.look(o.theme, art) } }
    val colors = look ?: return Box(modifier) {}
    val renderer = remember { WidgetRenderer(app, scrolls = false) }
    BoxWithConstraints(modifier) {
        val spec = widgetSpec(kind, maxWidth.value.toInt(), maxHeight.value.toInt(), o.partsOf(kind))
        AndroidView(::FrameLayout, Modifier.fillMaxSize()) { frame ->
            val views = renderer.render(kind, state, art.bitmap, colors, o, spec)
            val old = frame.getChildAt(0)
            // The same widget is updated in place, as on the home screen.
            if (old != null && frame.tag == kind) views.reapply(frame.context, old)
            else {
                frame.removeAllViews()
                frame.addView(views.apply(frame.context, frame), ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
                frame.tag = kind
            }
        }
    }
}
