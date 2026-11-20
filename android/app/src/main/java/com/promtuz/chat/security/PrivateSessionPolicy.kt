package com.promtuz.chat.security

/** No wall clock: deadlines survive sleep and are checked again before revealing content. */
internal class PrivateSessionPolicy {
    var armed = false
        private set
    private var deadline: Long? = null
    private var departed = false
    /** How long the chat stays open after the app is left; 0 locks at once. */
    private var grace = 0L

    fun arm(graceMs: Long = 0L) { armed = true; grace = graceMs.coerceAtLeast(0L) }
    fun clear() { armed = false; deadline = null; departed = false; grace = 0L }
    fun handoff(now: Long) {
        if (armed && deadline == null) deadline = now + HANDOFF_MS
    }
    fun remaining(now: Long): Long = deadline?.let { (it - now).coerceAtLeast(0) } ?: HANDOFF_MS
    fun depart(now: Long): Boolean {
        if (!armed) return false
        departed = true
        if (grace > 0) deadline = maxOf(deadline ?: 0L, now + grace)
        return if (deadline?.let { now < it } == true) false else lock()
    }
    fun resume(now: Long): Boolean {
        if (expire(now)) return true
        if (departed) { deadline = null; departed = false }
        return false
    }
    fun expire(now: Long): Boolean = if (armed && deadline?.let { now >= it } == true) lock() else false
    fun screenOff(now: Long): Boolean = if (armed && grace > 0) depart(now) else if (armed) lock() else false
    private fun lock(): Boolean { clear(); return true }
    companion object { const val HANDOFF_MS = 60_000L }
}
