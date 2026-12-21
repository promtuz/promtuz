package com.promtuz.chat

import android.os.Handler
import android.os.Looper

object HeadlessQr {
    private var displayed: Pair<Any, ByteArray>? = null
    private var scanner: Pair<Any, (String?, ByteArray?) -> Unit>? = null

    @Synchronized
    fun display(token: Any, bytes: ByteArray?) {
        if (!BuildConfig.HEADLESS_QR) return
        if (bytes == null) {
            if (displayed?.first === token) displayed = null
        } else {
            displayed = token to bytes.copyOf()
        }
    }

    @Synchronized
    fun clearDisplay(token: Any) {
        if (displayed?.first === token) displayed = null
    }

    @Synchronized
    fun snapshot(): ByteArray? {
        if (!BuildConfig.HEADLESS_QR) return null
        return displayed?.second?.copyOf()
    }

    @Synchronized
    fun installScanner(token: Any, sink: (String?, ByteArray?) -> Unit) {
        if (!BuildConfig.HEADLESS_QR) return
        scanner = token to sink
    }

    @Synchronized
    fun clearScanner(token: Any) {
        if (scanner?.first === token) scanner = null
    }

    fun inject(rawValue: String?, rawBytes: ByteArray?): String {
        if (!BuildConfig.HEADLESS_QR) return "disabled"
        val entry = synchronized(this) { scanner } ?: return "no_scanner"
        Handler(Looper.getMainLooper()).post {
            val sink = synchronized(this) { scanner }?.takeIf { it.first === entry.first }?.second ?: return@post
            sink(rawValue, rawBytes)
        }
        return "queued"
    }
}
