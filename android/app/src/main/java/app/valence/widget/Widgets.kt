package app.valence.widget

import android.app.WallpaperManager
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.SizeF
import android.widget.RemoteViews
import androidx.core.os.BundleCompat
import app.valence.ValenceApp
import app.valence.data.Db
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * Keeps the placed widgets up to date. The player, favorites and widget settings are watched only
 * while there's a widget to update, and one is only sent when it looks different; nothing polls or wakes
 * the phone.
 */
class Widgets(private val app: ValenceApp) {
    val prefs = WidgetPrefs(app)
    private val manager: AppWidgetManager? = AppWidgetManager.getInstance(app)
    val source = WidgetSource(app)
    val renderer = WidgetRenderer(app)

    /** The placed widgets' ids; empty until first looked up. */
    private val placed = MutableStateFlow<Map<Int, WidgetKind>>(emptyMap())
    private val wallpaper = MutableStateFlow(0)

    private data class Shown(val state: WidgetState, val look: WidgetLook, val options: WidgetOptions, val specs: List<WidgetSpec>)

    private val shown = HashMap<Int, Shown>()
    private val lock = Mutex()

    init {
        app.scope.launch(Dispatchers.IO) {
            findPlaced()
            placed.map { it.isNotEmpty() }.distinctUntilChanged().collectLatest { any -> if (any) watch() }
        }
    }

    private suspend fun watch() {
        val pb = app.playback
        val listener = WallpaperManager.OnColorsChangedListener { _, which -> if (which and WallpaperManager.FLAG_SYSTEM != 0) wallpaper.value++ }
        val wm = app.getSystemService(WallpaperManager::class.java)
        runCatching { wm?.addOnColorsChangedListener(listener, Handler(Looper.getMainLooper())) }
        fun looks() = Triple(app.prefs.theme.value, prefs.options.value, wallpaper.value)
        var looks = looks()
        try {
            merge(
                pb.ready, pb.current, pb.isPlaying, pb.queue, pb.index, app.db.version(Db.Topic.Favorites),
                app.prefs.theme.flow, prefs.options, wallpaper, placed,
            ).conflate().collect {
                // One change (a new song, say) arrives as several; they settle within a moment.
                delay(SETTLE_MS)
                // Until the player has its queue back, only the widgets' looks can change (their settings open without it).
                if (!pb.ready.value && looks() == looks) return@collect
                looks = looks()
                update()
            }
        } finally {
            runCatching { wm?.removeOnColorsChangedListener(listener) }
        }
    }

    private fun findPlaced() {
        val m = manager ?: return
        placed.value = buildMap {
            for ((kind, cls) in PROVIDERS) for (id in m.getAppWidgetIds(ComponentName(app, cls))) put(id, kind)
        }
    }

    /**
     * Brings every widget up to date. [redraw]: ids to send in full even if nothing changed (the
     * system asked for them, or their size changed).
     */
    suspend fun update(redraw: Set<Int> = emptySet()) = withContext(Dispatchers.IO) {
        lock.withLock {
            if (redraw.isNotEmpty()) findPlaced()
            val m = manager ?: return@withLock
            val ids = placed.value
            shown.keys.retainAll(ids.keys)
            if (ids.isEmpty()) return@withLock
            val state = source.state()
            val art = source.art(state)
            val o = prefs.options.value
            val look = source.look(o.theme, art)
            for ((id, kind) in ids) {
                val sizes = sizes(m.getAppWidgetOptions(id))
                val parts = o.partsOf(kind)
                val specs = sizes.map { widgetSpec(kind, it.width.toInt(), it.height.toInt(), parts) }
                val now = Shown(state, look, o, specs)
                if (id !in redraw && shown[id] == now) continue
                try {
                    val views = specs.distinct().associateWith { renderer.render(kind, state, art.bitmap, look, o, it) }
                    m.updateAppWidget(id, views.values.singleOrNull() ?: bySize(sizes, specs, views))
                    shown[id] = now
                } catch (e: Exception) {
                    // The home screen refuses what's too big; the next change tries again.
                    Log.w("ValenceWidgets", "Couldn't update widget $id", e)
                    shown.remove(id)
                }
            }
        }
    }

    /** A widget seen at several sizes (portrait and landscape, a fold's two screens) carries a layout for each. */
    private fun bySize(sizes: List<SizeF>, specs: List<WidgetSpec>, views: Map<WidgetSpec, RemoteViews>): RemoteViews =
        if (Build.VERSION.SDK_INT >= 31) RemoteViews(sizes.zip(specs).associate { (size, spec) -> size to views.getValue(spec) })
        else RemoteViews(views.getValue(specs.last()), views.getValue(specs.first())) // landscape, portrait

    private fun sizes(o: Bundle?): List<SizeF> {
        if (Build.VERSION.SDK_INT >= 31 && o != null) {
            val list = BundleCompat.getParcelableArrayList(o, AppWidgetManager.OPTION_APPWIDGET_SIZES, SizeF::class.java)
            // 16 is the most a widget may carry.
            if (!list.isNullOrEmpty()) return list.distinct().take(16)
        }
        fun dp(key: String) = (o?.getInt(key) ?: 0).toFloat()
        return listOf(
            SizeF(dp(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH), dp(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT)), // portrait
            SizeF(dp(AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH), dp(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT)), // landscape
        ).distinct()
    }

    /** A provider heard from the system: [redraw] these, and look again at which widgets there are. */
    internal fun onProvider(receiver: BroadcastReceiver, redraw: Set<Int>) {
        val pending = receiver.goAsync()
        app.scope.launch(Dispatchers.IO) {
            try {
                if (redraw.isEmpty()) findPlaced() else update(redraw)
            } catch (e: Exception) {
                Log.w("ValenceWidgets", "Couldn't update the widgets", e)
            } finally {
                pending.finish()
            }
        }
    }

    companion object {
        private const val SETTLE_MS = 60L
        private val PROVIDERS = mapOf(
            WidgetKind.Simple to SimpleWidget::class.java,
            WidgetKind.Player to PlayerWidget::class.java,
            WidgetKind.Queue to QueueWidget::class.java,
        )

        fun kindOf(className: String?): WidgetKind? = PROVIDERS.entries.firstOrNull { it.value.name == className }?.key
    }
}

/** The system's side of a widget: placed, resized, removed. The drawing is [Widgets]' job. */
abstract class ValenceWidget : AppWidgetProvider() {
    private fun widgets(context: Context) = (context.applicationContext as ValenceApp).widgets

    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) = widgets(context).onProvider(this, ids.toSet())

    override fun onAppWidgetOptionsChanged(context: Context, manager: AppWidgetManager, id: Int, options: Bundle?) = widgets(context).onProvider(this, setOf(id))

    override fun onDeleted(context: Context, ids: IntArray) = widgets(context).onProvider(this, emptySet())
}

class SimpleWidget : ValenceWidget()
class PlayerWidget : ValenceWidget()
class QueueWidget : ValenceWidget()
