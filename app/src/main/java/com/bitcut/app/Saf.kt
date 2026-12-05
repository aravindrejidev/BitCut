package com.bitcut.app

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns

/** Storage Access Framework glue. Descriptors are detached: Rust owns and closes them. */
object Saf {
    fun displayName(cr: ContentResolver, uri: Uri): String =
        runCatching {
            cr.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        }.getOrNull() ?: uri.lastPathSegment?.substringAfterLast('/') ?: "video"

    fun openRead(cr: ContentResolver, uri: Uri): Int =
        runCatching { cr.openFileDescriptor(uri, "r")?.detachFd() }.getOrNull() ?: -1

    fun openWrite(cr: ContentResolver, doc: Uri): Int =
        runCatching { cr.openFileDescriptor(doc, "rw")?.detachFd() }.getOrNull() ?: -1

    fun createDoc(cr: ContentResolver, tree: Uri, name: String, mime: String): Uri? =
        runCatching {
            val parent = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
            DocumentsContract.createDocument(cr, parent, mime, name)
        }.getOrNull()

    fun delete(cr: ContentResolver, doc: Uri) {
        runCatching { DocumentsContract.deleteDocument(cr, doc) }
    }

    fun treeName(tree: Uri): String =
        runCatching {
            DocumentsContract.getTreeDocumentId(tree).substringAfter(':').ifEmpty { "Internal storage" }
        }.getOrDefault("Selected folder")

    fun mime(ext: String): String = when (ext) {
        "mkv" -> "video/x-matroska"
        "webm" -> "video/webm"
        "mov" -> "video/quicktime"
        else -> "video/mp4"
    }
}
