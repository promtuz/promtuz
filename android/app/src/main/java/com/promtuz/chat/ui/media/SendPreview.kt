package com.promtuz.chat.ui.media

import android.content.res.Configuration
import android.text.format.Formatter
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import com.promtuz.chat.R
import com.promtuz.chat.domain.model.SendQuality
import com.promtuz.chat.ui.appearance.LocalChatColors
import com.promtuz.chat.ui.components.DrawableIcon
import com.promtuz.chat.ui.components.FileGlyph
import com.promtuz.chat.ui.components.FrostRole
import com.promtuz.chat.ui.components.LocalOnGlass
import com.promtuz.chat.ui.components.MorphGlyph
import com.promtuz.chat.ui.components.MorphIcon
import com.promtuz.chat.ui.components.floatingSurface
import com.promtuz.chat.ui.components.RowSubtitleStyle
import com.promtuz.chat.ui.components.RowTitleStyle
import com.promtuz.chat.ui.components.rememberSlabState
import com.promtuz.chat.ui.components.slabHost
import com.promtuz.chat.ui.components.slabOption
import androidx.compose.ui.semantics.Role
import com.promtuz.chat.ui.components.frost
import com.promtuz.chat.ui.text.EmojiFieldController
import com.promtuz.chat.ui.text.EmojiTextField
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.chat.ui.theme.Radii
import dev.chrisbanes.haze.HazeState

data class QualityOption(val quality: SendQuality, val size: Long, val note: String)

data class QualityMenu(val header: String, val options: List<QualityOption>)

/** The composer's side of a viewer opened on staged items. The chat keeps the fields current. */
class SendControls(
    val onCaption: (String) -> Unit,
    val onQuality: (SendQuality) -> Unit,
    val onRemove: (String) -> Unit,
    val onSend: () -> Unit,
) {
    var caption by mutableStateOf("")
    var busy by mutableStateOf(false)
    var quality by mutableStateOf(SendQuality.Standard)
    /** Null hides the chip: nothing staged can be re-encoded. */
    var menu by mutableStateOf<QualityMenu?>(null)
}

@Composable
internal fun SendChrome(
    controls: SendControls,
    haze: HazeState,
    items: List<MediaItem>,
    index: Int,
    alpha: Float,
    backProgress: () -> Float,
    onSelect: (Int) -> Unit,
    onBottomHeight: (Int) -> Unit,
    onBack: () -> Unit,
    onRemoved: () -> Unit,
    onSent: () -> Unit,
) {
    val item = items.getOrNull(index)
    if (item == null || alpha == 0f) return
    val white = Color.White
    val slide = with(LocalDensity.current) { 40.dp.toPx() }
    val landscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    Box(Modifier.fillMaxSize()) {
        Row(
            Modifier
                .fillMaxWidth()
                .graphicsLayer {
                    val back = backProgress()
                    this.alpha = alpha * (1f - back)
                    translationY = -lerp((1f - alpha) * slide, size.height, back)
                }
                .background(Brush.verticalGradient(listOf(Color.Black.copy(alpha = 0.6f), Color.Transparent)))
                .statusBarsPadding()
                .padding(bottom = 24.dp)
                .height(56.dp)
                .padding(start = 6.dp, end = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier.size(44.dp).clip(CircleShape).clickable(onClick = onBack),
                contentAlignment = Alignment.Center,
            ) { MorphIcon(MorphGlyph.Back, "Back", Modifier.size(24.dp), tint = white, strokeWidth = 2.dp) }
            Text(
                if (items.size > 1) "${index + 1} of ${items.size}" else "",
                style = MaterialTheme.typography.titleMedium, color = white,
                modifier = Modifier.weight(1f).padding(start = 6.dp),
            )
            controls.menu?.let { QualityChip(controls, it, haze) }
            Box(
                Modifier.size(44.dp).clip(CircleShape)
                    .clickable(enabled = !controls.busy) {
                        controls.onRemove(item.key)
                        if (items.size == 1) onRemoved()
                    }
                    .semantics { contentDescription = "Remove" },
                contentAlignment = Alignment.Center,
            ) { DrawableIcon(R.drawable.oi_trash, Modifier.size(22.dp), tint = white) }
        }

        Box(
            Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .graphicsLayer {
                    val back = backProgress()
                    this.alpha = alpha * (1f - back)
                    translationY = lerp((1f - alpha) * slide, size.height, back)
                }
                .background(Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = 0.6f))))
                .windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars))
                .onSizeChanged { onBottomHeight(it.height) }
                .padding(top = 24.dp, bottom = 8.dp),
        ) {
            val strip = @Composable { m: Modifier -> if (items.size > 1) SendStrip(items, index, onSelect, m) }
            val field = @Composable { m: Modifier -> CaptionRow(controls, haze, onSent, m) }
            if (landscape) Row(
                Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                strip(Modifier.weight(1f))
                field(Modifier.weight(1f))
            } else Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                strip(Modifier.fillMaxWidth())
                field(Modifier.fillMaxWidth().padding(horizontal = 8.dp))
            }
        }
    }
}

