package com.promtuz.chat.utils.media

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.promtuz.chat.domain.model.PickedSource
import com.promtuz.chat.domain.model.SendQuality
import com.promtuz.chat.ui.camera.CapturedMedia
import com.promtuz.chat.utils.extensions.toHex
import com.promtuz.core.CoreBridge
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import timber.log.Timber
import java.util.concurrent.ConcurrentHashMap

/**
 * Processes media after its message exists. Core holds the job rows, so whatever is left when the
 * process dies starts over on the next launch. Encodes serialize on the codec lock; files hash alongside.
 */
object SendQueue {
    class Job(
        val conversation: ByteArray,
        val dispatchId: ByteArray,
        val uri: Uri,
        val mime: String,
        val name: String,
        val quality: SendQuality,
        val media: Boolean,
        val capture: CapturedMedia? = null,
        /** Replaces the media of the sent message [dispatchId] with this caption, instead of finishing a preparing one. */
        val revise: String? = null,
    ) {
        val key: String = dispatchId.toHex()
    }

    /** Why a replacement failed, for the chat it belongs to. It has no preparing message to carry it. */
    val failures = kotlinx.coroutines.flow.MutableSharedFlow<Pair<String, String>>(extraBufferCapacity = 8)

    /** 0..1 while running, -1 while waiting its turn. Absent once the message is on its way. */
    private val _progress = MutableStateFlow<Map<String, Float>>(emptyMap())
    val progress: StateFlow<Map<String, Float>> = _progress.asStateFlow()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val lanes = Semaphore(3)
    private val jobs = ConcurrentHashMap<String, Job>()
    private val cancels = ConcurrentHashMap<String, () -> Unit>()
    private val cancelled = ConcurrentHashMap.newKeySet<String>()
    private val posters = ConcurrentHashMap<String, ImageBitmap>()
    private lateinit var app: Context

    class Outgoing(val source: PickedSource, val poster: ByteArray?, val capture: CapturedMedia? = null)

    /** Copies of shared files, which outlive the share's URI grant. Deleted once their last job ends. */
    fun sharedDir(context: Context) = java.io.File(context.filesDir, "shared").apply { mkdirs() }

