package com.promtuz.chat.ui.components

import com.promtuz.chat.ui.theme.Promtuz

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.promtuz.chat.domain.model.STAGED_ATTACHMENT
import com.promtuz.chat.domain.model.StagedMedia
import com.promtuz.chat.ui.appearance.LocalChatColors
import com.promtuz.chat.ui.media.mediaOrigin

private val TileSize = 60.dp
private val TileRadius = 12.dp

@Composable
fun StagedStrip(items: List<StagedMedia>, onRemove: (ULong) -> Unit, onOpen: (StagedMedia) -> Unit, modifier: Modifier = Modifier) {
    LazyRow(
        modifier,
        contentPadding = PaddingValues(horizontal = 4.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        // toLong(): lazy keys are saved in a Bundle, which can't hold a boxed ULong.
        items(items, key = { it.id.toLong() }) { item -> StagedTile(item, { onOpen(item) }) { onRemove(item.id) } }
    }
}

@Composable
private fun StagedTile(item: StagedMedia, onOpen: () -> Unit, onRemove: () -> Unit) {
    val chat = LocalChatColors.current

    Box(Modifier.size(TileSize)) {
        Box(
            Modifier
                .fillMaxSize()
                .mediaOrigin(item.key, TileRadius) { item.preview }
                .clip(RoundedCornerShape(TileRadius))
                .clickable(onClickLabel = "Preview", onClick = onOpen)
                .background(if (item.failed) Promtuz.colors.danger.copy(alpha = 0.18f) else Promtuz.colors.cardHigh),
            contentAlignment = Alignment.Center,
        ) {
            item.preview?.let {
                Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            }
            if (item.preview == null && item.kind == STAGED_ATTACHMENT) Column(
                Modifier.padding(horizontal = 4.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                FileGlyph(item.mime, Promtuz.colors.muted, chat.accent, Modifier.size(24.dp))
                Text(
                    item.name,
                    style = MaterialTheme.typography.labelSmall,
                    color = Promtuz.colors.muted,
                    maxLines = 1,
                    overflow = TextOverflow.MiddleEllipsis,
                )
            }

            when {
                !item.ready && !item.failed -> Box(
                    Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.35f)),
                    contentAlignment = Alignment.Center,
                ) {
                    if (item.progress > 0 && item.size > 0) CircularProgressIndicator(
                        progress = { item.progress.toFloat() / item.size },
                        modifier = Modifier.size(22.dp),
                        color = chat.accent,
                        strokeWidth = 2.dp,
                        trackColor = Color.White.copy(alpha = 0.25f),
                    ) else CircularProgressIndicator(
                        Modifier.size(22.dp),
                        color = chat.accent,
                        strokeWidth = 2.dp,
                    )
                }
                item.failed -> MorphIcon(
                    MorphGlyph.Close, null,
                    Modifier.size(20.dp),
                    tint = Promtuz.colors.danger,
                )
            }
        }

        Box(
            Modifier
                .align(Alignment.TopEnd)
                .padding(2.dp)
                .size(18.dp)
                .clip(CircleShape)
                .background(Color.Black.copy(alpha = 0.7f))
                .clickable(onClick = onRemove),
            contentAlignment = Alignment.Center,
        ) {
            MorphIcon(MorphGlyph.Close, null, Modifier.size(11.dp), tint = Color.White, strokeWidth = 1.25.dp)
        }
    }
}
