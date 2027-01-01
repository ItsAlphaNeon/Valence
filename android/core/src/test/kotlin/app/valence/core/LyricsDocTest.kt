package app.valence.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

/** The same cases as the desktop's tests/unit/lyrics-edit.test.ts. */
class LyricsDocTest {
    private fun times(d: LyricsDoc) = d.lines.map { it.timeMs to it.text }

    @Test
    fun textComesBackTheSame() {
        for (s in listOf("[ar:Someone]\n[00:01.00]one\n[00:02.50]two", "plain\n\nwords", "[00:01.00]<00:01.00>a <00:01.50>b\n[00:03.00]", "")) {
            assertEquals(s, LyricsDoc.parse(s).format())
        }
    }

    @Test
    fun oneFormatInTimeOrder() {
        assertEquals("[00:04.75]first\n[00:09.50]again\n[01:02.00]again", LyricsDoc.parse("[offset:+500]\r\n[0:10][1:02.5]again\r\n[00:05:250]first").format())
        assertEquals("100:00.01", LyricsDoc.lrcTime(6_000_005))
        assertEquals("01:00.00", LyricsDoc.lrcTime(59_999))
    }

    @Test
    fun plainLyricsAreTimedLineByLine() {
        var d = LyricsDoc.parse("one\ntwo\n\nthree")
        var i = 0
        for (t in listOf(1000L, 2000L, 3000L)) {
            d = d.setTime(d.lines[i].id, t)
            i = d.next(i)
        }
        assertEquals("[00:01.00]one\n[00:02.00]two\n\n[00:03.00]three", d.format())
        assertEquals(0, d.untimed)
        assertEquals(listOf(1000L, 2000L, 3000L), parseLrc(d.format())!!.map { it.timeMs })
    }

    @Test
    fun linesWithoutATimeStayUnderTheOneTheyFollow() {
        val d = LyricsDoc.parse("intro\n[00:05.00]b\nstill b\n[00:01.00]a")
        assertEquals(listOf(null to "intro", 1000L to "a", 5000L to "b", null to "still b"), times(d))
        assertEquals(2, d.untimed)
        assertEquals(0, LyricsDoc.parse("all\nplain").untimed)
    }

    @Test
    fun wordTimesMoveWithTheLine() {
        val d = LyricsDoc.parse("[00:01.00]<00:01.00>a <00:01.50>b")
        assertEquals("[00:01.25]<00:01.25>a <00:01.75>b", d.shiftAll(250).format())
        assertEquals("[00:01.00]a c", d.setText(d.lines[0].id, "a c").format())
        assertEquals("[00:00.00]<00:00.00>a <00:00.50>b", d.shiftAll(-5000).format())
    }

    @Test
    fun movingEveryLinePastTheStartAndBackLosesNothing() {
        for (s in listOf("[00:00.20]a\n[00:00.60]b", "[00:00.20]<00:00.20>a <00:00.50>b\n[00:00.60]c")) {
            val early = LyricsDoc.parse(s).shiftAll(-500)
            assertEquals(listOf("[00:00.00]", "[00:00.10]"), early.format().lines().map { it.take(10) })
            assertEquals(emptySet<Long>(), early.outOfOrder)
            assertEquals(s, early.shiftAll(500).format())
        }
    }

    @Test
    fun aBlankLineCanHaveATime() {
        val d = LyricsDoc.parse("[00:01.00]a\n\n[00:05.00]b")
        val timed = d.setTime(d.lines[1].id, 3000)
        assertEquals("[00:01.00]a\n[00:03.00]\n[00:05.00]b", timed.format())
        assertEquals("[00:01.00]a\n\n[00:05.00]b", timed.setTime(d.lines[1].id, null).format())
    }

    @Test
    fun blankLinesAreSpaceBetweenVerses() {
        assertEquals(
            listOf(LyricLine(1000, "a"), LyricLine(2000, "b", gap = true), LyricLine(9000, "c"), LyricLine(12000, ""), LyricLine(15000, "d")),
            parseLrc("[ar:X]\n\n[00:01.00]a\n[00:02.00]b\n\n\n[00:09.00]c\n[00:12.00]\n[00:15.00]d"),
        )
    }

    @Test
    fun tagsAreNeverShownAsText() {
        assertEquals("one\n\ntwo", plainLyrics("[ar:Someone]\n\none\n\ntwo"))
        assertEquals("", plainLyrics("[ar:Someone]"))
    }

    @Test
    fun linesAreSplitAddedAndRemoved() {
        var d = LyricsDoc.parse("[00:01.00]a\n[00:09.00]z")
        d = d.setText(d.lines[0].id, "a\r\nb\nc")
        assertEquals(listOf(1000L to "a", null to "b", null to "c", 9000L to "z"), times(d))
        val (e, line) = d.insertAfter(d.lines[3].id)
        assertSame(line, e.lines[4])
        assertEquals(times(d), times(e.remove(line.id)))
    }

    @Test
    fun theLineBeingSung() {
        val d = LyricsDoc(emptyList(), listOf(LyricsDoc.newLine("a", 5000), LyricsDoc.newLine("b", 2000), LyricsDoc.newLine("c"), LyricsDoc.newLine("d", 6000)))
        assertEquals(listOf(-1, 1, 0, 3), listOf(1000L, 2000L, 5500L, 9000L).map { d.lineAt(it) })
        assertEquals(setOf(d.lines[1].id), d.outOfOrder)
    }

    @Test
    fun aStrayTimeInPlainLyricsDoesntMakeThemSynced() {
        assertNull(parseLrc("[00:01.00]one\ntwo\nthree"))
        assertEquals("one\ntwo\n\nthree", plainLyrics("[00:01.00]one\ntwo\n\nthree"))
        assertEquals(listOf(LyricLine(1000, "only")), parseLrc("[00:01.00]only"))
    }
}
