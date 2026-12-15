package com.promtuz.core.call

import android.app.KeyguardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.lifecycle.lifecycleScope
import com.promtuz.chat.ui.screens.CallScreen
import com.promtuz.chat.ui.theme.PromtuzTheme
import com.promtuz.chat.ui.appearance.AppearanceStore
import kotlinx.coroutines.launch

/** Hosts only [CallScreen] and finishes when the call ends, so no call UI is left in the back stack. */
class CallActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (!CallController.AVAILABLE) { finish(); return }
        showOverLockScreen()
        enableEdgeToEdge()
        if (savedInstanceState == null) answerFrom(intent)

        lifecycleScope.launch {
            CallController.state.collect { if (it == null) finish() }
        }

        setContent {
            val appearance by AppearanceStore.appearance.collectAsState()
            PromtuzTheme(appearance = appearance) {
                val call by CallController.state.collectAsState()
                CallScreen(call)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        answerFrom(intent)
    }

    private fun answerFrom(intent: Intent) {
        if (intent.action != ACTION_ANSWER) return
        intent.getByteArrayExtra(EXTRA_CALL)?.let(CallController::requestAnswer)
    }

    override fun onUserLeaveHint() {
        val call = CallController.state.value
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            call?.video == true && call.phase == CallController.Phase.Connected
        ) {
            try { enterPictureInPictureMode(android.app.PictureInPictureParams.Builder().build()) } catch (_: Exception) {}
        }
    }

    private fun showOverLockScreen() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true)
            setTurnScreenOn(true)
            (getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager)
                ?.requestDismissKeyguard(this, null)
        } else {
            @Suppress("DEPRECATION")
            window.addFlags(
                android.view.WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED or
                    android.view.WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON,
            )
        }
    }

    companion object {
        /** The notification's Answer, carrying [EXTRA_CALL] so it can only answer that call. */
        const val ACTION_ANSWER = "com.promtuz.core.call.ANSWER"
        const val EXTRA_CALL = "call"

        fun launch(context: Context) {
            val intent = Intent(context, CallActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            context.startActivity(intent)
        }
    }
}
