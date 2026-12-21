package com.promtuz.chat

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.Binder
import android.os.Bundle
import android.os.Process
import java.nio.charset.StandardCharsets
import java.util.Base64

class HeadlessQrProvider : ContentProvider() {
    override fun onCreate() = true

    private fun requireShell() {
        val uid = Binder.getCallingUid()
        if (uid != Process.myUid() && uid != Process.SHELL_UID && uid != Process.ROOT_UID) {
            throw SecurityException("headless QR is only available to adb")
        }
    }

    override fun query(
        uri: Uri, projection: Array<out String>?, selection: String?,
        selectionArgs: Array<out String>?, sortOrder: String?,
    ): Cursor {
        requireShell()
        val cursor = MatrixCursor(arrayOf("kind", "value"))
        if (!BuildConfig.HEADLESS_QR || uri.lastPathSegment != "displayed") return cursor
        val bytes = HeadlessQr.snapshot() ?: return cursor
        val text = String(bytes, StandardCharsets.ISO_8859_1)
        val ascii = bytes.all { (it.toInt() and 0xff) in 0x20..0x7e }
        val kind = if (ascii && text.startsWith("promtuz-link:")) "link" else "invite"
        cursor.addRow(arrayOf(kind, Base64.getEncoder().encodeToString(bytes)))
        return cursor
    }

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        requireShell()
        val out = Bundle()
        if (!BuildConfig.HEADLESS_QR) {
            out.putString("status", "disabled")
            return out
        }
        if (method != "scan") {
            out.putString("status", "unknown_method")
            return out
        }
        val bytes = try {
            Base64.getDecoder().decode(arg.orEmpty())
        } catch (_: IllegalArgumentException) {
            null
        }
        if (bytes == null || bytes.isEmpty()) {
            out.putString("status", "invalid")
            return out
        }
        val text = String(bytes, StandardCharsets.ISO_8859_1)
        val isLink = bytes.all { (it.toInt() and 0xff) in 0x20..0x7e } && text.startsWith("promtuz-link:")
        out.putString("status", if (isLink) HeadlessQr.inject(text, null) else HeadlessQr.inject(null, bytes))
        return out
    }

    override fun getType(uri: Uri): String = "vnd.android.cursor.dir/vnd.promtuz.headless.qr"
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0
}
