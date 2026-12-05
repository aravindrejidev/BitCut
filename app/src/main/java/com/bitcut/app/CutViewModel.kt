package com.bitcut.app

import android.app.Application
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import android.net.Uri
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.json.JSONObject
import kotlin.math.roundToLong

enum class Handle { Start, End }

data class TrackUi(val kind: String, val label: String)

data class Source(
    val uri: Uri,
    val name: String,
    val container: String,
    val ext: String,
    val durationMs: Long,
    val sizeBytes: Long,
    val fps: Double,
    val tracks: List<TrackUi>,
)

data class Clip(val id: Int, val startMs: Long, val endMs: Long)

data class Outcome(val ok: Boolean, val title: String, val detail: String)

data class UiState(
    val source: Source? = null,
    val loading: Boolean = false,
    val startMs: Long = 0,
    val endMs: Long = 0,
    val active: Handle = Handle.Start,
    val snap: Int = 0,
    val subs: Boolean = true,
    /** where the clip will really begin after keyframe snapping, -1 = unknown */
    val snapMs: Long = -1,
    val startThumb: Bitmap? = null,
    val endThumb: Bitmap? = null,
    val queue: List<Clip> = emptyList(),
    val results: List<Outcome> = emptyList(),
    val folder: String? = null,
    val busy: Boolean = false,
    val progress: Float = 0f,
    val status: String = "",
    val error: String? = null,
)

/**
 * UI state holder only. Parsing, keyframe search, naming, cutting, space checks and error
 * texts all come from the Rust engine through [Native].
 */
class CutViewModel(app: Application) : AndroidViewModel(app) {
    private val cr = app.contentResolver
    private val prefs = app.getSharedPreferences("bitcut", Context.MODE_PRIVATE)
    private var handle = 0L
    private var outTree: Uri? = prefs.getString("out", null)?.let(Uri::parse)
    private var retriever: MediaMetadataRetriever? = null
    private var previewJob: Job? = null
    private var cutJob: Job? = null
    private var nextId = 1

    private val _ui = MutableStateFlow(UiState(folder = outTree?.let(Saf::treeName)))
    val ui: StateFlow<UiState> = _ui.asStateFlow()

    // ------------------------------------------------------------------ source

    fun open(uri: Uri) {
        if (_ui.value.busy) return
        _ui.update { it.copy(loading = true, error = null) }
        viewModelScope.launch(Dispatchers.IO) {
            releaseSource()
            val res = JSONObject(Native.open(Saf.openRead(cr, uri)))
            if (!res.getBoolean("ok")) {
                _ui.update { it.copy(loading = false, error = res.optString("error", "Cannot open this file")) }
                return@launch
            }
            handle = res.getLong("handle")
            val info = res.getJSONObject("info")
            val arr = info.getJSONArray("tracks")
            var fps = 0.0
            val tracks = (0 until arr.length()).map { i ->
                val t = arr.getJSONObject(i)
                if (t.getString("kind") == "video" && fps == 0.0) fps = t.getDouble("fps")
                TrackUi(t.getString("kind"), t.getString("label"))
            }
            val dur = info.getLong("duration_ms")
            val src = Source(
                uri, Saf.displayName(cr, uri), info.getString("container"), info.getString("ext"),
                dur, info.getLong("size_bytes"), fps, tracks,
            )
            retriever = runCatching {
                MediaMetadataRetriever().apply { setDataSource(getApplication<Application>(), uri) }
            }.getOrNull()
            _ui.update {
                it.copy(
                    source = src, loading = false, startMs = 0, endMs = dur, active = Handle.Start,
                    queue = emptyList(), results = emptyList(), startThumb = null, endThumb = null, snapMs = -1,
                )
            }
            refreshPreview()
        }
    }

    private fun releaseSource() {
        if (handle != 0L) Native.close(handle)
        handle = 0L
        runCatching { retriever?.release() }
        retriever = null
    }

    override fun onCleared() {
        releaseSource()
    }

    // ------------------------------------------------------------------ range editing

    fun setStart(ms: Long) {
        val u = _ui.value
        if (u.source == null) return
        _ui.update { it.copy(startMs = ms.coerceIn(0, u.endMs - 1), active = Handle.Start) }
        refreshPreview()
    }

    fun setEnd(ms: Long) {
        val u = _ui.value
        val s = u.source ?: return
        _ui.update { it.copy(endMs = ms.coerceIn(u.startMs + 1, s.durationMs), active = Handle.End) }
        refreshPreview()
    }

    fun setRange(a: Long, b: Long) {
        val u = _ui.value
        if (a != u.startMs) setStart(a) else if (b != u.endMs) setEnd(b)
    }

    fun select(h: Handle) = _ui.update { it.copy(active = h) }

    private fun activeMs() = _ui.value.let { if (it.active == Handle.Start) it.startMs else it.endMs }

    private fun setActive(ms: Long) = if (_ui.value.active == Handle.Start) setStart(ms) else setEnd(ms)

    fun nudge(deltaMs: Long) = setActive(activeMs() + deltaMs)

    fun nudgeFrames(n: Int) {
        val fps = _ui.value.source?.fps?.takeIf { it > 1.0 } ?: 24.0
        nudge((n * 1000.0 / fps).roundToLong())
    }

