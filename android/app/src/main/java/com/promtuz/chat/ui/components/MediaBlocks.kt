package com.promtuz.chat.ui.components

import androidx.compose.runtime.produceState
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.material3.CircularProgressIndicator
import com.promtuz.chat.ui.stage.ChatMotion
import com.promtuz.chat.ui.text.MessageText
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.CornerRadius
import com.promtuz.chat.ui.text.clock

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.foundation.text.appendInlineContent
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.geometry.Offset
import androidx.compose.runtime.collectAsState
import com.promtuz.chat.utils.media.VoicePlayer
import androidx.compose.ui.text.Placeholder
import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layout
import androidx.compose.runtime.remember
import kotlin.math.roundToInt
import com.promtuz.chat.R
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.chat.domain.model.MessageContent
import com.promtuz.chat.ui.appearance.LocalChatAppearance
import com.promtuz.chat.ui.media.mediaOrigin
import com.promtuz.chat.ui.media.InlinePlayback
import com.promtuz.chat.ui.media.MediaItem
import com.promtuz.chat.ui.media.MediaFrame
import com.promtuz.chat.ui.media.MediaViewer
import com.promtuz.chat.ui.media.VideoSurface
import com.promtuz.chat.ui.media.rememberVideoPlayer
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import com.promtuz.chat.ui.appearance.LocalChatColors
import androidx.compose.ui.res.painterResource
import com.promtuz.chat.utils.media.EncodedImage
import com.promtuz.chat.utils.media.poster
import com.promtuz.chat.utils.media.StickerImage
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.promtuz.chat.utils.extensions.fromHex
import com.promtuz.chat.utils.extensions.toHex

private val AlbumGap = 2.dp

/** Sized from the stored dimensions, so an undecoded bitmap keeps the row's height. */
@Composable
fun ImageBlock(
    image: MessageContent.Image, textColor: Color, fontScale: Float, metaLabel: String,
    outgoing: Boolean = false,
    originKey: String? = null,
    onOpen: (() -> Unit)? = null,
) {
    val ratio = if (image.width > 0 && image.height > 0) image.width.toFloat() / image.height else 1f
    val corner = LocalChatAppearance.current.bubble.cornerRadius.dp
    val frame = remember(originKey) { MediaFrame() }
    Column {
        // No clip of its own: the bubble's shape does the rounding.
        Box(
            Modifier
                .mediaSize(ratio)
                .then(if (originKey != null) Modifier.mediaOrigin(originKey, corner) { frame.image } else Modifier)
                .then(if (onOpen != null) Modifier.tapOnly(onOpen) else Modifier)
                .background(textColor.copy(alpha = 0.10f)),
        ) {
            EncodedImage(
                bytes = image.encoded, poster = image.poster, contentDescription = null,
                modifier = Modifier.fillMaxSize(), contentScale = ContentScale.Crop,
                maxEdge = 2048, animate = MediaViewer.session == null,
                onFrameChanged = { frame.image = it }, cacheKey = image.cacheKey,
            )
            if (replacing(originKey, outgoing)) PreparingTile(originKey!!)
        }
        if (image.caption.isNotEmpty()) {
            Caption(image.caption, textColor, fontScale, metaLabel, outgoing, inset = true)
        }
    }
}

