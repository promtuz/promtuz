package com.promtuz.chat.ui.screens

import android.os.Build
import android.text.format.DateUtils
import androidx.compose.animation.AnimatedContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.maxLengthTrim
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import com.promtuz.chat.R
import com.promtuz.chat.security.rememberScreenLockCheck
import com.promtuz.chat.ui.components.*
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.chat.ui.theme.Radii
import com.promtuz.core.CoreBridge
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import timber.log.Timber
import uniffi.core.OwnDevice
import java.text.DateFormat
import java.util.Date

sealed interface LinkSheet {
    data object Connecting : LinkSheet
    data class Confirm(val name: String, val kind: Int) : LinkSheet
    data class Linking(val name: String) : LinkSheet
    data class Failed(val title: String, val line: String) : LinkSheet
}

class DevicesVM : ViewModel() {
    private val _devices = MutableStateFlow(emptyList<OwnDevice>())
    val devices = _devices.asStateFlow()
    val isMain = CoreBridge.isMainDevice()

    private val _sheet = MutableStateFlow<LinkSheet?>(null)
    val sheet = _sheet.asStateFlow()

    fun refresh() {
        viewModelScope.launch(Dispatchers.IO) {
            _devices.value = runCatching { CoreBridge.ownDevices() }.getOrDefault(emptyList())
        }
    }

    fun show(list: List<OwnDevice>) {
        _devices.value = list
    }

    /** Main starts unnamed; it takes the phone's name the first time its devices are shown. */
    private var named = false

    fun nameMain(label: String) {
        if (named) return
        named = true
        val main = _devices.value.firstOrNull { it.main && it.`this` && it.name.isBlank() } ?: return
        rename(main.id, label)
    }

    fun rename(id: UInt, name: String) {
        viewModelScope.launch {
            runCatching { CoreBridge.renameDevice(id, name) }.onFailure { Timber.tag("Devices").w(it, "rename failed") }
            refresh()
        }
    }

    private var scanId = 0

    /** Core finishes a scan even after the user gives up on it, so a stale result is declined. */
    fun scanned(code: String) {
        val id = ++scanId
        _sheet.value = LinkSheet.Connecting
        detached.launch {
            val result = try {
                val c = CoreBridge.linkScan(code)
                LinkSheet.Confirm(c.name, c.kind.toInt())
            } catch (e: Exception) {
                Timber.tag("Devices").w(e, "link scan failed")
                failure(e)
            }
            if (id != scanId) {
                if (result is LinkSheet.Confirm) decline()
                return@launch
            }
            _sheet.value = result
        }
    }

    fun link() {
        val confirm = _sheet.value as? LinkSheet.Confirm ?: return
        _sheet.value = LinkSheet.Linking(confirm.name)
        viewModelScope.launch {
            try {
                CoreBridge.linkDecide(true)
                _sheet.value = null
            } catch (e: Exception) {
                Timber.tag("Devices").w(e, "linking failed")
                _sheet.value = failure(e)
            }
            refresh()
        }
    }

    fun dismiss() {
        when (_sheet.value) {
            is LinkSheet.Linking -> return
            is LinkSheet.Confirm -> decline()
            LinkSheet.Connecting -> scanId++
            else -> {}
        }
        _sheet.value = null
    }

    override fun onCleared() {
        if (_sheet.value is LinkSheet.Confirm) decline()
        scanId++
    }

    private fun decline() {
        detached.launch { try { CoreBridge.linkDecide(false) } catch (_: Exception) {} }
    }

    fun remove(id: UInt) {
        viewModelScope.launch {
            runCatching { CoreBridge.removeDevice(id) }.onFailure { Timber.tag("Devices").w(it, "remove failed") }
            refresh()
        }
    }

    fun removeOthers() {
        viewModelScope.launch {
            runCatching { CoreBridge.removeOtherDevices() }.onFailure { Timber.tag("Devices").w(it, "remove all failed") }
            refresh()
        }
    }