    fun jumpKey(next: Boolean) {
        viewModelScope.launch(Dispatchers.IO) {
            val k = Native.keyframe(handle, activeMs(), if (next) 4 else 3)
            if (k >= 0) setActive(k)
        }
    }

    /** Typed time. Returns false when the text is not a time. */
    fun applyTyped(text: String): Boolean {
        val ms = Native.parseTime(text)
        if (ms < 0) return false
        setActive(ms)
        return true
    }

    fun setSnap(mode: Int) {
        _ui.update { it.copy(snap = mode) }
        refreshPreview()
    }

    fun setSubs(on: Boolean) = _ui.update { it.copy(subs = on) }

    // ------------------------------------------------------------------ previews

    private fun refreshPreview() {
        previewJob?.cancel()
        previewJob = viewModelScope.launch(Dispatchers.IO) {
            delay(160)
            val u = _ui.value
            if (u.source == null) return@launch
            val key = Native.keyframe(handle, u.startMs, u.snap)
            _ui.update { it.copy(snapMs = key) }
            val a = frame(if (key >= 0) key else u.startMs, MediaMetadataRetriever.OPTION_CLOSEST_SYNC)
            _ui.update { it.copy(startThumb = a ?: it.startThumb) }
            val b = frame((u.endMs - 1).coerceAtLeast(0), MediaMetadataRetriever.OPTION_CLOSEST)
            _ui.update { it.copy(endThumb = b ?: it.endThumb) }
        }
    }

    private fun frame(ms: Long, option: Int): Bitmap? = synchronized(this) {
        runCatching {
            retriever?.getFrameAtTime(ms * 1000, option)?.let { b ->
                val w = 480
                if (b.width > w) Bitmap.createScaledBitmap(b, w, (b.height * w / b.width).coerceAtLeast(1), true) else b
            }
        }.getOrNull()
    }

    // ------------------------------------------------------------------ output folder

    fun setFolder(uri: Uri) {
        runCatching {
            cr.takePersistableUriPermission(
                uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        }
        outTree = uri
        prefs.edit().putString("out", uri.toString()).apply()
        _ui.update { it.copy(folder = Saf.treeName(uri), error = null) }
    }

    // ------------------------------------------------------------------ queue + cutting

    fun addToQueue() = _ui.update { it.copy(queue = it.queue + Clip(nextId++, it.startMs, it.endMs)) }

    fun removeClip(id: Int) = _ui.update { it.copy(queue = it.queue.filterNot { c -> c.id == id }) }

    fun cutNow() = _ui.value.let { execute(listOf(Clip(0, it.startMs, it.endMs)), false) }

    fun cutQueue() = execute(_ui.value.queue, true)

    fun cancel() {
        if (handle != 0L) Native.cancel(handle)
    }

    fun dismissError() = _ui.update { it.copy(error = null) }

    private fun execute(clips: List<Clip>, fromQueue: Boolean) {
        val u = _ui.value
        val src = u.source ?: return
        if (u.busy || clips.isEmpty()) return
        val tree = outTree
        if (tree == null) {
            _ui.update { it.copy(error = "Choose an output folder first.") }
            return
        }
        _ui.update { it.copy(busy = true, progress = 0f, results = emptyList(), error = null) }
        cutJob = viewModelScope.launch(Dispatchers.IO) {
            val results = mutableListOf<Outcome>()
            var allOk = true
            for ((i, c) in clips.withIndex()) {
                val name = Native.clipName(src.name, c.startMs, c.endMs, src.ext)
                _ui.update { it.copy(status = "Cutting ${i + 1} of ${clips.size}", progress = i.toFloat() / clips.size) }
                val doc = Saf.createDoc(cr, tree, name, Saf.mime(src.ext))
                val fd = if (doc != null) Saf.openWrite(cr, doc) else -1
                if (doc == null || fd < 0) {
                    results += Outcome(false, name, "Cannot create the file in the chosen folder. Pick the folder again.")
                    allOk = false
                    break
                }
                val res = JSONObject(
                    Native.cut(handle, fd, c.startMs, c.endMs, u.snap, u.subs) { done, total ->
                        val p = (i + done.toFloat() / total.coerceAtLeast(1)) / clips.size
                        _ui.update { s -> s.copy(progress = p) }
                    },
                )
                if (res.getBoolean("ok")) {
                    val a = Native.formatTime(res.getLong("start_ms"))
                    val b = Native.formatTime(res.getLong("end_ms"))
                    results += Outcome(true, name, "$a → $b · ${fmtSize(res.getLong("bytes"))}")
                } else {
                    Saf.delete(cr, doc)
                    allOk = false
                    results += Outcome(false, name, res.optString("error", "Failed"))
                    if (res.optString("code") == "cancelled") break
                }
                _ui.update { it.copy(results = results.toList()) }
            }
            _ui.update {
                it.copy(
                    busy = false, progress = 0f, status = "", results = results.toList(),
                    queue = if (fromQueue && allOk) emptyList() else it.queue,
                )
            }
        }
    }
}

fun fmtSize(b: Long): String = when {
    b >= 1_000_000_000L -> "%.2f GB".format(b / 1e9)
    b >= 1_000_000L -> "%.1f MB".format(b / 1e6)
    else -> "%d KB".format(b / 1000)
}
