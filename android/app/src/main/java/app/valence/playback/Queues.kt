package app.valence.playback

import android.util.AtomicFile
import android.util.Log
import app.valence.data.Track
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import kotlin.math.max
import kotlin.math.min

/**
 * Musicolet-style multiple queues. Each queue remembers its own songs, current song and position,
 * so switching queues picks up where that queue left off. Persisted as rel paths (stable across
 * index rebuilds) in the app's private files.
 */
data class SavedQueue(
    val id: Long,
    val name: String,
    val paths: List<String>,
    val index: Int,
    val positionMs: Long,
    val updatedAt: Long = System.currentTimeMillis(),
    /** The order before the queue was shuffled (rel paths); null when it isn't shuffled. */
    val original: List<String>? = null,
)

/** Where in [tracks] (the queue's songs that still exist) this queue left off. */
fun SavedQueue.resumeIndex(tracks: List<Track>): Int {
    val wanted = paths.getOrNull(index)
    return tracks.indexOfFirst { it.relPath == wanted }.takeIf { it >= 0 } ?: min(index, max(tracks.size - 1, 0))
}

class QueueStore(dir: File) {
    private val file = AtomicFile(File(dir, "queues.json"))

    data class Snapshot(val queues: List<SavedQueue>, val activeId: Long) {
        /** The queue to come back to: the one that was playing, else the last used. */
        val current: SavedQueue? get() = queues.firstOrNull { it.id == activeId } ?: queues.maxByOrNull { it.updatedAt }
    }

    fun load(): Snapshot = runCatching {
        if (!file.baseFile.exists()) return Snapshot(emptyList(), -1)
        val o = JSONObject(synchronized(LOCK) { file.readFully() }.decodeToString())
        val arr = o.optJSONArray("queues") ?: JSONArray()
        val queues = (0 until arr.length()).map { i ->
            val q = arr.getJSONObject(i)
            val p = q.getJSONArray("paths")
            SavedQueue(
                id = q.getLong("id"),
                name = q.optString("name"),
                paths = (0 until p.length()).map { p.getString(it) },
                index = q.optInt("index"),
                positionMs = q.optLong("pos"),
                updatedAt = q.optLong("updatedAt"),
                original = q.optJSONArray("original")?.let { o -> (0 until o.length()).map { o.getString(it) } },
            )
        }
        Snapshot(queues, o.optLong("active", -1))
    }.getOrElse {
        Log.w("ValenceQueues", "Couldn't read queues: ${it.message}")
        Snapshot(emptyList(), -1)
    }

    fun save(s: Snapshot) = synchronized(LOCK) {
        val o = JSONObject()
        o.put("active", s.activeId)
        o.put("queues", JSONArray().apply {
            for (q in s.queues) put(JSONObject().apply {
                put("id", q.id)
                put("name", q.name)
                put("paths", JSONArray(q.paths))
                put("index", q.index)
                put("pos", q.positionMs)
                put("updatedAt", q.updatedAt)
                q.original?.let { put("original", JSONArray(it)) }
            })
        })
        val out = file.startWrite()
        try {
            out.write(o.toString().encodeToByteArray())
            file.finishWrite(out)
        } catch (e: Exception) {
            file.failWrite(out)
            Log.w("ValenceQueues", "Couldn't save queues: ${e.message}")
        }
    }

    private companion object {
        /** The widgets read the file too, and reading it would throw away a save that's half written. */
        val LOCK = Any()
    }
}
