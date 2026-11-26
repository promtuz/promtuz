package com.promtuz.chat.utils.media

import android.app.Notification
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import com.promtuz.chat.R
import com.promtuz.core.CoreBridge
import com.promtuz.core.push.Notifications
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import timber.log.Timber
import uniffi.core.AttachmentTransferRecord
import uniffi.core.FollowingRecord

/** Keeps the process alive while media is prepared, sent or downloaded, so leaving the app doesn't stop it. */
class TransferService : Service() {
    private class Work(val preparing: Map<String, Float>, transfers: List<AttachmentTransferRecord>, follows: List<FollowingRecord>) {
        val sending = transfers.filter { it.active && it.outgoing }
        val downloading = transfers.filter { it.active && !it.outgoing }
        val following = follows.filter { it.active }
        val idle get() = preparing.isEmpty() && sending.isEmpty() && downloading.isEmpty() && following.isEmpty()
        val type get() = when {
            Build.VERSION.SDK_INT >= 35 && preparing.isNotEmpty() -> ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROCESSING or ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            else -> ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        }

        fun notification(context: Context): Notification {
            fun count(n: Int, one: String, many: String) = if (n == 1) "1 $one" else "$n $many"
            val lines = listOfNotNull(
                preparing.size.takeIf { it > 0 }?.let { "Preparing ${count(it, "item", "items")}" },
                sending.size.takeIf { it > 0 }?.let { "Sending ${count(it, "file", "files")}" },
                (downloading.size + following.size).takeIf { it > 0 }?.let { "Downloading ${count(it, "file", "files")}" },
            )
            val running = preparing.values.filter { it >= 0f }
            val fraction = when {
                downloading.isNotEmpty() && downloading.all { it.total > 0uL } ->
                    downloading.sumOf { it.bytes.toDouble() } / downloading.sumOf { it.total.toDouble() }
                lines.size == 1 && running.isNotEmpty() -> running.average()
                else -> null
            }
            Notifications.ensureChannels(context)
            return NotificationCompat.Builder(context, Notifications.SYNC_CHANNEL)
                .setSmallIcon(R.drawable.i_notifications)
                .setContentTitle(lines.firstOrNull() ?: "Finishing up")
                .setContentText(lines.drop(1).joinToString(" · ").ifEmpty { null })
                .setProgress(100, ((fraction ?: 0.0) * 100).toInt(), fraction == null)
                .setOnlyAlertOnce(true)
                .setOngoing(true)
                .setSilent(true)
                .build()
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var watching: Job? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        scope.launch {
            val work = now()
            if (work.idle) { stop(); return@launch }
            runCatching {
                if (Build.VERSION.SDK_INT >= 29) startForeground(NOTIF_ID, work.notification(this@TransferService), work.type)
                else startForeground(NOTIF_ID, work.notification(this@TransferService))
                running = true
            }.onFailure { Timber.tag("TransferService").w(it, "not allowed to run in the foreground"); stop(); return@launch }
            if (watching == null) watching = scope.launch {
                val nm = getSystemService(NotificationManager::class.java)
                combine(SendQueue.progress, CoreBridge.attachmentTransfers, CoreBridge.following, ::Work).collect { w ->
                    // The polled flows start empty, so idle is confirmed against core before stopping.
                    if (w.idle && now().idle) stop()
                    // Android drops updates past about five a second.
                    else { nm.notify(NOTIF_ID, w.notification(this@TransferService)); delay(1000) }
                }
            }
        }
        return START_NOT_STICKY
    }

    private suspend fun now() = withContext(Dispatchers.IO) {
        Work(SendQueue.progress.value, runCatching { uniffi.core.attachmentTransfers() }.getOrDefault(emptyList()),
            runCatching { uniffi.core.followingPreparing() }.getOrDefault(emptyList()))
    }

    private fun stop() {
        running = false
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() { running = false; scope.coroutineContext[Job]?.cancel(); super.onDestroy() }

    companion object {
        private const val NOTIF_ID = 43
        @Volatile private var running = false

        /** Called whenever work begins; cheap once the service is up, since it watches for itself. */
        fun sync(context: Context) {
            if (running) return
            // A start from the background is refused on Android 12+; the work still runs while the process lives.
            runCatching { androidx.core.content.ContextCompat.startForegroundService(context, Intent(context, TransferService::class.java)) }
                .onFailure { Timber.tag("TransferService").w(it, "couldn't start") }
        }
    }
}
