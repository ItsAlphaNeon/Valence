package app.valence.widget

import app.valence.data.Track
import app.valence.playback.QueueStore
import app.valence.playback.SavedQueue
import app.valence.playback.resumeIndex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WidgetModelTest {
    private val all = WidgetParts(seek = true)

    // ---- The queue's window --------------------------------------------------------------------

    @Test
    fun shortQueuesAreWhole() {
        assertEquals(0 until 100, queueWindow(100, 99))
        assertTrue(queueWindow(0, -1).isEmpty())
    }

    @Test
    fun windowAlwaysHoldsTheSongAndIsFull() {
        for (total in listOf(101, 120, 137, 5000)) for (index in 0 until total) {
            val w = queueWindow(total, index)
            assertTrue("$index of $total in $w", index in w)
            assertEquals(100, w.count())
            assertTrue(w.first >= 0 && w.last < total)
        }
    }

    @Test
    fun windowMovesInSteps() {
        assertEquals(1, (1000 until 1025).map { queueWindow(5000, it) }.distinct().size)
        assertEquals(975, queueWindow(5000, 1000).first)
    }

    // ---- What fits -----------------------------------------------------------------------------

    @Test
    fun aPhoneRowShowsEverything() {
        // The Flip's four-cell row, as its home screen reports it.
        val s = widgetSpec(WidgetKind.Player, 376, 98, WidgetParts())
        assertEquals(72, s.panel)
        assertEquals(52, s.art)
        assertTrue(s.title && s.previous && s.favorite && s.playlists)
        assertFalse(s.seek)
        assertTrue(widgetSpec(WidgetKind.Player, 376, 98, all).seek)
    }

    @Test
    fun narrowWidgetsDropTheExtrasFirst() {
        assertTrue(widgetSpec(WidgetKind.Player, 330, 80, all).seek)
        val wide = widgetSpec(WidgetKind.Player, 300, 80, all)
        assertTrue(wide.favorite && wide.playlists)
        assertFalse(wide.seek)
        val mid = widgetSpec(WidgetKind.Player, 240, 80, all)
        assertTrue(mid.favorite)
        assertFalse(mid.playlists)
        // Three cells wide, where Musicolet's queue widget still has all five buttons.
        val queue = widgetSpec(WidgetKind.Queue, 276, 321, all)
        assertTrue(queue.art > 0 && queue.favorite && queue.playlists)
        val narrow = widgetSpec(WidgetKind.Player, 180, 80, all)
        assertEquals(0, narrow.art)
        assertTrue(narrow.previous)
    }

    @Test
    fun buttonsNeverGetLessThanTheirRoom() {
        for (w in 140..900) for (kind in listOf(WidgetKind.Player, WidgetKind.Queue)) {
            val s = widgetSpec(kind, w, 200, all)
            val n = 3 + listOf(s.favorite, s.playlists, s.seek, s.seek).count { it }
            assertTrue("$w: $s", (w - 28 - (if (s.art > 0) s.art + 8 else 0)) / n >= 32)
        }
    }

    @Test
    fun partsTurnedOffStayOff() {
        val s = widgetSpec(WidgetKind.Queue, 800, 400, WidgetParts(art = false, favorite = false, playlists = false, seek = false))
        assertEquals(0, s.art)
        assertFalse(s.favorite || s.playlists || s.seek)
    }

    @Test
    fun shortWidgetsLoseTheQueueThenTheArtist() {
        assertTrue(widgetSpec(WidgetKind.Queue, 376, 300, all).rows >= 3)
        val noList = widgetSpec(WidgetKind.Queue, 376, 180, all)
        assertEquals(0, noList.rows)
        assertTrue(noList.artist)
        assertFalse(widgetSpec(WidgetKind.Queue, 376, 60, all).artist)
        assertFalse(widgetSpec(WidgetKind.Player, 376, 44, all).title)
    }

    @Test
    fun anUnknownSizeStillShowsAWidget() {
        for (kind in WidgetKind.entries) {
            val s = widgetSpec(kind, 0, 0, WidgetParts())
            assertTrue(s.title && s.previous && s.art > 0)
        }
    }

    // ---- What changed --------------------------------------------------------------------------

    @Test
    fun transparencyIsTheBackgroundsAlpha() {
        assertEquals(255, WidgetOptions(transparency = 0).alpha)
        assertEquals(230, WidgetOptions(transparency = 10).alpha)
        assertEquals(0, WidgetOptions(transparency = 100).alpha)
        assertEquals(0, WidgetOptions(transparency = 900).alpha)
        assertEquals(WidgetTheme.System, WidgetTheme.of("something newer"))
    }

    // ---- Coming back to the last queue ---------------------------------------------------------

    private fun track(path: String) = Track(
        path.hashCode().toLong(), path, path, path, "", "", "", null, null, null, null, null, null, 0, null, null, null, null, false, 0, false, 0, "", null,
        0, 0, 0, null, false, null, null, null, null, 0,
    )

    private fun saved(id: Long, index: Int, at: Long, vararg paths: String) = SavedQueue(id, "q$id", paths.toList(), index, 0, at)

    @Test
    fun resumesTheSongEvenWhenOthersAreGone() {
        val q = saved(1, 2, 0, "a", "b", "c", "d")
        assertEquals(2, q.resumeIndex(listOf("a", "b", "c", "d").map(::track)))
        assertEquals(1, q.resumeIndex(listOf("a", "c", "d").map(::track)))
        assertEquals(1, q.resumeIndex(listOf("a", "b").map(::track)))
        assertEquals(0, q.resumeIndex(emptyList()))
    }

    @Test
    fun resumesTheActiveQueueElseTheLastUsed() {
        val a = saved(1, 0, 5, "a")
        val b = saved(2, 0, 9, "b")
        assertEquals(a, QueueStore.Snapshot(listOf(a, b), 1).current)
        assertEquals(b, QueueStore.Snapshot(listOf(a, b), -1).current)
        assertNull(QueueStore.Snapshot(emptyList(), -1).current)
    }
}