@Composable
fun AlbumBlock(
    album: MessageContent.Album, textColor: Color, fontScale: Float, metaLabel: String,
    outgoing: Boolean = false,
    onOpen: ((String) -> Unit)? = null,
    onDownload: ((String) -> Unit)? = null,
    onOpenFile: ((String) -> Unit)? = null,
) {
    val ratios = album.items.map { item ->
        when (val content = item.content) {
            is MessageContent.Image -> if (content.width > 0 && content.height > 0) content.width.toFloat() / content.height else 1f
            is MessageContent.Attachment -> content.thumb?.let { it.width.toFloat() / it.height } ?: 1f
            else -> 1f
        }
    }
    val cells = remember(ratios) { albumLayout(ratios) }
    Column {
        Layout(
            content = {
                album.items.forEach { item ->
                    val content = item.content
                    val frame = remember(item.dispatchIdHex) { MediaFrame() }
                    val open: (() -> Unit)? = when (content) {
                        is MessageContent.Image -> onOpen?.let { { it(item.dispatchIdHex) } }
                        is MessageContent.Attachment -> if (content.transferState == 2 && content.localPath != null) {
                            if (content.isMediaTile) onOpen?.let { { it(item.dispatchIdHex) } }
                            else onOpenFile?.let { { it(content.localPath) } }
                        } else null
                        else -> null
                    }
                    Box(
                        Modifier
                            .mediaOrigin(item.dispatchIdHex, 0.dp) { frame.image }
                            .then(if (open != null) Modifier.tapOnly(open) else Modifier)
                            .background(textColor.copy(alpha = 0.10f)),
                    ) {
                        when (content) {
                            is MessageContent.Image -> EncodedImage(
                                bytes = content.encoded, poster = content.poster, contentDescription = null,
                                modifier = Modifier.fillMaxSize(), contentScale = ContentScale.Crop,
                                maxEdge = 2048, animate = MediaViewer.session == null,
                                onFrameChanged = { frame.image = it }, cacheKey = content.cacheKey,
                            )
                            is MessageContent.Attachment -> MediaTileContent(
                                content, textColor, outgoing, item.dispatchIdHex, onDownload, open,
                                onFrameChanged = { frame.image = it },
                            )
                            else -> Unit
                        }
                    }
                }
            },
        ) { measurables, constraints ->
            val width = constraints.maxWidth
            val maxHeight = width * ALBUM_HEIGHT_RATIO
            // Normalise: a layout that leaves a strip unused spans out to the full width.
            val spanW = cells.maxOf { it.x + it.w }.coerceAtLeast(0.01f)
            val spanH = cells.maxOf { it.y + it.h }
            // Gaps sit only between cells; outer edges run to the bubble's edge.
            val half = (AlbumGap / 2).roundToPx()
            val placed = measurables.mapIndexed { i, m ->
                val c = cells[i]
                val left = (c.x / spanW * width).roundToInt() + if (c.x > 0.001f) half else 0
                val top = (c.y * maxHeight).roundToInt() + if (c.y > 0.001f) half else 0
                val right = ((c.x + c.w) / spanW * width).roundToInt() - if (c.x + c.w < spanW - 0.001f) half else 0
                val bottom = ((c.y + c.h) * maxHeight).roundToInt() - if (c.y + c.h < spanH - 0.001f) half else 0
                m.measure(Constraints.fixed((right - left).coerceAtLeast(1), (bottom - top).coerceAtLeast(1))) to IntOffset(left, top)
            }
            val height = placed.maxOf { it.second.y + it.first.height }
            layout(width, height) { placed.forEach { (p, at) -> p.place(at) } }
        }
        if (album.caption.isNotEmpty()) {
            Caption(album.caption, textColor, fontScale, metaLabel, outgoing, inset = true)
        }
    }
}

private fun Modifier.mediaSize(ratio: Float) = layout { measurable, constraints ->
    val maxW = constraints.maxWidth
    val maxH = MediaMaxHeight.roundToPx()
    val minW = (maxW * 0.45f).roundToInt()
    var w = minOf(maxW.toFloat(), maxH * ratio).roundToInt()
    var h = (w / ratio).roundToInt()
    if (w < minW) { w = minW; h = minOf(maxH, (w / ratio).roundToInt()) }
    if (h > maxH) h = maxH
    val placeable = measurable.measure(Constraints.fixed(w, h))
    layout(w, h) { placeable.place(0, 0) }
}

private val MediaMaxHeight = 360.dp

