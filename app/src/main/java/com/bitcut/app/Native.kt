package com.bitcut.app

/** Called from Rust (throttled) while a cut is running. */
fun interface ProgressListener {
    fun onProgress(done: Long, total: Long)
}

/**
 * Thin JNI facade. Every function is implemented in Rust (rust/crates/bitcut-jni);
 * results come back as JSON strings so Kotlin carries no media or error-handling logic.
 */
object Native {
    init {
        System.loadLibrary("bitcut_jni")
    }

    /** Takes ownership of [fd]. -> {"ok":true,"handle":N,"info":{...}} */
    @JvmStatic external fun open(fd: Int): String

    @JvmStatic external fun close(handle: Long)
    @JvmStatic external fun cancel(handle: Long)

    /** mode: 0 at-or-before, 1 nearest, 2 at-or-after, 3 previous, 4 next. Returns ms or -1. */
    @JvmStatic external fun keyframe(handle: Long, ms: Long, mode: Int): Long

    /** Takes ownership of [outFd]. snap: 0 before, 1 nearest, 2 after. */
    @JvmStatic external fun cut(
        handle: Long,
        outFd: Int,
        startMs: Long,
        endMs: Long,
        snap: Int,
        includeSubs: Boolean,
        listener: ProgressListener,
    ): String

    @JvmStatic external fun parseTime(text: String): Long
    @JvmStatic external fun formatTime(ms: Long): String
    @JvmStatic external fun clipName(source: String, startMs: Long, endMs: Long, ext: String): String
}
