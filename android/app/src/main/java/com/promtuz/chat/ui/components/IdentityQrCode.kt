package com.promtuz.chat.ui.components

import com.promtuz.chat.ui.theme.Radii
import androidx.compose.runtime.getValue
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LoadingIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.promtuz.chat.HeadlessQr
import com.promtuz.chat.navigation.LocalNavCardExiting
import com.promtuz.chat.navigation.LocalNavForeground
import com.promtuz.chat.ui.views.QrView

@Composable
fun IdentityQrCode(
    data: State<ByteArray?>, modifier: Modifier = Modifier, visible: Boolean = true,
) {
    val context = LocalContext.current

    val containerColor = Color.White
    val modulesColor = Color.Black

    val lifecycleState by LocalLifecycleOwner.current.lifecycle.currentStateFlow.collectAsState()
    val shown = visible && LocalNavForeground.current && !LocalNavCardExiting.current &&
        lifecycleState.isAtLeast(Lifecycle.State.RESUMED)
    val data by data
    val loading by remember { derivedStateOf { data == null } }
    val qrView = remember { QrView(context) }
    val headlessToken = remember { Any() }
    LaunchedEffect(headlessToken, shown, data) {
        if (shown) HeadlessQr.display(headlessToken, data) else HeadlessQr.clearDisplay(headlessToken)
    }
    DisposableEffect(headlessToken) { onDispose { HeadlessQr.clearDisplay(headlessToken) } }

    Box(
        modifier
            .clip(RoundedCornerShape(Radii.modal))
            .background(containerColor)
            .padding(24.dp)
            .aspectRatio(1f)
    ) {
        AnimatedVisibility(loading, Modifier.align(Alignment.Center)) {
            LoadingIndicator(
                Modifier
                    .fillMaxSize(0.4f)
            )
        }

        AndroidView(factory = { qrView }, update = { v ->
            v.loading = loading
            if (data == null) {
                v.clear()
            } else {
                data?.let { v.content = it }
                v.regenerate()
            }
            v.color = modulesColor.toArgb()
            v.regenerate()
        })
    }
}