@Composable
fun AttachmentBlock(
    att: MessageContent.Attachment,
    textColor: Color,
    fontScale: Float,
    metaLabel: String,
    outgoing: Boolean,
    onDownload: ((String) -> Unit)?,
    onOpen: ((String) -> Unit)?,
) {
    val feedback = rememberAttachmentFeedback(att, outgoing, onDownload,
        onOpen?.let { open -> { att.localPath?.let(open) } })
    val preparing = att.preparing || replacing(att.dispatchIdHex, outgoing)
    var details by remember(att.dispatchIdHex) { mutableStateOf(false) }
    if (details && preparing) PreparingTransferSheet(att, outgoing) { details = false }
    Column {
        Row(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(12.dp))
                .background(textColor.copy(alpha = 0.06f))
                .padding(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Box(
                Modifier.size(40.dp).clip(RoundedCornerShape(8.dp)).background(textColor.copy(alpha = 0.10f)),
                Alignment.Center,
            ) {
                att.thumb?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
                    ?: FileGlyph(att.mime, textColor, LocalChatColors.current.accent)
            }
            Column(Modifier.weight(1f)) {
                Text(
                    att.name,
                    style = MaterialTheme.typography.bodyMedium,
                    color = textColor,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (preparing) Text(preparingLabel(att.dispatchIdHex), style = MaterialTheme.typography.labelMedium,
                    color = textColor.copy(alpha = 0.6f), modifier = Modifier.clickable { details = true })
                else TransferStatus(att, feedback, textColor.copy(alpha = 0.6f))
            }
            if (preparing) PreparingControl(att.dispatchIdHex, textColor)
            else TransferControl(feedback, textColor) {
                IconButton({ att.localPath?.let { onOpen?.invoke(it) } }) {
                    MorphIcon(MorphGlyph.Check, "Open attachment", Modifier.size(20.dp), tint = textColor)
                }
            }
        }
        Caption(att.caption, textColor, fontScale, metaLabel, outgoing, inset = false)
    }
}

val MessageContent.Attachment.isMediaTile: Boolean
    get() = (thumb != null || preparing) && (mime.startsWith("image/") || mime.startsWith("video/"))

@Composable
fun MediaTileBlock(
    att: MessageContent.Attachment, textColor: Color, fontScale: Float, metaLabel: String,
    outgoing: Boolean, originKey: String?, onDownload: ((String) -> Unit)?, onOpen: (() -> Unit)?,
) {
    val thumb = att.thumb
    val ratio = when {
        thumb != null -> thumb.width.toFloat() / thumb.height
        att.width > 0 && att.height > 0 -> att.width.toFloat() / att.height
        else -> 1f
    }
    val corner = LocalChatAppearance.current.bubble.cornerRadius.dp
    val ready = att.transferState == 2 && att.localPath != null
    val frame = remember(originKey) { MediaFrame() }
    Column {
        Box(
            Modifier
                .mediaSize(ratio)
                .then(if (originKey != null) Modifier.mediaOrigin(originKey, corner) { frame.image } else Modifier)
                .then(if (ready && onOpen != null) Modifier.tapOnly(onOpen) else Modifier)
                .background(textColor.copy(alpha = 0.10f)),
        ) {
            MediaTileContent(att, textColor, outgoing, originKey, onDownload, onOpen,
                onFrameChanged = { frame.image = it })
        }
        if (att.caption.isNotEmpty()) Caption(att.caption, textColor, fontScale, metaLabel, outgoing, inset = true)
    }
}

/** The same download, progress and playback controls serve both a lone tile and an album cell. */
@Composable
private fun BoxScope.MediaTileContent(
    att: MessageContent.Attachment, textColor: Color, outgoing: Boolean,
    originKey: String?, onDownload: ((String) -> Unit)?, onOpen: (() -> Unit)?,
    onFrameChanged: ((ImageBitmap?) -> Unit)? = null,
) {
    if (att.preparing || replacing(att.dispatchIdHex, outgoing)) {
        if (outgoing) PreparingTile(att.dispatchIdHex, att) else IncomingPreparingTile(att); return
    }
    val thumb = att.thumb
    val video = att.mime.startsWith("video/") && thumb != null
    val ready = att.transferState == 2 && att.localPath != null
    val feedback = rememberAttachmentFeedback(att, outgoing, onDownload, onOpen)
    if (thumb != null) EncodedImage(
        filePath = att.localPath.takeIf { ready && att.mime.startsWith("image/") }, poster = thumb, contentDescription = null,
        modifier = Modifier.fillMaxSize(), contentScale = ContentScale.Crop,
        maxEdge = 2048, animate = MediaViewer.session == null,
        onFrameChanged = onFrameChanged,
    ) else if (ready) Column(
        Modifier.align(Alignment.Center).padding(12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        FileGlyph(att.mime, textColor, LocalChatColors.current.accent)
        Text(att.name, color = textColor, style = MaterialTheme.typography.labelSmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
    val playingThumb = thumb?.takeIf { video && ready && originKey != null && InlinePlayback.key == originKey }
    val playingHere = playingThumb != null
    if (playingThumb != null && originKey != null) {
        val player = rememberVideoPlayer(att.localPath ?: return, active = true)
        DisposableEffect(player) {
            InlinePlayback.attach(originKey, player)
            onDispose { if (InlinePlayback.key == originKey) InlinePlayback.stop() }
        }
        LaunchedEffect(player.ended) { if (player.ended) InlinePlayback.stop() }
        VideoSurface(player, MediaItem(originKey, playingThumb, playingThumb.width, playingThumb.height), Modifier.fillMaxSize())
    }
    if (!ready || (video && !playingHere)) Box(
        Modifier.align(Alignment.Center).clip(RoundedCornerShape(24.dp))
            .then(if (!ready) Modifier.background(Color.Black.copy(alpha = 0.45f)) else Modifier),
        contentAlignment = Alignment.Center,
    ) {
        TransferControl(feedback, Color.White) {
            if (video && !playingHere) Image(painterResource(R.drawable.ic_media_play_badge), "Play",
                Modifier.size(48.dp).then(if (originKey != null)
                    Modifier.pressScale({ InlinePlayback.play(originKey) }) else Modifier))
        }
    }
    TransferStatus(att, feedback, Color.White,
        Modifier.align(Alignment.TopStart).padding(6.dp)
            .clip(RoundedCornerShape(8.dp)).background(Color.Black.copy(alpha = 0.45f))
    )
}

/** The foot row leaves its end free: the bubble lays the time and status there. */
@Composable
fun VoiceBlock(voice: MessageContent.Voice, textColor: Color, bubbleColor: Color = Promtuz.colors.card) {
    val context = LocalContext.current
    val playback by VoicePlayer.state.collectAsState()
    val mine = playback?.takeIf { it.dispatchIdHex == voice.dispatchIdHex }
    val playing = mine?.playing == true
    val position = mine?.positionMs ?: 0
    val fraction = if (voice.durationMs > 0) (position.toFloat() / voice.durationMs).coerceIn(0f, 1f) else 0f
    val total = clock(voice.durationMs + 500L)
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Box(
            Modifier
                .size(40.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(textColor)
                .clickable(onClickLabel = if (playing) "Pause" else "Play") {
                    VoicePlayer.toggle(context, voice.dispatchIdHex, voice.bytes, voice.mime)
                },
            Alignment.Center,
        ) {
            MorphIcon(
                if (playing) MorphGlyph.Pause else MorphGlyph.Play,
                if (playing) "Pause voice message" else "Play voice message",
                Modifier.size(20.dp),
                tint = bubbleColor,
                solid = true,
            )
        }
        Column(Modifier.width(VoiceWaveWidth), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Waveform(voice.waveform, fraction, textColor, Modifier.fillMaxWidth().height(22.dp))
            Text(
                if (mine != null) "${clock(position.toLong())} / $total" else total,
                style = VoiceTimeStyle,
                color = textColor.copy(alpha = 0.6f),
                maxLines = 1,
            )
        }
    }
}

private val VoiceWaveWidth = 150.dp
private val VoiceTimeStyle = TextStyle(fontSize = 12.sp, lineHeight = 14.sp)

/** Reserve the sticker's dimensions while downloading to keep chat layout stable. */
@Composable
fun StickerBlock(sticker: MessageContent.Sticker, textColor: Color) {
    val ref = sticker.sticker
    val ratio = (if (ref.width > 0 && ref.height > 0) ref.width.toFloat() / ref.height else 1f)
        .coerceIn(0.5f, 2f)
    val width = if (ratio >= 1f) StickerBox else StickerBox * ratio
    val height = width / ratio
    Box(
        Modifier
            .size(width, height)
            .clip(RoundedCornerShape(10.dp)),
        Alignment.Center,
    ) {
        StickerImage(
            ref, null, Modifier.fillMaxSize(),
            contentScale = ContentScale.Fit, animate = MediaViewer.session == null,
            placeholderColor = textColor.copy(alpha = 0.08f),
        )
    }
}

private val StickerBox = 160.dp

/** 3dp bars 2dp apart, resampled to fit; each bar takes the loudest sample in its slice. */
@Composable
private fun Waveform(samples: ByteArray, lit: Float, color: Color, modifier: Modifier) {
    Canvas(modifier) {
        val bar = 3.dp.toPx()
        val gap = 2.dp.toPx()
        val n = ((size.width + gap) / (bar + gap)).toInt().coerceAtLeast(1)
        val radius = CornerRadius(bar / 2)
        for (i in 0 until n) {
            val v = if (samples.isEmpty()) 0f else {
                val from = i * samples.size / n
                val to = maxOf(from + 1, (i + 1) * samples.size / n)
                (from until to).maxOf { samples[it].toInt() and 0xff } / 255f
            }
            val h = maxOf(bar, size.height * v)
            val played = (i + 0.5f) / n <= lit
            drawRoundRect(
                color.copy(alpha = if (played) 1f else 0.4f),
                Offset(i * (bar + gap), (size.height - h) / 2),
                Size(bar, h),
                radius,
            )
        }
    }
}

/** Reserves the corner meta slot inline so the timestamp never lands on the last glyph. */
@Composable
private fun Caption(
    text: String, textColor: Color, fontScale: Float, metaLabel: String,
    outgoing: Boolean, inset: Boolean,
) {
    val style = if (text.isEmpty()) MaterialTheme.typography.labelSmall
    else MaterialTheme.typography.bodyLarge.let { it.copy(fontSize = it.fontSize * fontScale) }
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer()
    val metaStyle = MaterialTheme.typography.labelSmall
    // Use the exact label and fixed status footprint rendered by MetaRow. The
    // measurer already caches; an outer remember would miss density/font changes.
    val labelSize = measurer.measure(metaLabel, metaStyle, maxLines = 1, softWrap = false).size
    val metaWidth = with(density) {
        val statusPx = if (outgoing) {
            BubbleStatusSize.roundToPx() + BubbleStatusGap.roundToPx()
        } else 0
        (labelSize.width + 8.dp.roundToPx() + statusPx).toSp()
    }
    val metaHeight = with(density) {
        maxOf(labelSize.height, if (outgoing) BubbleStatusSize.roundToPx() else 0).toSp()
    }

    val annotated = buildAnnotatedString {
        append(text)
        appendInlineContent("meta")
    }
    val inline = mapOf(
        "meta" to InlineTextContent(Placeholder(metaWidth, metaHeight, PlaceholderVerticalAlign.TextBottom)) {}
    )
    MessageText(
        annotated,
        if (inset) Modifier.padding(start = BubblePadH, end = BubblePadH, top = 4.dp, bottom = BubblePadV)
        else Modifier.padding(top = 4.dp),
        style = style,
        color = textColor,
        inlineContent = inline,
    )
}

@Composable
fun FileGlyph(mime: String, textColor: Color, accent: Color, modifier: Modifier = Modifier) {
    val label = when {
        mime == "application/pdf" -> R.drawable.ic_file_label_pdf
        mime.startsWith("audio/") -> R.drawable.ic_file_label_audio
        mime == "application/vnd.android.package-archive" -> R.drawable.ic_file_label_apk
        mime.contains("zip") || mime.contains("compressed") || mime.contains("rar") || mime.contains("tar") -> R.drawable.ic_file_label_zip
        mime.contains("spreadsheet") || mime.contains("excel") || mime == "text/csv" -> R.drawable.ic_file_label_xls
        mime.contains("word") || mime.contains("document") || mime.startsWith("text/") -> R.drawable.ic_file_label_doc
        else -> R.drawable.ic_file_label_generic
    }
    Box(modifier.size(28.dp)) {
        DrawableIcon(R.drawable.ic_file_base, Modifier.fillMaxSize(), tint = textColor)
        DrawableIcon(R.drawable.ic_file_badge, Modifier.fillMaxSize(), tint = accent)
        DrawableIcon(label, Modifier.fillMaxSize(), tint = Color.White)
    }
}

/** Saved at Send, still being encoded or read: the picked original stands in until the file exists. */
@Composable
private fun BoxScope.PreparingTile(key: String, att: MessageContent.Attachment? = null) {
    val context = androidx.compose.ui.platform.LocalContext.current
    var details by remember(key) { mutableStateOf(false) }
    if (details && att != null) PreparingTransferSheet(att, outgoing = true) { details = false }
    val poster by produceState<ImageBitmap?>(null, key) {
        value = com.promtuz.chat.utils.media.SendQueue.poster(context, key)
    }
    poster?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
    Box(
        Modifier.align(Alignment.Center).clip(RoundedCornerShape(24.dp)).background(Color.Black.copy(alpha = 0.45f)),
        contentAlignment = Alignment.Center,
    ) { PreparingControl(key, Color.White) }
    Text(
        preparingLabel(key), color = Color.White, style = MaterialTheme.typography.labelMedium,
        modifier = Modifier.align(Alignment.TopStart).padding(6.dp)
            .clip(RoundedCornerShape(8.dp)).background(Color.Black.copy(alpha = 0.45f))
            .then(if (att != null) Modifier.clickable { details = true } else Modifier)
            .padding(horizontal = 6.dp, vertical = 2.dp),
    )
}

/** The sender is still encoding it. Download pulls what exists so far and finishes once it is ready. */
@Composable
private fun BoxScope.IncomingPreparingTile(att: MessageContent.Attachment) {
    val context = androidx.compose.ui.platform.LocalContext.current
    var details by remember(att.dispatchIdHex) { mutableStateOf(false) }
    if (details) PreparingTransferSheet(att, outgoing = false) { details = false }
    val following by com.promtuz.core.CoreBridge.following.collectAsStateWithLifecycle()
    val row = following.firstOrNull { it.dispatchId.toHex() == att.dispatchIdHex }
    att.thumb?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
    val bytes = row?.bytes?.toLong() ?: 0L
    val estimate = remember(att.width, att.height, att.durationMs) {
        uniffi.core.estimatedVideoSize(att.width.toUInt(), att.height.toUInt(), att.durationMs.coerceIn(0, UInt.MAX_VALUE.toLong()).toUInt()).toLong()
    }
    Box(
        Modifier.align(Alignment.Center).clip(RoundedCornerShape(24.dp)).background(Color.Black.copy(alpha = 0.45f)),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(48.dp)
                .pressScale({ com.promtuz.core.CoreBridge.setFollowing(att.dispatchIdHex.fromHex(), row == null) })
                .semantics { contentDescription = if (row == null) "Download" else "Stop download" },
            contentAlignment = Alignment.Center,
        ) {
            AnimatedContent(row != null, transitionSpec = {
                fadeIn(ChatMotion.spec()) togetherWith fadeOut(ChatMotion.spec())
            }, contentAlignment = Alignment.Center, label = "follow") { on ->
                if (on) Box(contentAlignment = Alignment.Center) {
                    val known = estimate > 0 && bytes in 1..estimate
                    // Core stopped retrying until the sender is reachable again, so nothing should spin.
                    if (known || row?.active == false) {
                        val fraction by animateFloatAsState(if (known) bytes.toFloat() / estimate else 0f, ChatMotion.spec(), label = "following")
                        CircularProgressIndicator(progress = { fraction }, Modifier.size(28.dp), Color.White, strokeWidth = 2.dp)
                    } else CircularProgressIndicator(Modifier.size(28.dp), Color.White, strokeWidth = 2.dp)
                    MorphIcon(MorphGlyph.Close, null, Modifier.size(12.dp), tint = Color.White, strokeWidth = 1.75.dp)
                } else DrawableIcon(R.drawable.ic_media_download, Modifier.size(24.dp), tint = Color.White)
            }
        }
    }
    fun size(n: Long) = android.text.format.Formatter.formatShortFileSize(context, n)
    Text(
        when {
            estimate <= 0 -> if (bytes > 0) "Preparing · ${size(bytes)}" else "Preparing"
            // Past the estimate it was wrong, so only what arrived is certain.
            bytes > estimate -> "Preparing · ${size(bytes)}"
            row?.active == false -> "Waiting for sender · ~${size(estimate)}"
            row != null -> "Preparing ${(bytes * 100 / estimate).coerceAtMost(99)}% · ~${size(estimate)}"
            else -> "Preparing · ~${size(estimate)}"
        },
        color = Color.White, style = MaterialTheme.typography.labelMedium,
        modifier = Modifier.align(Alignment.TopStart).padding(6.dp)
            .clip(RoundedCornerShape(8.dp)).background(Color.Black.copy(alpha = 0.45f))
            .clickable { details = true }
            .padding(horizontal = 6.dp, vertical = 2.dp),
    )
}

/** A sent message whose media is being replaced. */
@Composable
private fun replacing(key: String?, outgoing: Boolean): Boolean =
    outgoing && key != null && com.promtuz.chat.utils.media.SendQueue.progress.collectAsState().value.containsKey(key)

@Composable
private fun preparingLabel(key: String): String {
    val progress = com.promtuz.chat.utils.media.SendQueue.progress.collectAsState().value[key]
    return when {
        progress == null -> "Couldn't prepare"
        progress < 0f -> "Waiting"
        else -> "Preparing ${(progress * 100).toInt()}%"
    }
}

/** The ring follows the work; tapping it cancels, which removes the message since nothing went out. */
@Composable
private fun PreparingControl(key: String, color: Color) {
    val progress = com.promtuz.chat.utils.media.SendQueue.progress.collectAsState().value[key]
    Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
        if (progress == null) {
            DrawableIcon(R.drawable.oi_info, Modifier.size(24.dp), tint = Promtuz.colors.danger)
            return@Box
        }
        Box(
            Modifier.size(44.dp)
                .pressScale({ com.promtuz.chat.utils.media.SendQueue.cancel(key) })
                .semantics { contentDescription = "Cancel" },
            contentAlignment = Alignment.Center,
        ) {
            if (progress > 0f) {
                val fraction by animateFloatAsState(progress.coerceIn(0f, 1f), ChatMotion.spec(), label = "preparing")
                CircularProgressIndicator(progress = { fraction }, Modifier.size(28.dp), color, strokeWidth = 2.dp)
            } else CircularProgressIndicator(Modifier.size(28.dp), color, strokeWidth = 2.dp)
            MorphIcon(MorphGlyph.Close, null, Modifier.size(12.dp), tint = color, strokeWidth = 1.75.dp)
        }
    }
}