@Composable
private fun QualityChip(controls: SendControls, menu: QualityMenu, haze: HazeState) {
    var open by remember { mutableStateOf(false) }
    val vis = remember { MutableTransitionState(false) }
    vis.targetState = open
    val shape = RoundedCornerShape(Radii.small)
    Box {
        Row(
            Modifier
                .height(32.dp)
                .frost(haze, FrostRole.Floating, shape)
                .clickable(enabled = !controls.busy) { open = true }
                .padding(start = 10.dp, end = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            if (controls.busy) CircularProgressIndicator(
                Modifier.size(14.dp).padding(end = 2.dp), strokeWidth = 1.5.dp, color = Promtuz.colors.text,
            )
            Text(controls.quality.label, style = MaterialTheme.typography.labelLarge, color = Promtuz.colors.text)
            MorphIcon(MorphGlyph.ChevronDown, null, Modifier.size(16.dp), tint = Promtuz.colors.text, strokeWidth = 1.75.dp)
        }
        if (vis.currentState || vis.targetState) Popup(
            alignment = Alignment.TopEnd,
            offset = IntOffset(0, with(LocalDensity.current) { 36.dp.roundToPx() }),
            onDismissRequest = { open = false },
            properties = PopupProperties(focusable = true),
        ) {
            AnimatedVisibility(
                visibleState = vis,
                enter = scaleIn(tween(120), 0.85f, TransformOrigin(1f, 0f)) + fadeIn(tween(120)),
                exit = scaleOut(tween(100), 0.85f, TransformOrigin(1f, 0f)) + fadeOut(tween(100)),
            ) {
                QualityCard(menu, controls.quality, haze) { q -> open = false; controls.onQuality(q) }
            }
        }
    }
}

@Composable
private fun QualityCard(menu: QualityMenu, current: SendQuality, haze: HazeState, onPick: (SendQuality) -> Unit) {
    val context = LocalContext.current
    val c = Promtuz.colors
    val slab = rememberSlabState(vertical = true)
    val selected = menu.options.indexOfFirst { it.quality == current }
    Box(Modifier.padding(start = 24.dp, end = 8.dp, bottom = 32.dp).floatingSurface(RoundedCornerShape(Radii.menu), haze)) {
        CompositionLocalProvider(LocalOnGlass provides true) {
            Column(Modifier.width(272.dp).padding(start = 6.dp, end = 6.dp, top = 12.dp, bottom = 6.dp)) {
                Text(
                    menu.header, style = RowSubtitleStyle, color = c.muted,
                    modifier = Modifier.padding(start = 14.dp, end = 14.dp, bottom = 6.dp),
                )
                Column(
                    Modifier.slabHost(slab, selected, menu.options.size, c.glassFill, Radii.tile) { onPick(menu.options[it].quality) },
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    menu.options.forEachIndexed { i, option ->
                        val on = slab.shown(selected) == i
                        Column(
                            Modifier
                                .fillMaxWidth()
                                .slabOption(slab, i, i == selected, Role.RadioButton) { onPick(option.quality) }
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                "${option.quality.label} · ${Formatter.formatShortFileSize(context, option.size)}",
                                style = RowTitleStyle.copy(fontWeight = if (on) FontWeight.Medium else FontWeight.Normal),
                                color = if (on) c.accent else c.text,
                            )
                            Text(option.note, style = RowSubtitleStyle, color = c.muted)
                        }
                    }
                }
            }
        }
    }
}

