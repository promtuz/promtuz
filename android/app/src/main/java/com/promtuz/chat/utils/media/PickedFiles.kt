package com.promtuz.chat.utils.media

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import androidx.compose.ui.graphics.ImageBitmap
import com.promtuz.core.CoreBridge
import com.promtuz.chat.domain.model.PickedSource
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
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
                catch (error: Throwable) { try { media.discard() } catch (_: Exception) {}; throw error }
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
        try { context.contentResolver.releasePersistableUriPermission(Uri.parse(uri), Intent.FLAG_GRANT_READ_URI_PERMISSION) } catch (_: Exception) {}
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

fun encodePoster(bitmap: android.graphics.Bitmap): ByteArray? = runCatching {
    val argb = bitmap.copy(android.graphics.Bitmap.Config.ARGB_8888, false)
    val rgba = java.nio.ByteBuffer.allocate(argb.byteCount).also { argb.copyPixelsToBuffer(it) }.array()
    uniffi.core.encodePoster(rgba, argb.width.toUInt(), argb.height.toUInt())
}.getOrNull()

suspend fun describePick(context: Context, uri: Uri, media: Boolean): PickedSource = withContext(Dispatchers.IO) {
    val resolver = context.contentResolver
    val fileName = if (uri.scheme == "file") uri.lastPathSegment else runCatching {
        resolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst() && !it.isNull(0)) it.getString(0) else null
        }
    }.getOrNull()
    val name = fileName ?: "file"
    val mime = resolver.getType(uri)?.takeUnless { it == "application/octet-stream" }
        ?: android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
        ?: "application/octet-stream"
    val size = runCatching { resolver.openFileDescriptor(uri, "r")?.use { it.statSize } }.getOrNull() ?: -1L
    var width = 0; var height = 0; var duration = 0L
    if (mime.startsWith("video/")) try {
        android.media.MediaMetadataRetriever().use { r ->
            r.setDataSource(context, uri)
            fun key(k: Int) = r.extractMetadata(k)?.toIntOrNull() ?: 0
            duration = r.extractMetadata(android.media.MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull() ?: 0L
            width = key(android.media.MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH)
            height = key(android.media.MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT)
            if (key(android.media.MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION) % 180 != 0) { val w = width; width = height; height = w }
        }
    } catch (_: Exception) {} else if (mime.startsWith("image/")) try {
        val o = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
        resolver.openInputStream(uri)?.use { android.graphics.BitmapFactory.decodeStream(it, null, o) }
        width = o.outWidth.coerceAtLeast(0); height = o.outHeight.coerceAtLeast(0)
    } catch (_: Exception) {}
    PickedSource(uri, mime, name, size.coerceAtLeast(0), duration, width, height,
        media && (mime.startsWith("image/") || mime.startsWith("video/")))
}