    private fun failure(e: Exception): LinkSheet.Failed {
        val msg = e.message.orEmpty()
        return when {
            "expired" in msg -> LinkSheet.Failed("That code has expired", "Show a new one on the other device and scan again.")
            "already linked" in msg -> LinkSheet.Failed("That device is already linked", "Remove it first to link it again.")
            "most devices" in msg -> LinkSheet.Failed("You've linked 10 devices", "Remove one to link another.")
            "offline" in msg -> LinkSheet.Failed("You're offline", "Connect to the internet and scan again.")
            "link code" in msg -> LinkSheet.Failed("This isn't a device code", "On the other device, choose Link to another device.")
            else -> LinkSheet.Failed("Couldn't reach the other device", "Check that it's online and still showing the code.")
        }
    }
}

private const val MaxDevices = 10

/** Outlives the screen, so core's answer to a scan the user left can still be declined. */
private val detached = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.Main)


@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun DevicesScreen(vm: DevicesVM = viewModel()) {
    val c = Promtuz.colors
    val devices by vm.devices.collectAsState()
    val sheet by vm.sheet.collectAsState()
    var scanning by remember { mutableStateOf(false) }
    var details by remember { mutableStateOf<OwnDevice?>(null) }
    var removeAll by remember { mutableStateOf(false) }
    val screenLock = rememberScreenLockCheck()

    val context = LocalContext.current
    // Ticks each minute while visible, and on open.
    val now = rememberPresenceTime()
    LaunchedEffect(now) { vm.refresh() }
    LifecycleResumeEffect(Unit) {
        if (vm.isMain) vm.nameMain(deviceLabel(context))
        onPauseOrDispose {}
    }
    // Copy progress moves with main's snapshot cursor, so it's followed only while a copy runs.
    if (vm.isMain && devices.any { it.history != null }) LaunchedEffect(Unit) {
        com.promtuz.core.observeQuery(setOf("prefs")) { runCatching { CoreBridge.ownDevices() }.getOrNull() }
            .collect { it?.let(vm::show) }
    }

    val main = devices.firstOrNull { it.main }
    val mainName = main?.let { deviceName(it) } ?: "your main phone"
    val others = devices.filter { !it.`this` }.let { list -> list.sortedWith(compareByDescending<OwnDevice> { it.main }.thenByDescending { it.active }.thenByDescending { it.lastSeenMs }) }
    val full = devices.size >= MaxDevices

    GroupedScreen({ Text("Devices") }) { padding ->
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(padding.listPadding(top = 6.dp, bottom = 24.dp)),
        ) {
            Column(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(Radii.card)).background(cardFill()).padding(20.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(Modifier.size(64.dp).clip(RoundedCornerShape(Radii.badge)).background(c.accent.copy(alpha = 0.16f)), Alignment.Center) {
                    DrawableIcon(R.drawable.i_devices, size = 32.dp, tint = c.accent)
                }
                Text("Promtuz on all your devices", style = MaterialTheme.typography.titleMedium, color = c.text, textAlign = TextAlign.Center)
                Text(
                    "Use your account on a computer, tablet or another phone. Each one keeps working when this phone is off.",
                    style = RowSubtitleStyle, color = c.muted, textAlign = TextAlign.Center,
                )
                Spacer(Modifier.height(4.dp))
                when {
                    !vm.isMain -> Text("New devices are linked from ${mainName}.", style = RowSubtitleStyle, color = c.muted, textAlign = TextAlign.Center)
                    else -> {
                        AppButton("Link a device", { scanning = true }, Modifier.fillMaxWidth(), enabled = !full)
                        if (full) Text("You've linked $MaxDevices devices. Remove one to link another.", style = FootnoteStyle, color = c.muted, textAlign = TextAlign.Center)
                    }
                }
            }
            devices.firstOrNull { it.`this` }?.let { me ->
                CardGap()
                SettingsCard(header = "This device") {
                    DeviceRow(me, onClick = { details = me })
                }
            }
            if (others.isNotEmpty()) {
                CardGap()
                SettingsCard(header = if (vm.isMain) "Linked devices · ${others.size}" else "Other devices") {
                    others.forEach { d -> DeviceRow(d, onClick = { details = d }) }
                }
                if (vm.isMain && others.size > 1) {
                    CardGap()
                    SettingsCard {
                        SettingsRow("Remove all other devices", titleColor = c.danger, onClick = { removeAll = true })
                    }
                }
            }
            Text(
                "Messages are encrypted separately for each device. Removing one signs it out of your account.",
                Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp),
                style = FootnoteStyle, color = c.muted,
            )
        }
    }

    if (scanning) QrScannerSheet(
        onResult = {},
        onDismiss = { scanning = false },
        onLink = { scanning = false; vm.scanned(it) },
    )

    sheet?.let { s ->
        val linking by rememberUpdatedState(s is LinkSheet.Linking)
        val sheetState = androidx.compose.material3.rememberBottomSheetState(
            initialValue = androidx.compose.material3.SheetValue.Hidden,
            enabledValues = setOf(
                androidx.compose.material3.SheetValue.Hidden,
                androidx.compose.material3.SheetValue.Expanded,
            ),
            confirmValueChange = { it != androidx.compose.material3.SheetValue.Hidden || !linking },
        )
        AppBottomSheet(onDismissRequest = vm::dismiss, sheetState = sheetState, dismissEnabled = s !is LinkSheet.Linking) {
            LinkSheetContent(
                s,
                onLink = { screenLock("Link a device") { vm.link() } },
                onScanAgain = { vm.dismiss(); scanning = true },
                onCancel = vm::dismiss,
            )
        }
    }

    if (removeAll) AppAlertDialog(
        onDismissRequest = { removeAll = false },
        title = { Text("Remove ${others.size} devices?") },
        text = { Text("They will be signed out and stop getting your messages. This phone keeps everything.") },
        confirmButton = {
            TextButton({ removeAll = false; screenLock("Remove devices") { vm.removeOthers() } }) {
                Text("Remove", color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton({ removeAll = false }) { Text("Cancel") } },
    )

    details?.let { picked ->
        val d = devices.firstOrNull { it.id == picked.id } ?: picked
        DeviceSheet(
            d,
            isMain = vm.isMain,
            mainName = mainName,
            onRemove = { vm.remove(d.id); details = null },
            onRename = { vm.rename(d.id, it); details = null },
            onDismiss = { details = null },
        )
    }
}

@Composable
private fun LinkSheetContent(s: LinkSheet, onLink: () -> Unit, onScanAgain: () -> Unit, onCancel: () -> Unit) {
    val c = Promtuz.colors
    AnimatedContent(s, label = "link") { state ->
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(top = 28.dp, bottom = 32.dp).navigationBarsPadding(),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            when (state) {
                LinkSheet.Connecting -> {
                    CircularProgressIndicator()
                    Text("Connecting to the other device", style = RowSubtitleStyle, color = c.muted)
                }
                is LinkSheet.Confirm -> {
                    KindTile(state.kind)
                    Text("Link ${state.name}?", style = MaterialTheme.typography.titleLarge, color = c.text, textAlign = TextAlign.Center)
                    Text("It will read and send messages as you.", style = RowSubtitleStyle, color = c.muted, textAlign = TextAlign.Center)
                    Spacer(Modifier.height(4.dp))
                    AppButton("Link", onLink, Modifier.fillMaxWidth())
                    AppButton("Cancel", onCancel, Modifier.fillMaxWidth(), kind = ButtonKind.Tonal)
                }
                is LinkSheet.Linking -> {
                    CircularProgressIndicator()
                    Text("Linking ${state.name}", style = RowSubtitleStyle, color = c.muted)
                }
                is LinkSheet.Failed -> {
                    Text(state.title, style = MaterialTheme.typography.titleLarge, color = c.text, textAlign = TextAlign.Center)
                    Text(state.line, style = RowSubtitleStyle, color = c.muted, textAlign = TextAlign.Center)
                    Spacer(Modifier.height(4.dp))
                    AppButton("Scan again", onScanAgain, Modifier.fillMaxWidth())
                    AppButton("Cancel", onCancel, Modifier.fillMaxWidth(), kind = ButtonKind.Tonal)
                }
            }
        }
    }
}

