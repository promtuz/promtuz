package com.promtuz.chat.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.promtuz.chat.navigation.Routes
import com.promtuz.chat.presentation.viewmodel.AppVM
import com.promtuz.chat.security.BiometricUnlock
import com.promtuz.chat.security.PrivateChatSession
import com.promtuz.chat.security.hasScreenLock
import com.promtuz.chat.ui.components.*
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.chat.utils.extensions.fromHex
import com.promtuz.chat.utils.extensions.reason
import com.promtuz.core.CoreBridge
import com.promtuz.core.observeQuery
import kotlinx.coroutines.launch
import org.koin.compose.koinInject
import uniffi.core.LockPolicy

@Composable
fun LockSettingsScreen(conversation: String, name: String) {
    val app = koinInject<AppVM>()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val id = remember(conversation) { conversation.fromHex() }
    val settings by remember(conversation) {
        observeQuery(setOf("private_conversations", "private_sessions")) { uniffi.core.lockSettings(id) }
    }.collectAsState(uniffi.core.lockSettings(id))
    val tag by produceState<uniffi.core.HiddenTag?>(null, settings?.hidden) {
        value = if (settings?.hidden == true) runCatching { CoreBridge.hiddenTag(id) }.getOrNull() else null
    }
    var removing by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    // The lock was removed here or elsewhere; nothing is left to set.
    LaunchedEffect(settings == null) { if (settings == null && (app.navigator.backStack.lastOrNull() as? Routes.LockSettings)?.conversation == conversation) app.navigator.back() }
    val current = settings ?: return
    val policy = current.policy

    fun update(change: LockPolicy.() -> LockPolicy) {
        error = null
        runCatching { uniffi.core.setLockPolicy(id, policy.change()) }
            .onSuccess { PrivateChatSession.applyPolicy() }
            .onFailure { error = it.reason("Couldn't save this setting") }
    }

    GroupedScreen({ Text("Lock settings") }) { padding ->
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(padding.listPadding(top = 6.dp, bottom = 24.dp)),
        ) {
            SettingsCard(header = "Lock") {
                SettingsSwitchRow("Lock with a code", true, { if (!it) removing = true })
                SettingsRow("Change code", subtitle = if (current.pin) "PIN, 6 digits" else "Password", trailing = Trailing.Chevron,
                    onClick = { app.navigator.push(Routes.LockChat(conversation, mode = LockMode.Change)) })
                SettingsChoiceRow(
                    "Auto-lock",
                    choices = listOf(
                        Choice(0u, "When I leave the app"),
                        Choice(60u, "After 1 minute"),
                        Choice(300u, "After 5 minutes"),
                        Choice(3600u, "After 1 hour"),
                    ),
                    selected = policy.autoLockSecs,
                    onSelect = { v -> update { copy(autoLockSecs = v) } },
                )
                // A hidden chat opens from search, so there's no gate to offer a fingerprint.
                if (!current.hidden && (current.fingerprint || BiometricUnlock.available(context))) SettingsSwitchRow(
                    "Unlock with fingerprint", current.fingerprint,
                    { on ->
                        if (on) app.navigator.push(Routes.LockChat(conversation, mode = LockMode.Fingerprint))
                        else try { uniffi.core.setPrivateUnlockKey(id, null) } catch (_: Exception) {}
                    },
                )
            }
            if (current.hidden) {
                CardGap()
                SettingsCard(header = "Hide", footer = "To open it, search your code on the home screen.") {
                    SettingsSwitchRow("Hide while locked", true, { on ->
                        if (!on) scope.launch {
                            runCatching { CoreBridge.unhideConversation(id) }.onFailure { error = "Couldn't unhide this chat" }
                        }
                    }, subtitle = "Not in chats, search, contacts or notifications")
                    tag?.let { t ->
                        SettingsRow("Tag", subtitle = "Tells your hidden chats apart if you reset a code",
                            leading = { TagChip(t) }, leadingSize = 40.dp)
                    }
                }
            }
            CardGap()
            SettingsCard(header = "While locked") {
                SettingsChoiceRow(
                    "Notifications",
                    choices = listOf(
                        Choice(false, "Off", "Nothing until you open it"),
                        Choice(true, "“New message”", "Never says which chat or who"),
                    ),
                    selected = policy.notify,
                    onSelect = { v -> update { copy(notify = v) } },
                )
                SettingsChoiceRow(
                    "Incoming calls",
                    choices = listOf(
                        Choice(false, "Don't ring", "Calls are missed silently"),
                        Choice(true, "Ring as Unknown", "No name or photo until you answer"),
                    ),
                    selected = policy.ring,
                    onSelect = { v -> update { copy(ring = v) } },
                )
            }
            CardGap()
            SettingsCard(header = "Privacy") {
                SettingsSwitchRow("Allow screenshots", policy.screenshots, { v -> update { copy(screenshots = v) } },
                    subtitle = "Also hides the preview in recent apps")
            }
            CardGap()
            SettingsCard(header = "Reset") {
                SettingsChoiceRow(
                    "If you forget the code",
                    choices = listOf(
                        Choice(false, "Don't allow a reset", "The chat stays locked for good"),
                        Choice(true, "Reset and clear",
                            if (current.hidden) "Deletes this chat from this phone" else "Deletes this chat's history here"),
                    ),
                    selected = policy.resetAllowed,
                    onSelect = { v -> update { copy(resetAllowed = v) } },
                )
                if (policy.resetAllowed && (policy.resetAuth || context.hasScreenLock())) SettingsSwitchRow(
                    "Ask for screen lock first", policy.resetAuth, { v -> update { copy(resetAuth = v) } },
                )
            }
            error?.let { Text(it, Modifier.padding(start = 16.dp, end = 16.dp, top = 8.dp), style = FootnoteStyle, color = Promtuz.colors.danger) }
        }
    }
    if (removing) RemoveLockDialog(app, conversation, name) { removing = false }
}

/** The info screen's entry, shown only while the chat is open. */
@Composable
internal fun rememberLockSummary(conversation: String?, locked: Boolean): String? {
    val summary by remember(conversation, locked) {
        observeQuery(setOf("private_conversations", "private_sessions")) {
            conversation?.takeIf { locked }?.fromHex()
                ?.takeIf { uniffi.core.isPrivateConversationUnlocked(it) }
                ?.let { uniffi.core.lockSettings(it) }
                ?.let { s ->
                    val when_ = when (s.policy.autoLockSecs) {
                        0u -> "locks when you leave the app"
                        60u -> "locks after 1 minute"
                        300u -> "locks after 5 minutes"
                        else -> "locks after 1 hour"
                    }
                    "${if (s.pin) "PIN" else "Password"}, $when_"
                }
        }
    }.collectAsState(null)
    return summary
}
