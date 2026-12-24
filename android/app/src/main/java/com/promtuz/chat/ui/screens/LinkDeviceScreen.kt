package com.promtuz.chat.ui.screens

import android.os.Build
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.maxLengthTrim
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import com.promtuz.chat.ui.components.*
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.chat.utils.extensions.toHex
import com.promtuz.core.CoreBridge
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import timber.log.Timber
import uniffi.core.LinkIntro

/** Survives configuration changes, so unfolding or a theme switch doesn't drop a link in progress. */
class LinkDeviceVM(label: String, private val tablet: Boolean) : ViewModel() {
    val name = MutableStateFlow(label)
    private val _code = MutableStateFlow<ByteArray?>(null)
    val code = _code.asStateFlow()
    private val _intro = MutableStateFlow<LinkIntro?>(null)
    val intro = _intro.asStateFlow()
    private val _notice = MutableStateFlow<String?>(null)
    val notice = _notice.asStateFlow()
    private val _linked = MutableStateFlow(CoreBridge.shouldLaunchApp())
    val linked = _linked.asStateFlow()

    private var job: Job? = null

    init { restart(0) }

    fun rename(value: String) {
        if (_intro.value != null) return
        name.value = value.take(32)
        restart(600)
    }

    /** A new code; any earlier one stops working. */
    private fun restart(wait: Long) {
        job?.cancel()
        if (_linked.value) return
        job = viewModelScope.launch {
            delay(wait)
            val kind: UByte = if (tablet) 1u else 0u
            while (true) {
                _intro.value = null
                _code.value = null
                try {
                    _code.value = CoreBridge.linkOffer(name.value.ifBlank { Build.MODEL }, kind).toByteArray(Charsets.ISO_8859_1)
                    _notice.value = null
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    Timber.tag("LinkDevice").w(e, "no code")
                    _code.value = null
                    _notice.value = "Can't reach the network. Trying again…"
                    delay(3000)
                    continue
                }
                try {
                    _intro.value = CoreBridge.linkAwaitMain()
                    CoreBridge.linkAwaitGrant()
                    _linked.value = true
                    return@launch
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    Timber.tag("LinkDevice").w(e, "link attempt ended")
                    if (_intro.value != null) _notice.value = "Linking didn't finish. Scan the new code to try again."
                }
            }
        }
    }

    override fun onCleared() {
        if (!_linked.value) CoreBridge.linkCancel()
    }
}

/** The new device's side of linking: show a code, wait for main to scan it, then for its approval. */
@Composable
fun LinkDeviceScreen(onLinked: () -> Unit) {
    val context = LocalContext.current
    val vm = viewModel { LinkDeviceVM(deviceLabel(context), context.resources.configuration.smallestScreenWidthDp >= 600) }
    val c = Promtuz.colors
    val name by vm.name.collectAsState()
    val intro by vm.intro.collectAsState()
    val notice by vm.notice.collectAsState()
    val linked by vm.linked.collectAsState()
    LaunchedEffect(linked) { if (linked) onLinked() }

    GroupedScreen({ Text("Link this device") }, connectionStatus = false) { padding ->
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(padding.listPadding(h = 24.dp, top = 12.dp)),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            AnimatedContent(intro, transitionSpec = { fadeIn() togetherWith fadeOut() }, label = "link") { who ->
                Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    if (who == null) {
                        IdentityQrCode(vm.code.collectAsState(), Modifier.widthIn(max = 320.dp).fillMaxWidth())
                        Text(
                            "On your main phone, open Settings › Devices › Link a device.",
                            style = MaterialTheme.typography.bodyLarge, color = c.text, textAlign = TextAlign.Center,
                        )
                    } else {
                        Spacer(Modifier.height(24.dp))
                        Avatar(who.name, size = 96.dp, identityKey = who.ipk.toHex())
                        Text("Approve on ${who.name}'s phone", style = MaterialTheme.typography.titleLarge, color = c.text, textAlign = TextAlign.Center)
                        Text("Tap Link on your main phone to finish.", style = RowSubtitleStyle, color = c.muted, textAlign = TextAlign.Center)
                        CircularProgressIndicator()
                    }
                }
            }
            notice?.let { Text(it, style = RowSubtitleStyle, color = c.danger, textAlign = TextAlign.Center) }
            AppTextField(
                value = name,
                onValueChange = vm::rename,
                label = "Shows up as",
                readOnly = intro != null,
                inputTransformation = InputTransformation.maxLengthTrim(32),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}
