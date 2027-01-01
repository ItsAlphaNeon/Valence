package app.valence.core

import java.util.Locale

/**
 * One line in the lyrics editor. [id] is stable while the editor is open; [timeMs] is null until the
 * line is timed (moving every line can take it below 0, which is written as 0); [words] is the text with
 * its word times (<mm:ss.xx>), kept while the words aren't edited, and [wordsAt] the line's time when
 * they were written: how far they have to move.
 */
data class EditLine(val id: Long, val timeMs: Long?, val text: String, val words: String? = null, val wordsAt: Long? = null) {
    /** A blank line without a time: space between verses. It can be given a time, but doesn't need one. */
    val isGap: Boolean get() = timeMs == null && text.isEmpty()
}

/**
 * What the lyrics editor works on: LRC text as lines that may or may not have a time yet, and back.
 * [head] holds tags such as [ar:…], written back as they were. Every edit returns a new document.
 * The desktop app has the same model (src/renderer/lib/lyrics-edit.ts); keep the two in step.
 */
class LyricsDoc(val head: List<String>, val lines: List<EditLine>) {
    val isTimed: Boolean get() = lines.any { it.timeMs != null }

    /** Lines with words but no time, in lyrics that are otherwise timed: players leave these out. */
    val untimed: Int get() = if (isTimed) lines.count { it.timeMs == null && it.text.isNotEmpty() } else 0

    /** Ids of the lines that come before a line above them. */
    val outOfOrder: Set<Long> by lazy {
        val bad = HashSet<Long>()
        var last = Long.MIN_VALUE
        for (l in lines) {
            val t = l.timeMs ?: continue
            if (t < last) bad.add(l.id) else last = t
        }
        bad
    }

    /** The LRC (or plain) text to store, in time order. */
    fun format(): String =
        (head + byTime(lines).map(::written)).joinToString("\n").trimEnd()

    private fun written(l: EditLine): String {
        val t = l.timeMs?.coerceAtLeast(0) ?: return l.text
        return "[${lrcTime(t)}]${l.words?.let { shiftWords(it, t - (l.wordsAt ?: t)) } ?: l.text}"
    }

    fun setTime(id: Long, ms: Long?): LyricsDoc = patch(id) { l ->
        if (ms == null) l.copy(timeMs = null, words = null, wordsAt = null) else l.copy(timeMs = ms.coerceAtLeast(0))
    }

    /** Changes a line's words. Pasted line breaks make new lines under it. */
    fun setText(id: Long, text: String): LyricsDoc {
        val parts = text.replace("\r\n", "\n").replace('\r', '\n').split('\n').map { it.trim() }
        return LyricsDoc(head, lines.flatMap { l ->
            if (l.id != id) listOf(l)
            else listOf(if (l.text == parts[0]) l else EditLine(l.id, l.timeMs, parts[0])) + parts.drop(1).map { newLine(it) }
        })
    }

    /** Moves every time earlier or later. Times that would fall before the start are kept, so moving back puts every line where it was. */
    fun shiftAll(by: Long): LyricsDoc = LyricsDoc(head, lines.map { l -> if (l.timeMs == null) l else l.copy(timeMs = l.timeMs + by) })

    /** Adds an empty line under [id] (at the end for null); returns it with the new document. */
    fun insertAfter(id: Long?): Pair<LyricsDoc, EditLine> {
        val line = newLine("")
        val at = if (id == null) lines.size else lines.indexOfFirst { it.id == id } + 1
        return LyricsDoc(head, lines.subList(0, at) + line + lines.subList(at, lines.size)) to line
    }

    fun remove(id: Long): LyricsDoc = LyricsDoc(head, lines.filter { it.id != id })

    /** The next line to time after [i], skipping the gaps; stays on the last one. */
    fun next(i: Int): Int = (i + 1 until lines.size).firstOrNull { !lines[it].isGap } ?: i