@Composable
private fun DeviceSheet(d: OwnDevice, isMain: Boolean, mainName: String, onRemove: () -> Unit, onRename: (String) -> Unit, onDismiss: () -> Unit) {
    val c = Promtuz.colors
    var confirm by remember { mutableStateOf(false) }
    var loggingOut by remember { mutableStateOf(false) }
    var leaving by remember { mutableStateOf(false) }
    var offlineLogout by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf<String?>(null) }
    val context = LocalContext.current
    val app = context.applicationContext
    val wipe: () -> Unit = { app.getSystemService(android.app.ActivityManager::class.java).clearApplicationUserData() }
    AppBottomSheet(onDismissRequest = onDismiss) {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp).padding(top = 28.dp, bottom = 24.dp).navigationBarsPadding(),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            KindTile(d.kind.toInt())
            Text(deviceName(d), style = MaterialTheme.typography.titleLarge, color = c.text, textAlign = TextAlign.Center)
            val history = d.history
            if (history != null) {
                Text(copyLine(history), style = RowSubtitleStyle, color = c.accent)
                HistoryBar(history, Modifier.padding(horizontal = 48.dp))
            } else {
                Text(status(context, d), style = RowSubtitleStyle, color = if (d.active && !d.`this`) c.accent else c.muted)
            }
            Spacer(Modifier.height(8.dp))
            SettingsCard {
                if (d.app.isNotBlank() && !d.`this`) SettingsRow("App", value = d.app)
                if (d.system.isNotBlank()) SettingsRow("System", value = d.system)
                SettingsRow("Linked", value = DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(d.addedAtMs.toLong())))
            }
            if (isMain) {
                CardGap()
                SettingsCard {
                    SettingsRow("Rename", onClick = { renaming = deviceName(d) })
                    if (!d.main) SettingsRow("Remove device", titleColor = c.danger, onClick = { confirm = true })
                }
            } else if (d.`this`) {
                CardGap()
                SettingsCard {
                    SettingsRow("Log out", titleColor = c.danger, onClick = { loggingOut = true })
                }
            }
        }
    }
    renaming?.let { name ->
        AppAlertDialog(
            onDismissRequest = { renaming = null },
            title = { Text("Rename device") },
            text = { AppTextField(value = name, onValueChange = { renaming = it }, modifier = Modifier.fillMaxWidth(),
                inputTransformation = InputTransformation.maxLengthTrim(32)) },
            confirmButton = { TextButton({ renaming = null; onRename(name) }, enabled = name.isNotBlank()) { Text("Save") } },
            dismissButton = { TextButton({ renaming = null }) { Text("Cancel") } },
        )
    }
    if (loggingOut) AppAlertDialog(
        onDismissRequest = { if (!leaving) loggingOut = false },
        title = { Text("Log out of this device?") },
        text = { Text("Its chats will be deleted from here.") },
        confirmButton = {
            // Main hears first and takes this device off the list; offline, ask before wiping anyway.
            TextButton({
                leaving = true
                // Outlives the sheet: once a relay holds the note, the wipe must follow.
                leaveScope.launch {
                    val left = try { CoreBridge.leaveAccount(); true } catch (e: Exception) { Timber.tag("Devices").w(e, "leave failed"); false }
                    if (left) wipe() else { leaving = false; loggingOut = false; offlineLogout = true }
                }
            }, enabled = !leaving) {
                if (leaving) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                else Text("Log out", color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton({ loggingOut = false }, enabled = !leaving) { Text("Cancel") } },
    )
    if (offlineLogout) AppAlertDialog(
        onDismissRequest = { offlineLogout = false },
        title = { Text("Log out anyway?") },
        text = { Text("Couldn't tell $mainName. It will keep listing this device until you remove it there.") },
        confirmButton = { TextButton({ wipe() }) { Text("Log out", color = MaterialTheme.colorScheme.error) } },
        dismissButton = { TextButton({ offlineLogout = false }) { Text("Cancel") } },
    )
    if (confirm) AppAlertDialog(
        onDismissRequest = { confirm = false },
        title = { Text("Remove ${deviceName(d)}?") },
        text = { Text("It will be signed out and stop getting your messages. Your other devices keep everything.") },
        confirmButton = { TextButton({ confirm = false; onRemove() }) { Text("Remove", color = MaterialTheme.colorScheme.error) } },
        dismissButton = { TextButton({ confirm = false }) { Text("Cancel") } },
    )
}

private val leaveScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

@Composable
private fun DeviceRow(d: OwnDevice, onClick: () -> Unit) {
    val history = d.history
    SettingsRow(
        deviceName(d),
        icon = kindIcon(d.kind.toInt()),
        subtitle = history?.let(::copyLine) ?: subtitle(LocalContext.current, d),
        subtitleColor = if (history != null || (d.active && !d.`this`)) Promtuz.colors.accent else null,
        below = history?.let { { HistoryBar(it) } },
        trailing = Trailing.Chevron,
        onClick = onClick,
    )
}

@Composable
private fun KindTile(kind: Int) {
    val c = Promtuz.colors
    Box(Modifier.size(56.dp).clip(RoundedCornerShape(Radii.badge)).background(c.cardHigh), Alignment.Center) {
        DrawableIcon(kindIcon(kind), size = 28.dp, tint = c.text)
    }
}

/** The name the user gave this phone in system settings, else its model. */
internal fun deviceLabel(context: android.content.Context): String =
    (android.provider.Settings.Global.getString(context.contentResolver, "device_name")?.takeIf { it.isNotBlank() } ?: Build.MODEL).take(32)

private fun kindIcon(kind: Int) = if (kind == 2) R.drawable.oi_laptop else R.drawable.oi_devices

private fun deviceName(d: OwnDevice): String = d.name.ifBlank {
    if (d.`this`) Build.MODEL else if (d.main) "Main phone" else "Device ${d.id}"
}

private fun copyLine(p: uniffi.core.HistoryProgress) = historyPercent(p)?.let { "Copying history $it%" } ?: "Copying history"

/** "5 minutes ago", "Yesterday, 21:40", "Oct 2, 21:40". */
private fun ago(context: android.content.Context, ms: Long): String =
    DateUtils.getRelativeDateTimeString(context, ms, DateUtils.MINUTE_IN_MILLIS, DateUtils.WEEK_IN_MILLIS, 0).toString()

private fun platformOf(d: OwnDevice) = d.platform.ifBlank { when (d.kind.toInt()) { 1 -> "Tablet"; 2 -> "Computer"; else -> "Phone" } }

private fun subtitle(context: android.content.Context, d: OwnDevice): String {
    val platform = platformOf(d)
    return when {
        d.`this` -> listOf(platform, d.app).filter { it.isNotBlank() }.joinToString(" · ")
        d.active -> "$platform · Active now"
        d.lastSeenMs > 0u -> "$platform · ${ago(context, d.lastSeenMs.toLong())}"
        else -> "$platform · Linked ${DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(d.addedAtMs.toLong()))}"
    }
}

/** The sheet's line under the name, which sits above the App and Linked rows. */
private fun status(context: android.content.Context, d: OwnDevice): String = when {
    d.`this` -> platformOf(d)
    d.active -> "Active now"
    d.lastSeenMs > 0u -> "Last active ${ago(context, d.lastSeenMs.toLong())}"
    else -> platformOf(d)
}