val SendQuality.label get() = when (this) {
    SendQuality.Standard -> "Standard"
    SendQuality.HD -> "HD"
    SendQuality.Original -> "Original"
}

@Composable
private fun CaptionRow(controls: SendControls, haze: HazeState, onSent: () -> Unit, modifier: Modifier) {
    val field = remember { EmojiFieldController() }
    val accent = LocalChatColors.current.accent
    Row(
        modifier
            .heightIn(min = 48.dp)
            .frost(haze, FrostRole.Floating, RoundedCornerShape(Radii.field))
            .padding(start = 16.dp, end = 5.dp, top = 5.dp, bottom = 5.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        EmojiTextField(
            value = controls.caption,
            onValueChange = { if (!controls.busy) controls.onCaption(it) },
            acceptChanges = !controls.busy,
            textStyle = MaterialTheme.typography.bodyLarge.copy(color = Promtuz.colors.text),
            cursorColor = accent,
            controller = field,
            maxLines = 4,
            modifier = Modifier.weight(1f),
            decorationBox = { inner ->
                Box(Modifier.heightIn(min = 38.dp).padding(vertical = 7.dp), contentAlignment = Alignment.CenterStart) {
                    if (controls.caption.isEmpty()) Text(
                        "Add a caption", style = MaterialTheme.typography.bodyLarge, color = Promtuz.colors.muted,
                    )
                    inner()
                }
            },
        )
        Box(
            Modifier
                .padding(start = 8.dp)
                .size(38.dp)
                .clip(CircleShape)
                .background(accent)
                .clickable(enabled = !controls.busy) { onSent() }
                .semantics { contentDescription = "Send" },
            contentAlignment = Alignment.Center,
        ) {
            if (controls.busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
            else DrawableIcon(R.drawable.i_send, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onPrimary)
        }
    }
}

@Composable
private fun SendStrip(items: List<MediaItem>, index: Int, onSelect: (Int) -> Unit, modifier: Modifier) {
    val state = rememberLazyListState()
    LaunchedEffect(index) { state.animateScrollToItem(index.coerceAtLeast(0)) }
    val accent = LocalChatColors.current.accent
    Box(modifier, contentAlignment = Alignment.Center) {
        LazyRow(
            state = state,
            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 3.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            itemsIndexed(items, key = { _, it -> it.key }) { i, item ->
                val shape = RoundedCornerShape(10.dp)
                Box(
                    Modifier
                        .size(46.dp)
                        .then(if (i == index) Modifier.border(2.dp, accent, shape) else Modifier)
                        .padding(if (i == index) 3.dp else 0.dp)
                        .clip(RoundedCornerShape(if (i == index) 7.dp else 10.dp))
                        .background(Color.White.copy(alpha = 0.12f))
                        .clickable { onSelect(i) },
                    contentAlignment = Alignment.Center,
                ) {
                    val thumb = item.thumb
                    if (thumb != null) Image(thumb, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
                    else FileGlyph(item.mime, Color.White.copy(alpha = 0.7f), accent, Modifier.size(22.dp))
                }
            }
        }
    }
}

/** A picked document has nothing to show, so its page is a card with the name and size. */
@Composable
internal fun FileCard(item: MediaItem) {
    val context = LocalContext.current
    Column(
        Modifier
            .padding(32.dp)
            .clip(RoundedCornerShape(Radii.card))
            .background(Color.White.copy(alpha = 0.08f))
            .padding(horizontal = 28.dp, vertical = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        FileGlyph(item.mime, Color.White.copy(alpha = 0.8f), LocalChatColors.current.accent, Modifier.size(56.dp))
        Text(
            item.title, style = MaterialTheme.typography.titleMedium, color = Color.White,
            maxLines = 2, overflow = TextOverflow.MiddleEllipsis, textAlign = TextAlign.Center,
            modifier = Modifier.padding(top = 6.dp),
        )
        item.byteSize?.let {
            Text(Formatter.formatShortFileSize(context, it), style = MaterialTheme.typography.labelMedium,
                color = Color.White.copy(alpha = 0.7f))
        }
    }
}