    /** Saves each item as a preparing message in [conversation] and queues its work. */
    fun send(context: Context, conversation: ByteArray, items: List<Outgoing>, quality: SendQuality, caption: String, reply: ByteArray?) {
        val private = CoreBridge.privateConversationIds().any { it.contentEquals(conversation) }
        fun qualityOf(o: Outgoing) = if (o.source.media) quality else SendQuality.Original
        val records = items.map { o ->
            uniffi.core.PreparingRecord(
                mime = o.source.mime, name = o.source.name, size = o.source.size.toULong(),
                width = o.source.width.toUInt(), height = o.source.height.toUInt(),
                durationMs = o.source.durationMs.coerceIn(0, UInt.MAX_VALUE.toLong()).toUInt(),
                // A locked chat keeps no trace of where its media came from.
                source = if (private) null else o.source.uri.toString(),
                quality = qualityOf(o).ordinal.toUByte(),
                thumb = o.poster,
            )
        }
        items.forEach { o ->
            if (!private && o.source.uri.scheme == "content") try {
                context.contentResolver.takePersistableUriPermission(o.source.uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            } catch (_: Exception) {}
        }
        val ids = uniffi.core.beginPreparing(conversation, records, caption, reply)
        ids.zip(items).forEach { (id, o) ->
            enqueue(context, Job(conversation, id, o.source.uri, o.source.mime, o.source.name, qualityOf(o), o.source.media, o.capture))
        }
    }

    /** Once per process, after core is up and before anything new is queued. */
    fun resume(context: Context) {
        app = context.applicationContext
        val saved = runCatching { uniffi.core.resumablePreparing() }.getOrElse {
            Timber.tag("SendQueue").w(it, "nothing to resume"); emptyList()
        }
        val kept = saved.mapNotNull { Uri.parse(it.source).path }.toSet()
        sharedDir(context).listFiles()?.filter { it.path !in kept }?.forEach { it.delete() }
        saved.forEach { r ->
            val quality = SendQuality.entries.getOrElse(r.quality.toInt()) { SendQuality.Standard }
            val media = r.mime.startsWith("image/") || r.mime.startsWith("video/")
            enqueue(context, Job(r.conversationId, r.dispatchId, Uri.parse(r.source), r.mime, r.name, quality, media))
        }
    }

    fun enqueue(context: Context, job: Job) {
        app = context.applicationContext
        jobs[job.key] = job
        _progress.update { it + (job.key to -1f) }
        TransferService.sync(app)
        scope.launch {
            lanes.withPermit {
                if (job.key in cancelled) return@withPermit
                _progress.update { it + (job.key to 0f) }
                try { run(job) }
                catch (e: Exception) {
                    if (job.key !in cancelled) {
                        Timber.tag("SendQueue").w(e, "job failed")
                        val reason = (e as? uniffi.core.CoreException.Refused)?.msg ?: "Couldn't prepare this"
                        if (job.revise != null) failures.tryEmit(job.conversation.toHex() to reason)
                        else try { uniffi.core.failPreparing(job.conversation, job.dispatchId, reason) } catch (_: Exception) {}
                    }
                } finally { done(job) }
            }
        }
    }

    fun cancel(key: String) {
        val job = jobs[key] ?: return
        cancelled += key
        cancels[key]?.invoke()
        if (job.revise == null) scope.launch { try { uniffi.core.cancelPreparing(job.conversation, job.dispatchId) } catch (_: Exception) {} }
    }

    suspend fun poster(context: Context, key: String): ImageBitmap? {
        posters[key]?.let { return it }
        val job = jobs[key] ?: return null
        val bitmap = when {
            job.mime.startsWith("video/") -> videoPoster(context, job.uri, 480)?.first
            job.mime.startsWith("image/") -> decodeDownscaled(context, job.uri, 480)
            else -> null
        } ?: return null
        return bitmap.asImageBitmap().also { posters[key] = it }
    }

    private fun report(key: String, value: Float) {
        if (jobs.containsKey(key)) _progress.update { it + (key to value) }
    }

    private suspend fun run(job: Job) {
        val staged = if (!job.media || job.quality == SendQuality.Original) stageFile(job) else stageMedia(job) ?: stageFile(job)
        if (job.key in cancelled) { CoreBridge.discardStaged(staged); return }
        // ponytail: a replacement isn't resumed after a restart; give it a core job row if that matters.
        if (job.revise != null) try { CoreBridge.reviseWithStaged(job.conversation, job.dispatchId, staged, job.revise) }
            finally { CoreBridge.discardStaged(staged) }
        else uniffi.core.finishPreparing(job.conversation, job.dispatchId, staged)
    }

    /** Null when Android can't decode it as media: it goes as a file instead. */
    private suspend fun stageMedia(job: Job): ULong? {
        val hd = job.quality == SendQuality.HD
        if (hd && job.mime.startsWith("image/")) ultraHdr(job)?.let { file ->
            return try { stageFile(job, Uri.fromFile(file)) } finally { file.parentFile?.deleteRecursively() }
        }
        val media = CoreBridge.importMedia(app, job.uri, job.conversation) { report(job.key, it) }
        cancels[job.key] = { try { media.discard() } catch (_: Exception) {} }
        return withContext(Dispatchers.IO) {
            when (media.mediaKind().toInt()) {
                1 -> media.beginChatImage(hd).also { j -> cancels[job.key] = j::cancel }.stage().id
                2 -> media.beginChatVideoFor(null, hd, job.conversation, job.dispatchId).also { j -> cancels[job.key] = j::cancel }.stage().id
                else -> { media.discard(); null }
            }
        }
    }

    /** Core drops gain maps, so an HDR photo in HD is scaled here and kept as an Ultra HDR JPEG. */
    private suspend fun ultraHdr(job: Job): java.io.File? = withContext(Dispatchers.IO) {
        if (android.os.Build.VERSION.SDK_INT < 34) return@withContext null
        val bitmap = decodeDownscaledBlocking(app, job.uri, 4096)?.takeIf { it.hasGainmap() } ?: return@withContext null
        val file = java.io.File(app.cacheDir, "hdr-${job.key}/photo.jpg").apply { parentFile?.mkdirs() }
        runCatching { file.outputStream().use { bitmap.compress(android.graphics.Bitmap.CompressFormat.JPEG, 92, it) } }
            .onFailure { file.delete() }.getOrNull()?.takeIf { it }?.let { file }
    }

    /** Core reads the file on its own; this follows its progress until it is ready. */
    private suspend fun stageFile(job: Job, uri: Uri = job.uri): ULong {
        val id = stagePickedDocument(app, uri, job.conversation).id
        cancels[job.key] = { scope.launch { CoreBridge.discardStaged(id) } }
        while (true) {
            val item = CoreBridge.stagedItems().firstOrNull { it.id == id }
                ?: throw uniffi.core.CoreException.Refused("This file is no longer available")
            when (item.state.toInt()) {
                1 -> return id
                2 -> { CoreBridge.discardStaged(id); throw uniffi.core.CoreException.Refused(item.error ?: "Couldn't read this file") }
            }
            if (item.size > 0uL) report(job.key, item.progress.toFloat() / item.size.toFloat())
            delay(250)
        }
    }

    private fun done(job: Job) {
        jobs.remove(job.key)
        if (job.uri.scheme == "file" && jobs.values.none { it.uri == job.uri }) {
            job.uri.path?.let { java.io.File(it) }?.takeIf { it.parentFile == sharedDir(app) }?.delete()
        }
        cancels.remove(job.key)
        cancelled.remove(job.key)
        posters.remove(job.key)
        job.capture?.close()
        _progress.update { it - job.key }
        // Encoded copies no longer need the source; Original keeps its own grant for serving.
        if (job.media && job.quality != SendQuality.Original && job.uri.scheme == "content") {
            try { app.contentResolver.releasePersistableUriPermission(job.uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) } catch (_: Exception) {}
        }
        TransferService.sync(app)
    }

    internal val busy get() = jobs.isNotEmpty()
}
