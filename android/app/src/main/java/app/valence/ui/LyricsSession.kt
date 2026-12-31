package app.valence.ui

import android.net.Uri
import androidx.annotation.OptIn
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.text.input.TextFieldValue
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.extractor.DefaultExtractorsFactory
import androidx.media3.extractor.mp3.Mp3Extractor
import app.valence.ValenceApp
import app.valence.core.EditLine
import app.valence.core.LyricsDoc
import app.valence.data.Track
import app.valence.playback.Listens
import app.valence.tags.TagEdit
import app.valence.tags.TagField
import app.valence.tags.TagReader
import app.valence.tags.TagWriter
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * One song open in the lyrics editor: the text being edited and a small player of its own, so timing
 * a song never moves the queue. Kept outside the activity, so turning or unfolding the phone halfway
 * through a song loses nothing. Main thread only.
 */
@Stable
class LyricsSession private constructor(private val app: ValenceApp, val track: Track) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var original = ""

    var doc by mutableStateOf<LyricsDoc?>(null)
        private set
    /** The line "Set time" is for. */
    var selected by mutableStateOf<Long?>(null)
        private set
    /** True on the Simple page, where [text] is what counts. */
    var simple by mutableStateOf(false)
        private set
    var text by mutableStateOf(TextFieldValue(""))
    /** Why this file's lyrics can't be edited, or null. */
    var refused by mutableStateOf<String?>(null)
        private set
    var saving by mutableStateOf(false)
        private set
    /** Why the last save failed; the edits are still here. */
    var saveError by mutableStateOf<String?>(null)

    private class Step(val doc: LyricsDoc, val selected: Long?)
    private val undo = ArrayDeque<Step>()
    private var undoCount by mutableIntStateOf(0)
    val canUndo: Boolean get() = undoCount > 0

    init {
        scope.launch {
            val file = app.library.fileOf(track)
            val read = withContext(Dispatchers.IO) { TagWriter.unsupportedReason(file) to runCatching { TagReader.read(file).tags.lyrics } }
            refused = read.first ?: read.second.exceptionOrNull()?.let { "Can't read the file (${it.message})" }
            val d = LyricsDoc.parse(read.second.getOrNull())
            original = d.format()
            text = TextFieldValue(original)
            simple = d.lines.isEmpty()
            // Opened from the song that's playing, it starts where you're listening.
            val main = app.playback
            if (d.isTimed && main.current.value?.id == track.id) player.seekTo(main.positionMs)
            selected = (d.lines.getOrNull(d.lineAt(player.currentPosition)) ?: d.lines.firstOrNull { it.timeMs == null && it.text.isNotEmpty() } ?: d.lines.firstOrNull())?.id
            doc = d
        }
    }

    // ---- Playing the song ------------------------------------------------------------------------

    var playing by mutableStateOf(false)
        private set
    var playError by mutableStateOf<String?>(null)
        private set
    private var pausedMain = false
    val positionMs: Long get() = player.currentPosition
    val durationMs: Long get() = track.durationMs.takeIf { it > 0 } ?: player.duration.takeIf { it != C.TIME_UNSET } ?: 0

    @OptIn(UnstableApi::class)
    private val player: ExoPlayer = ExoPlayer.Builder(app)
        // An MP3's own seek table is only roughly right; times set after a jump have to be exact.
        .setMediaSourceFactory(DefaultMediaSourceFactory(app, DefaultExtractorsFactory().setMp3ExtractorFlags(Mp3Extractor.FLAG_ENABLE_INDEX_SEEKING)))
        .setAudioAttributes(AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MUSIC).build(), true)
        .setHandleAudioBecomingNoisy(true)
        .build()
        .apply {
            volume = Listens.gainFor(track, app.prefs.replayGain.value, app.prefs.preampDb.value.toDouble(), false).toFloat().coerceIn(0f, 1f)
            addListener(object : Player.Listener {
                override fun onIsPlayingChanged(isPlaying: Boolean) { playing = isPlaying }
                override fun onPlayerError(error: PlaybackException) { playError = "This song can't be played here (${error.errorCodeName.removePrefix("ERROR_CODE_").lowercase().replace('_', ' ')})" }
            })
            setMediaItem(MediaItem.fromUri(Uri.fromFile(app.library.fileOf(track))))
            prepare()
        }

    fun play() {
        val main = app.playback
        if (main.isPlaying.value) {
            main.player.pause()
            pausedMain = true
        }
        if (player.playbackState == Player.STATE_ENDED) player.seekTo(0)
        if (player.playbackState == Player.STATE_IDLE) { playError = null; player.prepare() }
        player.play()
    }
    fun pause() = player.pause()
    fun toggle() = if (player.playWhenReady && player.playbackState != Player.STATE_ENDED) pause() else play()
    fun seek(ms: Long) = player.seekTo(ms.coerceIn(0, durationMs.coerceAtLeast(0)))
    fun playFrom(line: EditLine) {
        selected = line.id
        seek(line.timeMs ?: return)
        play()
    }

    // ---- Editing ---------------------------------------------------------------------------------

    fun select(id: Long) { selected = id }

    private fun change(next: LyricsDoc, sel: Long? = selected) {
        val d = doc ?: return
        undo.addLast(Step(d, selected))
        if (undo.size > 300) undo.removeFirst()
        undoCount = undo.size
        doc = next
        selected = sel
    }
    fun undo() {
        val s = undo.removeLastOrNull() ?: return
        undoCount = undo.size
        doc = s.doc
        selected = s.selected
    }

    /** Gives [id] the time the song is at now, and moves on to the next line. */
    fun stamp(id: Long) {
        val d = doc ?: return
        val i = d.lines.indexOfFirst { it.id == id }
        if (i < 0) return
        change(d.setTime(id, positionMs), d.lines[d.next(i)].id)
    }
    /** What the line dialog's OK does: new words and time in one step. */
    fun update(id: Long, words: String, timeMs: Long?) {
        val d = doc ?: return
        val l = d.lines.firstOrNull { it.id == id } ?: return
        var n = d
        if (words.trim() != l.text) n = n.setText(id, words)
        if (timeMs != l.timeMs) n = n.setTime(id, timeMs)
        if (n !== d) change(n, id)
    }
    fun addAfter(id: Long?): EditLine? {
        val (d, line) = doc?.insertAfter(id) ?: return null
        change(d, line.id)
        return line
    }
    fun remove(id: Long) {
        val d = doc ?: return
        val i = d.lines.indexOfFirst { it.id == id }
        if (i >= 0) change(d.remove(id), (d.lines.getOrNull(i + 1) ?: d.lines.getOrNull(i - 1))?.id)
    }
    fun shiftAll(by: Long) { doc?.let { change(it.shiftAll(by)) } }

    fun showSimple(on: Boolean) {
        val d = doc ?: return
        if (on == simple) return
        if (on) text = TextFieldValue(d.format())
        else {
            val n = LyricsDoc.parse(text.text)
            if (n.format() != d.format()) {
                // Undo starts over: stepping back past typed words would wipe them.
                undo.clear()
                undoCount = 0
                doc = n
                selected = (n.lines.firstOrNull { it.timeMs == null && it.text.isNotEmpty() } ?: n.lines.firstOrNull())?.id
            }
        }
        simple = on
    }

    // ---- Saving ----------------------------------------------------------------------------------

    private fun result(): LyricsDoc = if (simple) LyricsDoc.parse(text.text) else doc ?: LyricsDoc.parse("")
    val dirty: Boolean get() = doc != null && result().format() != original
    /** Lines that would be saved without a time in otherwise timed lyrics. */
    val untimed: Int get() = doc?.untimed ?: 0

    fun save(ui: UiActions) {
        if (saving) return
        if (!dirty) return ui.closeLyricsEditor()
        pause()
        saving = true
        val lyrics = result().format()
        scope.launch {
            val r = runCatching { app.tagSaver.save(listOf(track), TagEdit(mapOf(TagField.LYRICS to lyrics))) }
            saving = false
            val why = r.exceptionOrNull()?.let { it.message ?: "The lyrics couldn't be saved" } ?: r.getOrNull()?.failures?.firstOrNull()?.reason
            if (why != null) { saveError = why; return@launch }
            if (r.getOrNull()?.saved?.isNotEmpty() == true) {
                app.playback.reloadEdited(setOf(track.id))
                app.cast.lyricsEdited(track.id)
            }
            ui.lyricsVersion++
            ui.closeLyricsEditor()
            ui.notice = Notice(if (lyrics.isEmpty()) "Lyrics removed" else "Lyrics saved")
        }
    }

    private fun close() {
        player.release()
        scope.cancel()
        if (pausedMain && !app.playback.isPlaying.value) app.playback.player.play()
    }

    companion object {
        /** The song open in the editor, if any; there's one at a time. */
        var open: LyricsSession? = null
            private set

        fun start(app: ValenceApp, track: Track): LyricsSession {
            end()
            return LyricsSession(app, track).also { open = it }
        }
        fun end() {
            open?.close()
            open = null
        }
    }
}
