package com.promtuz.chat.ui.components

import androidx.compose.foundation.shape.CircleShape
import com.promtuz.chat.ui.theme.Promtuz

import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.SheetState
import androidx.compose.material3.SheetValue
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlin.math.min

private val BackDropMax = 96.dp
private const val BackDropFraction = 0.15f
private const val BackSettleMs = 260

@Composable
fun AppBottomSheet(
    onDismissRequest: () -> Unit,
    modifier: Modifier = Modifier,
    sheetState: SheetState = rememberBottomSheetState(
        initialValue = SheetValue.Hidden,
        enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    ),
    dismissEnabled: Boolean = true,
    contentWindowInsets: @Composable () -> WindowInsets = { BottomSheetDefaults.modalWindowInsets },
    content: @Composable ColumnScope.() -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismissRequest,
        modifier = modifier,
        sheetState = sheetState,
        shape = RectangleShape,
        containerColor = Color.Transparent,
        contentColor = Promtuz.colors.text,
        scrimColor = ModalScrim,
        dragHandle = null,
        contentWindowInsets = { WindowInsets(0) },
        properties = ModalBottomSheetProperties(shouldDismissOnBackPress = false),
    ) {
        FloatingSurfaces.Track()
        val scope = rememberCoroutineScope()
        val drop = remember { Animatable(0f) }
        PredictiveBackHandler(sheetState.targetValue != SheetValue.Hidden) { events ->
            try {
                events.collect { drop.snapTo(it.progress) }
                if (dismissEnabled) {
                    scope.launch { sheetState.hide() }
                        .invokeOnCompletion { if (!sheetState.isVisible) onDismissRequest() }
                } else drop.animateTo(0f, tween(BackSettleMs))
            } catch (e: CancellationException) {
                drop.animateTo(0f, tween(BackSettleMs))
            }
        }
        Box(
            Modifier
                .fillMaxWidth()
                .graphicsLayer {
                    translationY =
                        drop.value * min(size.height * BackDropFraction, BackDropMax.toPx())
                }
                .sheetSurface(),
        ) {
            androidx.compose.runtime.CompositionLocalProvider(LocalOnGlass provides true) {
            Column(Modifier.windowInsetsPadding(contentWindowInsets())) {
                Box(
                    Modifier
                        .fillMaxWidth()
                        .padding(vertical = 8.dp),
                    contentAlignment = Alignment.Center
                ) {
                    Box(
                        Modifier
                            .width(36.dp)
                            .height(4.dp)
                            .clip(CircleShape)
                            .background(Promtuz.colors.muted.copy(alpha = 0.5f))
                    )
                }
                content()
            }
            }
        }
    }
}
