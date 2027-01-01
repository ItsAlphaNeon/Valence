package app.valence.core

/** [gap]: a blank line without a time follows it, which is space between verses. */
data class LyricLine(val timeMs: Long, val text: String, val gap: Boolean = false)

private val LRC_TIME = Regex("\\[(\\d{1,3}):(\\d{2})(?:[.:](\\d{1,3}))?]")
private val WORD_TIME = Regex("<\\d{1,3}:\\d{2}(?:[.:]\\d{1,3})?>")
private val LRC_OFFSET = Regex("^\\[offset:\\s*([+-]?\\d+)]", RegexOption.IGNORE_CASE)

private val LRC_META = Regex("^\\[(ar|ti|al|au|by|length|re|ve|offset|#):[^\\]]*]$", RegexOption.IGNORE_CASE)
private val LEADING_TIMES = Regex("(?m)^(\\s*\\[\\d{1,3}:\\d{2}(?:[.:]\\d{1,3})?])+[ \\t]*")

/** Lyrics that aren't synced, as people read them: without tags such as [ar:…] or a stray time at the start of a line. */
fun plainLyrics(text: String): String =
    text.lines().filterNot { LRC_META.matches(it.trim()) }.joinToString("\n").replace(LEADING_TIMES, "").trim('\n')

/**
 * Parses LRC (synced) lyrics; null when the text isn't LRC. As on the desktop, a single timed line
 * only counts when there's nothing else (otherwise the rest of the words would never show).
 */
fun parseLrc(text: String): List<LyricLine>? {
    val out = ArrayList<LyricLine>()
    var offset = 0L
    var timed = 0
    var bare = 0
    for (raw in text.lineSequence()) {
        val line = raw.trim()
        LRC_OFFSET.find(line)?.let { offset = it.groupValues[1].toLongOrNull() ?: 0L }
        val stamps = LRC_TIME.findAll(line).toList()
        if (stamps.isEmpty() || stamps.first().range.first != 0) {
            if (line.isEmpty()) out.lastOrNull()?.let { out[out.lastIndex] = it.copy(gap = true) }
            else if (!LRC_META.matches(line)) bare++
            continue
        }
        timed++
        val words = line.substring(stamps.last().range.last + 1).replace(WORD_TIME, "").trim()
        for (m in stamps) {
            val min = m.groupValues[1].toLong()
            val sec = m.groupValues[2].toLong()
            val frac = m.groupValues[3]
            val ms = when (frac.length) { 0 -> 0L; 1 -> frac.toLong() * 100; 2 -> frac.toLong() * 10; else -> frac.take(3).toLong() }
            out.add(LyricLine(min * 60_000 + sec * 1000 + ms - offset, words))
        }
    }
    return if (out.isEmpty() || (timed == 1 && bare > 0)) null else out.sortedBy { it.timeMs }
}
