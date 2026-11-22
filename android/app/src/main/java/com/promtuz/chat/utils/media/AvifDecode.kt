package com.promtuz.chat.utils.media

import android.graphics.Bitmap
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.promtuz.core.CoreBridge

/** A static poster. [maxEdge] validates the source dimensions, as required by avatars/stickers. */
fun decodeAvif(bytes: ByteArray, maxEdge: Int = Int.MAX_VALUE): ImageBitmap? =
    decodeCoreAvif(bytes, maxEdge.coerceAtMost(4096))

// Re-reads get the same instance, so immutable message content stays equal. A revision can
// replace the picture under the same dispatch id, hence the content hash in the key.
private val cache = object : LruCache<String, ImageBitmap>(64 shl 20) {
    override fun sizeOf(key: String, value: ImageBitmap) = imageAllocationBytes(value)
}

private var cacheGeneration = 0L

fun cachedAvif(dispatchIdHex: String, bytes: ByteArray): ImageBitmap? =
    synchronized(cache) { cache.get("$dispatchIdHex:${bytes.contentHashCode()}") }

fun storeAvif(dispatchIdHex: String, bytes: ByteArray, bitmap: ImageBitmap) {
    synchronized(cache) { cache.put("$dispatchIdHex:${bytes.contentHashCode()}", bitmap) }
}

/** The view model's poster, or the one the bubble decoded since. */
val com.promtuz.chat.domain.model.MessageContent.Image.poster: ImageBitmap?
    get() = bitmap ?: cacheKey?.let { key -> encoded?.let { cachedAvif(key, it) } }

fun decodeAvifCached(dispatchIdHex: String, bytes: ByteArray): ImageBitmap? {
    val key = "$dispatchIdHex:${bytes.contentHashCode()}"
    val generation = synchronized(cache) {
        cache.get(key)?.let { return it }
        cacheGeneration
    }
    return decodeAvif(bytes)?.also { decoded ->
        synchronized(cache) {
            // Native decode is not cancellable; an old worker must not repopulate a locked cache.
            if (generation == cacheGeneration) cache.put(key, decoded)
        }
    }
}

/** Decode a bounded poster directly, rather than allocating a full-resolution image first. */
fun decodeAvifThumb(bytes: ByteArray, edge: Int): ImageBitmap? = decodeEncodedPoster(bytes, edge)

/** The output edge is capped here; larger valid source images are downsampled. Call on a worker. */
fun decodeEncodedPoster(bytes: ByteArray, maxEdge: Int): ImageBitmap? =
    decodeCoreAvif(bytes, maxEdge)

internal fun decodeCoreAvif(bytes: ByteArray, maxEdge: Int): ImageBitmap? = runCatching {
    val frame = CoreBridge.decodeAvifSdr(bytes, maxEdge.coerceAtLeast(1).toUInt())
    bitmapFromRgba(frame.pixels, frame.width.toInt(), frame.height.toInt())
}.getOrNull()

internal fun bitmapFromRgba(pixels: ByteArray, width: Int, height: Int): ImageBitmap {
    require(pixels.size == width * height * 4)
    val argb = IntArray(width * height) { index ->
        val offset = index * 4
        ((pixels[offset + 3].toInt() and 0xff) shl 24) or
            ((pixels[offset].toInt() and 0xff) shl 16) or
            ((pixels[offset + 1].toInt() and 0xff) shl 8) or
            (pixels[offset + 2].toInt() and 0xff)
    }
    return Bitmap.createBitmap(argb, width, height, Bitmap.Config.ARGB_8888).asImageBitmap()
}

/** Drop decoded private pixels when a private session ends. */
fun clearDecodedImageCache() = synchronized(cache) {
    cacheGeneration++
    cache.evictAll()
}

/** A poster for a downloaded photo or video that arrived without one. Call on a worker. */
fun localPosterCached(dispatchIdHex: String, path: String, mime: String): ImageBitmap? {
    if (PrivateMediaAccess.isPrivate(path)) return null
    val key = "$dispatchIdHex:local:$path"
    synchronized(cache) { cache.get(key)?.let { return it } }
    val bitmap = runCatching {
        if (mime.startsWith("image/")) android.graphics.ImageDecoder.decodeBitmap(
            android.graphics.ImageDecoder.createSource(java.io.File(path))) { decoder, info, _ ->
            val scale = (LOCAL_POSTER_EDGE.toFloat() / maxOf(info.size.width, info.size.height)).coerceAtMost(1f)
            decoder.setTargetSize(maxOf(1, (info.size.width * scale).toInt()), maxOf(1, (info.size.height * scale).toInt()))
            decoder.allocator = android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
        } else if (mime.startsWith("video/")) android.media.MediaMetadataRetriever().run {
            try {
                setDataSource(path)
                if (android.os.Build.VERSION.SDK_INT >= 27) getScaledFrameAtTime(0, android.media.MediaMetadataRetriever.OPTION_CLOSEST_SYNC, LOCAL_POSTER_EDGE, LOCAL_POSTER_EDGE)
                else getFrameAtTime(0)
            } finally { release() }
        } else null
    }.getOrNull() ?: return null
    return bitmap.asImageBitmap().also { synchronized(cache) { cache.put(key, it) } }
}

private const val LOCAL_POSTER_EDGE = 640
