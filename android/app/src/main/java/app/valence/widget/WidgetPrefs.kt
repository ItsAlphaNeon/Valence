package app.valence.widget

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** The widget settings, in a file of their own. */
class WidgetPrefs(context: Context) {
    private val sp = context.getSharedPreferences("widgets", Context.MODE_PRIVATE)
    private val state = MutableStateFlow(read())
    val options: StateFlow<WidgetOptions> = state.asStateFlow()

    private fun read(): WidgetOptions {
        val d = WidgetOptions()
        return WidgetOptions(
            theme = WidgetTheme.of(sp.getString("theme", d.theme.key)),
            transparency = sp.getInt("transparency", d.transparency).coerceIn(0, 100),
            parts = WidgetKind.entries.associateWith { k ->
                val p = d.partsOf(k)
                WidgetParts(
                    art = sp.getBoolean("${k.name}.art", p.art),
                    favorite = sp.getBoolean("${k.name}.favorite", p.favorite),
                    playlists = sp.getBoolean("${k.name}.playlists", p.playlists),
                    seek = sp.getBoolean("${k.name}.seek", p.seek),
                )
            },
        )
    }

    fun set(o: WidgetOptions) {
        if (o == state.value) return
        state.value = o
        sp.edit().apply {
            putString("theme", o.theme.key)
            putInt("transparency", o.transparency)
            for ((k, p) in o.parts) {
                putBoolean("${k.name}.art", p.art)
                putBoolean("${k.name}.favorite", p.favorite)
                putBoolean("${k.name}.playlists", p.playlists)
                putBoolean("${k.name}.seek", p.seek)
            }
        }.apply()
    }
}