    /** The line being sung at [ms], whatever order the lines are in; -1 before the first. */
    fun lineAt(ms: Long): Int {
        var best = -1
        for ((i, l) in lines.withIndex()) {
            val t = l.timeMs ?: continue
            if (t <= ms && (best < 0 || t >= lines[best].timeMs!!)) best = i
        }
        return best
    }

    private fun patch(id: Long, f: (EditLine) -> EditLine) = LyricsDoc(head, lines.map { if (it.id == id) f(it) else it })

    companion object {
        private val STAMP = Regex("^\\s*\\[(\\d{1,3}):(\\d{1,2})(?:[.:](\\d{1,3}))?]")
        private val META = Regex("^\\[(ar|ti|al|au|by|length|re|ve|offset|#):([^\\]]*)]\\s*$", RegexOption.IGNORE_CASE)
        private val WORD = Regex("<(\\d{1,3}):(\\d{1,2})(?:[.:](\\d{1,3}))?>")
        private val ids = java.util.concurrent.atomic.AtomicLong()

        fun newLine(text: String, ms: Long? = null) = EditLine(ids.incrementAndGet(), ms, text)

        fun parse(text: String?): LyricsDoc {
            val head = ArrayList<String>()
            var lines = ArrayList<EditLine>()
            var offset = 0L
            for (raw in text.orEmpty().replace("\r\n", "\n").replace('\r', '\n').split('\n')) {
                val meta = META.find(raw.trim())
                if (meta != null) {
                    // An offset moves every time; it's worked into the times instead, so what you see is what plays.
                    if (meta.groupValues[1].equals("offset", ignoreCase = true)) offset = meta.groupValues[2].trim().toLongOrNull() ?: 0
                    else head.add(raw.trim())
                    continue
                }
                val stamps = ArrayList<Long>()
                var rest = raw
                while (true) {
                    val m = STAMP.find(rest) ?: break
                    stamps.add(ms(m))
                    rest = rest.substring(m.range.last + 1)
                }
                val words = rest.trim()
                val plain = words.replace(WORD, "").trim()
                if (stamps.isEmpty()) lines.add(newLine(plain))
                // A line sung several times ([00:10][00:50]Chorus) becomes one line per time.
                for (t in stamps) lines.add(newLine(plain, t).let { if (words != plain) it.copy(words = words, wordsAt = t) else it })
            }
            if (offset != 0L) lines = lines.mapTo(ArrayList()) { l ->
                if (l.timeMs == null) l else l.copy(timeMs = (l.timeMs - offset).coerceAtLeast(0))
            }
            return LyricsDoc(head, byTime(lines.dropLastWhile { it.isGap }.dropWhile { it.isGap }))
        }

        /** 83450 -> "01:23.45", as LRC files write it. */
        fun lrcTime(ms: Long): String {
            val cs = ((ms + 5) / 10).coerceAtLeast(0)
            return String.format(Locale.ROOT, "%02d:%02d.%02d", cs / 6000, cs / 100 % 60, cs % 100)
        }

        private fun ms(m: MatchResult): Long {
            val (min, sec, frac) = m.destructured
            return min.toLong() * 60_000 + sec.toLong() * 1000 + (if (frac.isEmpty()) 0 else frac.padEnd(3, '0').toLong())
        }

        private fun shiftWords(words: String, by: Long) = WORD.replace(words) { "<${lrcTime(ms(it) + by)}>" }

        /** Lines in time order; one without a time stays under the line it follows. */
        private fun byTime(lines: List<EditLine>): List<EditLine> {
            val first = ArrayList<EditLine>()
            val groups = ArrayList<MutableList<EditLine>>()
            for (l in lines) {
                if (l.timeMs != null) groups.add(mutableListOf(l)) else (groups.lastOrNull() ?: first).add(l)
            }
            return first + groups.sortedBy { it[0].timeMs }.flatten()
        }
    }
}
