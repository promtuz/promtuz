package com.promtuz.chat.ui.screens

import android.app.ActivityManager
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.promtuz.chat.R
import com.promtuz.chat.presentation.state.ConnectionState
import com.promtuz.chat.ui.components.AppAlertDialog
import com.promtuz.chat.ui.components.AppButton
import com.promtuz.chat.ui.components.ButtonKind
import com.promtuz.chat.ui.components.RowSubtitleStyle
import com.promtuz.chat.ui.constants.Tweens
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.core.CoreBridge
import uniffi.core.Removal

/** Covers the app once core reports this device is off the account. */
@Composable
fun DeviceRemovedHost() {
    val connection by CoreBridge.connection.collectAsState()
    var removal by remember { mutableStateOf<Removal?>(null) }
    var viewing by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(connection) {
        if (connection == ConnectionState.Removed) removal = CoreBridge.deviceRemoval()
    }
    AnimatedVisibility(
        removal != null && !viewing,
        enter = fadeIn(Tweens.microInteraction(240)) + slideInVertically(Tweens.microInteraction(240)) { it / 12 },
        exit = fadeOut(Tweens.microInteraction(200)),
    ) {
        removal?.let { DeviceRemovedScreen(it, onView = { viewing = true }) }
    }
}

@Composable
private fun DeviceRemovedScreen(removal: Removal, onView: () -> Unit) {
    val context = LocalContext.current
    val c = Promtuz.colors
    val main = CoreBridge.isMainDevice()
    var confirm by remember { mutableStateOf(false) }
    val wipe = { context.getSystemService(ActivityManager::class.java).clearApplicationUserData(); Unit }

    BackHandler { }
    Surface(Modifier.fillMaxSize(), color = c.groupedPage) {
        Column(Modifier.fillMaxSize().systemBarsPadding().padding(horizontal = 24.dp)) {
            Column(
                Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Image(painterResource(R.drawable.logo_colored), null, Modifier.size(72.dp))
                Spacer(Modifier.height(28.dp))
                Text(
                    if (removal.by != null) "This device was removed" else "Your account was restored on another device",
                    style = TextStyle(fontSize = 28.sp, lineHeight = 34.sp, fontWeight = FontWeight.Medium),
                    color = c.text, textAlign = TextAlign.Center,
                )
                Spacer(Modifier.height(10.dp))
                Text(
                    when {
                        removal.by != null -> "${removal.by?.ifBlank { null } ?: "Your main phone"} removed it from your account. Its chats will be deleted from here."
                        main -> "Your chats stay here, read-only. If that wasn't you, restore it back with your recovery phrase."
                        else -> "Your chats stay here, read-only. Link this device again to keep using it."
                    },
                    style = RowSubtitleStyle.copy(fontSize = 15.sp, lineHeight = 22.sp), color = c.muted, textAlign = TextAlign.Center,
                )
            }
            if (removal.by != null) {
                AppButton("OK", onClick = wipe, modifier = Modifier.fillMaxWidth().padding(top = 12.dp, bottom = 16.dp))
            } else {
                AppButton(
                    if (main) "Restore with recovery phrase" else "Link again",
                    onClick = { confirm = true },
                    modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
                )
                AppButton("View chats", onClick = onView, kind = ButtonKind.Tonal,
                    modifier = Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 16.dp))
            }
        }
    }
    if (confirm) AppAlertDialog(
        onDismissRequest = { confirm = false },
        title = { Text("Delete chats from here?") },
        text = { Text("Promtuz starts over on this device. Chats that only exist here can't be brought back.") },
        confirmButton = { TextButton(wipe) { Text("Delete", color = MaterialTheme.colorScheme.error) } },
        dismissButton = { TextButton({ confirm = false }) { Text("Cancel") } },
    )
}
