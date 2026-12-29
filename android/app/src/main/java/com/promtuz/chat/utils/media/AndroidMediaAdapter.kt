package com.promtuz.chat.utils.media

import android.content.Context
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import uniffi.core.CoreException
import uniffi.media.DecodedImageFrameRecord
import uniffi.media.ImageFrameRequestRecord
import uniffi.media.ImageProbeRecord
import uniffi.core.MediaSourceAdapter
import uniffi.media.VideoProbeRecord
import uniffi.media.VideoFrameRequestRecord
import uniffi.media.VideoRenderReportRecord
import uniffi.media.VideoRenderRequestRecord
import java.io.File
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.runBlocking

class MediaPreparationException(message: String) : Exception(message)

/** A bounded URI lease and platform decoder. Core still owns media policy and output. */
class AndroidMediaAdapter private constructor(
    private val context: Context,
    private val uri: Uri,
    private val descriptor: ParcelFileDescriptor,
    private val input: ParcelFileDescriptor.AutoCloseInputStream,
    private val privateSource: File? = null,
    private val privateCapture: PrivateMediaAccess.Capture? = null,
) : MediaSourceAdapter {
    private val lock = Any()
    private val cancelled = AtomicBoolean(false)
    @Volatile var onProgress: (Float) -> Unit = {}
    private var released = false
    private var videoFrames: AndroidVideoAdapter.VideoFrameDecoder? = null
    private val sourceSize = descriptor.statSize.takeIf { it >= 0 }?.toULong()
        ?: context.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst() && !cursor.isNull(0)) cursor.getLong(0).takeIf { it >= 0 }?.toULong() else null
        }

    override fun length(): ULong? = synchronized(lock) {
        checkOpen()
        sourceSize
    }

    override fun read(offset: ULong, maxBytes: UInt): ByteArray = synchronized(lock) {
        checkOpen()
        if (offset > Long.MAX_VALUE.toULong() || maxBytes > READ_CHUNK_BYTES) {
            throw CoreException.Internal("invalid media source read")
        }
        val buffer = ByteBuffer.allocate(maxBytes.toInt())
        input.channel.position(offset.toLong())
        while (buffer.hasRemaining()) {
            val read = input.channel.read(buffer)
            if (read <= 0) break
        }
        buffer.array().copyOf(buffer.position())
    }

    override fun inspectImage(): ImageProbeRecord = synchronized(lock) {
        checkOpen()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            var width = 0
            var height = 0
            var hdr = false
            val bitmap = try {
                ImageDecoder.decodeBitmap(ImageDecoder.createSource(context.contentResolver, uri)) { decoder, info, _ ->
                    width = info.size.width
                    height = info.size.height
                    hdr = isHdrColorSpace(info.colorSpace)
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    decoder.setTargetSize(1, 1)
                }
            } catch (_: Exception) {
                throw CoreException.Refused("This image format is not supported on this device.")
            }
            hdr = hdr || bitmapHasHdr(bitmap)
            bitmap.recycle()
            if (width <= 0 || height <= 0) throw CoreException.Refused("This image has invalid dimensions.")
            ImageProbeRecord(width.toUInt(), height.toUInt(), false, hdr)
        } else {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            context.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) {
                throw CoreException.Refused("This image format is not supported on this device.")
            }
            ImageProbeRecord(bounds.outWidth.toUInt(), bounds.outHeight.toUInt(), false, false)
        }
    }

    override fun decodeImage(request: ImageFrameRequestRecord): DecodedImageFrameRecord = synchronized(lock) {
        checkOpen()
        if (request.maxEdge == 0u) throw CoreException.Internal("invalid image decode request")
        val bitmap = decodeDownscaledBlocking(context, uri, request.maxEdge.toInt())
            ?: throw CoreException.Refused("This image format is not supported on this device.")
        try {
            DecodedImageFrameRecord(
                bitmap.toRgba(),
                bitmap.width.toUInt(),
                bitmap.height.toUInt(),
                false,
                bitmapHasHdr(bitmap),
            )
        } finally {
            bitmap.recycle()
        }
    }

    override fun inspectVideo(): VideoProbeRecord {
        synchronized(lock) { checkOpen() }
        return codecCall { AndroidVideoAdapter.inspect(context, uri) }
    }

    override fun openVideoFrame(request: VideoFrameRequestRecord): DecodedImageFrameRecord = synchronized(lock) {
        checkOpen()
        if (request.maxEdge == 0u) throw CoreException.Internal("invalid video frame request")
        codecCall {
            val decoder = videoFrames ?: AndroidVideoAdapter.VideoFrameDecoder.open(context, uri)
                .also { videoFrames = it }
            val bitmap = decoder.frame(request.timestampUs, request.maxEdge.toInt())
            try {
                DecodedImageFrameRecord(
                    bitmap.toRgba(),
                    bitmap.width.toUInt(),
                    bitmap.height.toUInt(),
                    false,
                    bitmapHasHdr(bitmap),
                )
            } finally {
                bitmap.recycle()
            }
        }
    }

    override fun renderVideo(request: VideoRenderRequestRecord): VideoRenderReportRecord {
        synchronized(lock) { checkOpen() }
        return codecCall {
            val input = AndroidVideoAdapter.inspect(context, uri)
            val (probe, poster) = openOutput(request.outputPath).use { out ->
                val fd = out.fileDescriptor
                AndroidVideoAdapter.render(context, uri, fd, "/proc/self/fd/${out.fd}", input, request.plan, request.trim, cancelled::get, onProgress)
                AndroidVideoAdapter.inspect(fd) to videoPoster(320) { it.setDataSource(fd) }
            }
            poster ?: throw CoreException.Refused("The prepared video has no readable poster frame.")
            val bitmap = poster.first
            try {
                VideoRenderReportRecord(
                    probe,
                    DecodedImageFrameRecord(
                        bitmap.toRgba(),
                        bitmap.width.toUInt(),
                        bitmap.height.toUInt(),
                        false,
                        false,
                    ),
                    input.audio != null && probe.audio == null,
                )
            } finally {
                bitmap.recycle()
            }
        }
    }

    override fun release() {
        val frames = synchronized(lock) {
            if (released) return
            released = true
            val frames = videoFrames
            videoFrames = null
            try { input.close() } catch (_: Exception) {}
            frames
        }
        try { frames?.close() } catch (_: Exception) {}
        privateSource?.delete()
        privateCapture?.close()
    }

    override fun duplicateFd(): Int? = synchronized(lock) {
        if (released) null else runCatching { descriptor.dup().detachFd() }.getOrNull()
    }

    override fun cancel() {
        cancelled.set(true)
    }

    // Core hands over an anonymous memfd as /proc/self/fd/N; SELinux forbids reopening it by path.
    private fun openOutput(path: String): ParcelFileDescriptor =
        path.removePrefix("/proc/self/fd/").takeIf { it != path }?.toIntOrNull()?.let(ParcelFileDescriptor::fromFd)
            ?: ParcelFileDescriptor.open(File(path),
                ParcelFileDescriptor.MODE_READ_WRITE or ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_TRUNCATE)

    private fun checkOpen() {
        if (released) throw CoreException.Refused("The selected file is no longer available.")
    }

    private fun <T> codecCall(block: suspend () -> T): T = try {
        runBlocking { block() }
    } catch (error: VideoPreparationException) {
        throw CoreException.Refused(error.message ?: "This video could not be prepared.")
    } catch (error: CoreException) {
        throw error
    } catch (error: Exception) {
        throw CoreException.Refused("This video could not be prepared.")
    }

    companion object {
        private val READ_CHUNK_BYTES = 1_048_576u

        fun open(context: Context, uri: Uri): AndroidMediaAdapter {
            return open(context, uri, null)
        }

        /** Makes clipboard bytes an owned platform source; core still reads it in bounded chunks. */
        fun openBytes(context: Context, bytes: ByteArray, privateConversation: String? = null): AndroidMediaAdapter {
            if (bytes.size > MAX_BYTE_SOURCE_BYTES) {
                throw MediaPreparationException("This media is too large.")
            }
            if (privateConversation != null) {
                val capture = PrivateMediaAccess.capture(context, privateConversation, "media", "application/octet-stream")
                return try {
                    ParcelFileDescriptor.AutoCloseOutputStream(capture.descriptor(context)).use { it.write(bytes) }
                    open(context, capture.uri, null, capture)
                } catch (error: Exception) { capture.close(); throw error }
            }
            val privateSource = File.createTempFile("media-import-", ".source", context.cacheDir)
            return try {
                privateSource.outputStream().use { it.write(bytes) }
                open(context, Uri.fromFile(privateSource), privateSource)
            } catch (error: Exception) {
                privateSource.delete()
                throw MediaPreparationException("Couldn’t open this media.")
            }
        }

        private fun open(context: Context, uri: Uri, privateSource: File?, privateCapture: PrivateMediaAccess.Capture? = null): AndroidMediaAdapter {
            val descriptor = context.contentResolver.openFileDescriptor(uri, "r")
                ?: throw MediaPreparationException("Couldn’t open this media.")
            return try {
                AndroidMediaAdapter(
                    context.applicationContext,
                    uri,
                    descriptor,
                    ParcelFileDescriptor.AutoCloseInputStream(descriptor),
                    privateSource,
                    privateCapture,
                )
            } catch (_: Exception) {
                descriptor.close()
                privateSource?.delete()
                privateCapture?.close()
                throw MediaPreparationException("Couldn’t open this media.")
            }
        }

        private const val MAX_BYTE_SOURCE_BYTES = 100 * 1024 * 1024
    }
}
