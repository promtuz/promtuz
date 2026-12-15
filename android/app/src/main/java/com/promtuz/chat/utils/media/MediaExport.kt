package com.promtuz.chat.utils.media

import com.promtuz.chat.security.PrivateChatSession
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.webkit.MimeTypeMap
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.withContext
import java.io.File
import java.io.OutputStream

private const val ALBUM = "Promtuz"

suspend fun saveToGallery(context: Context, image: ImageBitmap, name: String): Boolean {
    val authorize = exportAuthorization()
    return writeToGallery(context, "image/jpeg", "$name.jpg") {
        authorize()
        image.asAndroidBitmap().compress(Bitmap.CompressFormat.JPEG, 92, it).also { authorize() }
    }
}

/** Copy encoded media verbatim, including every animation frame and its HDR representation. */
suspend fun saveEncodedImageToGallery(context: Context, bytes: ByteArray, mime: String, name: String): Boolean {
    val authorize = exportAuthorization()
    return writeToGallery(context, mime, exportName(name, mime)) { output ->
        var offset = 0
        while (offset < bytes.size) {
            authorize()
            val count = minOf(64 * 1024, bytes.size - offset)
            output.write(bytes, offset, count)
            offset += count
        }
        authorize()
        true
    }
}

private fun exportAuthorization(): () -> Unit {
    val conversation = PrivateChatSession.active.value ?: return {}
    val session = PrivateChatSession.sessionId
    return {
        check(session != null && PrivateChatSession.active.value == conversation &&
            PrivateChatSession.sessionId == session) { "Chat is locked" }
    }
}

suspend fun saveFileToGallery(context: Context, path: String, mime: String, name: String): Boolean {
    val authorize = exportAuthorization()
    return writeToGallery(context, mime, exportName(name, mime)) { out ->
        authorize()
        if (path.startsWith("content://")) {
            context.contentResolver.openInputStream(android.net.Uri.parse(path))?.use { it.copyTo(out) }
                ?: return@writeToGallery false
        } else File(path).inputStream().use { it.copyTo(out) }
        authorize()
        true
    }
}

private suspend fun writeToGallery(
    context: Context, mime: String, name: String, write: (OutputStream) -> Boolean,
): Boolean =
    withContext(Dispatchers.IO) {
        val video = mime.startsWith("video/")
        val collection = if (video) MediaStore.Video.Media.EXTERNAL_CONTENT_URI else MediaStore.Images.Media.EXTERNAL_CONTENT_URI
        val dir = if (video) Environment.DIRECTORY_MOVIES else Environment.DIRECTORY_PICTURES
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(MediaStore.MediaColumns.MIME_TYPE, mime)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                put(MediaStore.MediaColumns.RELATIVE_PATH, "$dir/$ALBUM")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
        }
        val resolver = context.contentResolver
        var created: android.net.Uri? = null
        var complete = false
        try {
            val uri = resolver.insert(collection, values) ?: return@withContext false
            created = uri
            if (resolver.openOutputStream(uri)?.use(write) != true) return@withContext false
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                values.clear()
                values.put(MediaStore.MediaColumns.IS_PENDING, 0)
                if (resolver.update(uri, values, null, null) == 0) return@withContext false
            }
            complete = true
            true
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            false
        } finally {
            if (!complete) created?.let { uri -> try { resolver.delete(uri, null, null) } catch (_: Exception) {} }
        }
    }

suspend fun shareEncodedImage(context: Context, bytes: ByteArray, mime: String, name: String) {
    if (PrivateChatSession.active.value != null) {
        launchMediaShare(context, PrivateMediaAccess.shareBytes(context, bytes, mime, exportName(name, mime)), mime)
        return
    }
    val file = withContext(Dispatchers.IO) {
        File(File(context.cacheDir, "images").apply { mkdirs() }, exportName(name, mime)).also { it.writeBytes(bytes) }
    }
    shareFile(context, file, mime)
}

private fun exportName(name: String, mime: String): String {
    val base = name.substringAfterLast('/').substringAfterLast('\\')
        .filter { it >= ' ' }.trim().trim('.').ifBlank { "image" }
    if (base.substringAfterLast('.', "").isNotEmpty()) return base
    val extension = when (mime) {
        "image/avif" -> "avif"
        "image/heic" -> "heic"
        "image/heif" -> "heif"
        else -> MimeTypeMap.getSingleton().getExtensionFromMimeType(mime) ?: "bin"
    }
    return "$base.$extension"
}

suspend fun sharePicture(context: Context, image: ImageBitmap, name: String) {
    if (PrivateChatSession.active.value != null) {
        val authorize = exportAuthorization()
        val bytes = withContext(Dispatchers.Default) {
            java.io.ByteArrayOutputStream().use {
                check(image.asAndroidBitmap().compress(Bitmap.CompressFormat.JPEG, 92, it))
                it.toByteArray()
            }
        }
        try { authorize(); launchMediaShare(context, PrivateMediaAccess.shareBytes(context, bytes, "image/jpeg", "$name.jpg"), "image/jpeg") }
        finally { bytes.fill(0) }
        return
    }
    val file = withContext(Dispatchers.IO) {
        File(File(context.cacheDir, "images").apply { mkdirs() }, "$name.jpg").also { f ->
            f.outputStream().use { image.asAndroidBitmap().compress(Bitmap.CompressFormat.JPEG, 92, it) }
        }
    }
    shareFile(context, file, "image/jpeg")
}

/** Core names stored files by hash (`<hex>.src`), so a plain file goes out as a named copy. */
suspend fun shareMediaPath(context: Context, path: String, mime: String, name: String) {
    if (PrivateMediaAccess.isPrivate(path) || path.startsWith("content://")) {
        launchMediaShare(context, mediaUri(context, path), mime)
        return
    }
    val named = withContext(Dispatchers.IO) {
        File(File(context.cacheDir, "images").apply { mkdirs() }, exportName(name, mime)).also { File(path).copyTo(it, overwrite = true) }
    }
    shareFile(context, named, mime)
}

private fun mediaUri(context: Context, path: String): android.net.Uri = when {
    PrivateMediaAccess.isPrivate(path) -> PrivateMediaAccess.export(context, path)
    path.startsWith("content://") -> android.net.Uri.parse(path)
    else -> FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", File(path))
}

fun openMediaPath(context: Context, path: String, mime: String? = null) {
    val uri = mediaUri(context, path)
    val type = mime?.takeUnless { it == "application/octet-stream" } ?: context.contentResolver.getType(uri) ?: java.net.URLConnection.guessContentTypeFromName(path) ?: "*/*"
    PrivateChatSession.beginHandoff()
    context.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, type)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK))
}

fun shareFile(context: Context, file: File, mime: String) {
    launchMediaShare(context, FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file), mime)
}

private fun launchMediaShare(context: Context, uri: android.net.Uri, mime: String) {
    val send = Intent(Intent.ACTION_SEND).setType(mime).putExtra(Intent.EXTRA_STREAM, uri)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION).apply {
            clipData = android.content.ClipData.newRawUri("Attachment", uri)
        }
    PrivateChatSession.beginHandoff()
    context.startActivity(Intent.createChooser(send, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
}
