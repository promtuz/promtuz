package com.promtuz.chat.utils.media

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import androidx.compose.ui.graphics.ImageBitmap
import com.promtuz.core.CoreBridge
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import java.io.File

data class StagedPickedAttachment(
    val id: ULong,
    val name: String,
    val preview: ImageBitmap?,
    val image: Boolean,
)

/** Generic picker/share URIs remain untouched; processing owns an independent private copy. */
suspend fun stagePickedAttachment(context: Context, uri: Uri, conversationId: ByteArray? = null, hd: Boolean = false): StagedPickedAttachment {
    CoreBridge.stageImportedChatMedia(context, uri, conversationId, hd)?.let { media ->
        return StagedPickedAttachment(
            media.id,
            if (media.image) "Photo" else "video.mp4",
            decodeEncodedPoster(media.preview, 192),
            media.image,
        )
    }
    return stagePickedDocument(context, uri, conversationId)
}

suspend fun stagePickedDocument(context: Context, uri: Uri, conversationId: ByteArray? = null): StagedPickedAttachment {
    val caller = kotlinx.coroutines.currentCoroutineContext()
    var accepted: ULong? = null
    try {
        val result = kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable + kotlinx.coroutines.Dispatchers.IO) {
            val metadata = pickedMetadata(context, uri)
            val media = CoreBridge.importMedia(context, uri, conversationId)
            val id = try { media.stageAttachment(metadata.first, metadata.second, keepOriginal(context, uri)).also { accepted = it } }
                catch (error: Throwable) { runCatching { media.discard() }; throw error }
            StagedPickedAttachment(id, metadata.first, null, false)
        }
        caller.ensureActive()
        return result
    } finally {
        if (!caller.isActive) accepted?.let { kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable) { CoreBridge.discardStaged(it) } }
    }
}

/** Core serves an ordinary chat's file from here instead of copying it, so access must outlive this process. */
private fun keepOriginal(context: Context, uri: Uri): String? {
    if (uri.scheme != "content") return null
    val kept = runCatching { context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }.isSuccess
    if (!kept && uri.authority != MediaStore.AUTHORITY) return null
    // Chunks are read by offset, which a pipe can't do.
    val seekable = runCatching { context.contentResolver.openFileDescriptor(uri, "r")?.use { it.statSize >= 0 } }.getOrNull() == true
    if (!seekable && kept) PickedDocuments(context).release(uri.toString())
    return uri.toString().takeIf { seekable }
}

class PickedDocuments(private val context: Context) : uniffi.core.DocumentStore {
    override fun open(uri: String): Int? =
        runCatching { context.contentResolver.openFileDescriptor(Uri.parse(uri), "r")?.detachFd() }.getOrNull()

    override fun release(uri: String) {
        runCatching { context.contentResolver.releasePersistableUriPermission(Uri.parse(uri), Intent.FLAG_GRANT_READ_URI_PERMISSION) }
    }
}

private fun pickedMetadata(context: Context, uri: Uri): Pair<String, String> {
    val source = uri.path?.takeIf { uri.scheme == "file" }?.let(::File)
    val name = source?.name ?: context.contentResolver.query(uri,
        arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
        if (it.moveToFirst() && !it.isNull(0)) it.getString(0) else null
    } ?: "file"
    val extension = name.substringAfterLast('.', "").lowercase(java.util.Locale.ROOT)
    val mime = context.contentResolver.getType(uri)?.takeUnless { it == "application/octet-stream" }
        ?: android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: "application/octet-stream"
    return name to mime
}

/** Called only with a finalized clip created by CameraOverlay, transferring its ownership. */
suspend fun stageCapturedVideo(context: Context, file: File): StagedPickedAttachment =
    try { stagePickedAttachment(context, Uri.fromFile(file)) } finally { file.delete() }
