package com.promtuz.chat.ui.screens

import com.promtuz.chat.navigation.LocalNavForeground
import com.promtuz.chat.security.PrivateChatSession
import com.promtuz.chat.ui.components.ChatDatePicker
import com.promtuz.chat.ui.components.DrawableIcon
import com.promtuz.chat.ui.components.HiddenNotice
import com.promtuz.chat.ui.stage.ChatMotion
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import com.promtuz.chat.ui.components.TextButton
import com.promtuz.chat.ui.components.AppAlertDialog
import android.content.ClipData
import android.content.Context
import androidx.compose.ui.platform.LocalContext
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.draw.clip
import com.promtuz.chat.ui.theme.Promtuz
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import com.promtuz.chat.R
import com.promtuz.chat.domain.model.MessageContent
import com.promtuz.chat.domain.model.StickerRef
import com.promtuz.chat.domain.model.UiMessage
import com.promtuz.chat.navigation.Routes
import com.promtuz.chat.presentation.viewmodel.AppVM
import com.promtuz.chat.presentation.viewmodel.ChatVM
import com.promtuz.chat.presentation.viewmodel.pendingChatSearch
import com.promtuz.chat.presentation.viewmodel.StickersVM
import com.promtuz.chat.ui.components.MessageInfoSheet
import com.promtuz.chat.ui.components.StickerPackSheet
import com.promtuz.chat.ui.media.MediaViewer
import com.promtuz.chat.ui.media.LocalMediaClip
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import com.promtuz.chat.ui.media.chatMediaItems
import org.koin.androidx.compose.koinViewModel
import org.koin.compose.koinInject
import com.promtuz.chat.ui.appearance.DoubleTapAction
import com.promtuz.chat.ui.appearance.LocalChatAppearance
import com.promtuz.chat.ui.appearance.LocalChatColors
import com.promtuz.chat.ui.components.ChatBottomBar
import com.promtuz.chat.ui.components.ChatTopBar
import com.promtuz.chat.ui.components.ChatDateDivider
import com.promtuz.chat.ui.components.rememberChatCalendar
import com.promtuz.chat.ui.components.ComposerMetrics
import com.promtuz.chat.ui.components.rememberComposerMetrics
import com.promtuz.chat.ui.components.NotificationPrimer
import com.promtuz.chat.ui.components.MenuAction
import com.promtuz.chat.ui.components.MenuAnchor
import com.promtuz.chat.ui.components.MessageBubble
import com.promtuz.chat.ui.components.MessageContextMenu
import com.promtuz.chat.ui.components.MessageMenuState
import com.promtuz.chat.ui.components.SwipeToReply
import com.promtuz.chat.ui.theme.bottomScrim
import com.promtuz.chat.ui.components.TypingBubble
import com.promtuz.chat.ui.components.rememberChatWallpaper
import com.promtuz.chat.ui.stage.MessageStage
import com.promtuz.chat.ui.stage.rememberMessageStageState
import com.promtuz.chat.ui.text.clock
import dev.chrisbanes.haze.hazeSource
import dev.chrisbanes.haze.rememberHazeState
import androidx.compose.ui.text.style.TextAlign
import com.promtuz.chat.ui.components.BubbleTextLayouts
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private fun openAttachment(context: Context, path: String, mime: String?) {
    try { com.promtuz.chat.utils.media.openMediaPath(context, path, mime) } catch (_: Exception) {}
}

@Composable
fun ChatScreen(routeName: String, viewModel: ChatVM) {
    val pendingSearch by pendingChatSearch.collectAsState()
    LaunchedEffect(pendingSearch) {
        if (pendingSearch == viewModel.conversationHex) { viewModel.openSearch(); pendingChatSearch.value = null }
    }
    val foreground = LocalNavForeground.current
    if (foreground) androidx.lifecycle.compose.LifecycleResumeEffect(viewModel) {
        com.promtuz.core.push.PushNotifier.viewing(viewModel.conversationHex, true)
        viewModel.setChatForeground(true)
        onPauseOrDispose {
            com.promtuz.core.push.PushNotifier.viewing(viewModel.conversationHex, false)
            viewModel.setChatForeground(false)
        }
    }
    // Capture once: Scaffold must receive rows and load state from the same snapshot.
    val messageSnapshot = viewModel.messages.collectAsState().value
    val messages = messageSnapshot.orEmpty()
    val typingMembers by viewModel.typingBubbleMembers.collectAsState()
    val typing = typingMembers.isNotEmpty()
    val isGroup by viewModel.isGroup.collectAsState()
    val isSaved by viewModel.isSaved.collectAsState()
    // The route's name is a snapshot; a group's live title replaces it, a 1:1 keeps it.
    val title by viewModel.title.collectAsState()
    val name = title.ifEmpty { routeName }
    val appearance = LocalChatAppearance.current
    val layout = appearance.layout
    val mergeWindowMs = layout.mergeWindowSecs * 1000L
    val wallpaper = rememberChatWallpaper(appearance.wallpaper)
    val hazeState = rememberHazeState()
    val menuHaze = rememberHazeState()
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val calendar = rememberChatCalendar()
    var selectedDate by remember { mutableStateOf<java.time.LocalDate?>(null) }

    if (PrivateChatSession.active.value != viewModel.conversationHex) NotificationPrimer()

    var groupingNow by remember { mutableStateOf(System.currentTimeMillis()) }
    LaunchedEffect(messages.firstOrNull()?.key, typingMembers, mergeWindowMs, calendar) {
        groupingNow = System.currentTimeMillis()
        val remaining = (messages.firstOrNull()?.timestampMs ?: 0L) + mergeWindowMs - groupingNow
        if (typing && remaining >= 0) {
            delay(remaining + 1)
            groupingNow = System.currentTimeMillis()
        }
    }
    val justHidden = HiddenNotice.conversation.collectAsState().value == viewModel.conversationHex
    DisposableEffect(viewModel.conversationHex) {
        onDispose {
            HiddenNotice.conversation.compareAndSet(viewModel.conversationHex, null)
        }
    }
    val rows = remember(messages, mergeWindowMs, typing, typingMembers, isGroup, groupingNow, calendar, justHidden) {
        buildChatRows(messages, mergeWindowMs, typing, typingMembers, isGroup, groupingNow, calendar.zone, justHidden)
    }
    val stage = rememberMessageStageState()
    val metrics = rememberComposerMetrics()

    // Own sends scroll to the bottom; incoming rows use the stage's near-bottom follow.
    val newestOutKey = (rows.firstOrNull { it is ChatRow.Msg } as? ChatRow.Msg)
        ?.msg?.takeIf { it.outgoing }?.key
    var lastOutKey by remember { mutableStateOf(newestOutKey) }
    LaunchedEffect(newestOutKey) {
        val ownSend = newestOutKey != null && newestOutKey != lastOutKey
        lastOutKey = newestOutKey
        if (ownSend) stage.scrollToBottom()
    }

    val menu = remember(viewModel) { MessageMenuState(viewModel::toggleReaction) }
    var confirmDelete by remember { mutableStateOf<PendingDelete?>(null) }
    var pendingInfo by remember { mutableStateOf<UiMessage?>(null) }
    var infoMessage by remember { mutableStateOf<UiMessage?>(null) }
    // Finish lowering the selected bubble before presenting the sheet.
    LaunchedEffect(menu.isOpen, pendingInfo) {
        if (!menu.isOpen && pendingInfo != null) {
            infoMessage = pendingInfo
            pendingInfo = null
        }
    }
    var packSheet by remember { mutableStateOf<StickerRef?>(null) }
    val appVM = koinInject<AppVM>()
    val stickersVM = koinViewModel<StickersVM>()

    // Pin the menu's row so it holds still while everything else moves around it.
    LaunchedEffect(menu.anchor) {
        val anchor = menu.anchor
        if (anchor != null) stage.pin(anchor.msg.key, anchor.bounds.bottom)
        else stage.unpin()
    }

    var highlightKey by remember { mutableStateOf<String?>(null) }
    fun jumpToQuoted(didHex: String) {
        val target = (rows.firstOrNull { it is ChatRow.Msg && it.msg.dispatchIdHex == didHex } as? ChatRow.Msg)
            ?: return
        scope.launch {
            stage.scrollToKey(target.msg.key)
            highlightKey = target.msg.key
            delay(1400)
            if (highlightKey == target.msg.key) highlightKey = null
        }
    }
    // A search hit may still be loading: hold its id until the row is on the stage.
    var pendingJump by remember { mutableStateOf<String?>(null) }
    val messageToShow by appVM.messageToShow.collectAsState()
    LaunchedEffect(messageToShow, foreground) {
        val target = messageToShow?.takeIf { it.conversation == viewModel.conversationHex && foreground }
            ?: return@LaunchedEffect
        try {
            pendingJump = viewModel.revealMessage(target.dispatchId, target.timestampMs)
            if (pendingJump == null) android.widget.Toast.makeText(context, "Message no longer available", android.widget.Toast.LENGTH_SHORT).show()
            appVM.consumeMessage(target)
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (_: Exception) {
            appVM.consumeMessage(target)
            android.widget.Toast.makeText(context, "Couldn't open this message", android.widget.Toast.LENGTH_SHORT).show()
        }
    }
    LaunchedEffect(Unit) { viewModel.jump.collect { pendingJump = it } }
    LaunchedEffect(pendingJump, rows) {
        val did = pendingJump ?: return@LaunchedEffect
        if (rows.any { rowKey(it) == did }) {
            pendingJump = null
            // Clearing the pending key restarts this effect; the actual glide
            // must outlive that restart and reactive message-list updates.
            scope.launch {
                stage.scrollToKey(did)
                highlightKey = did
                delay(1400)
                if (highlightKey == did) highlightKey = null
            }
        }
    }

    Box {
        Box(Modifier.hazeSource(menuHaze)) {
        Scaffold(
            topBar = { ChatTopBar(name, viewModel, hazeState) },
            bottomBar = {
                ChatBottomBar(
                    viewModel, hazeState, metrics, onJumpTo = ::jumpToQuoted,
                    onManageStickers = { appVM.navigator.push(Routes.Stickers) },
                    onCreateStickerPack = { appVM.navigator.push(Routes.NewStickerPack()) },
                    onRequestGone = { appVM.navigator.back() },
                )
            },
        ) { padding ->
        // Wallpaper + stage are the haze source; the translucent bars sample them.
        // contentPadding (not an outer padding) so messages draw under the bars.
        val stageCoords = remember { arrayOfNulls<androidx.compose.ui.layout.LayoutCoordinates>(1) }
        Box(
            Modifier
                .fillMaxSize()
                .then(wallpaper)
                .hazeSource(hazeState)
                .onGloballyPositioned { stageCoords[0] = it },
        ) {
            val handoff by viewModel.typingHandoff.collectAsState()
            val density = LocalDensity.current
            // Scaffold's inset lands a frame behind the composer's reveal, so the stage
            // samples the bar's own footprint during measure instead.
            val stagePadding = remember(padding, metrics, density) {
                ComposerPadding(padding.calculateTopPadding(), metrics, density)
            }
            // The media viewer flies pictures only within the strip between the bars, never over their blur.
            val topPadPx = with(density) { stagePadding.calculateTopPadding().toPx() }
            val bottomPadPx = with(density) { stagePadding.calculateBottomPadding().toPx() }
            CompositionLocalProvider(LocalMediaClip provides {
                stageCoords[0]?.takeIf { it.isAttached }?.boundsInWindow()?.let { r ->
                    Rect(r.left, r.top + topPadPx, r.right, r.bottom - bottomPadPx)
                }
            }) {
            MessageStage(
                rows = rows,
                historyLoaded = messageSnapshot != null,
                key = ::rowKey,
                state = stage,
                contentPadding = stagePadding,
                pushBottom = { with(density) { metrics.pushPx.toDp() } },
                modifier = Modifier.fillMaxSize(),
                animateOnInitialFill = { it is ChatRow.Typing },
                // A real typing handoff or a send prepared by this composer owns its
                // entrance even if it happens while the initial query is returning.
                morphFrom = { r -> if (r is ChatRow.Msg && r.msg.key == handoff) "typing" else null },
                entranceClock = { r ->
                    if (r is ChatRow.Msg && r.msg.outgoing) {
                        metrics.sendTransition?.claim()
                    } else null
                },
                enterFromBelow = { r -> if (r is ChatRow.Msg) metrics.composerPx.toFloat() else 0f },
                horizontalPivotInset = 12.dp,
                stickyHeader = { it is ChatRow.Date },
                transformOrigin = { r ->
                    when (r) {
                        is ChatRow.Msg -> TransformOrigin(if (r.msg.outgoing) 1f else 0f, 1f)
                        is ChatRow.Typing -> TransformOrigin(0f, 1f)
                        else -> TransformOrigin(0.5f, 1f)
                    }
                },
                onNearTop = viewModel::loadOlder,
            ) { chatRow ->
                when (chatRow) {
                    is ChatRow.Msg -> {
                        val gapAbove by androidx.compose.animation.core.animateDpAsState(
                            if (chatRow.mergedTop) layout.messageGap.dp else layout.groupGap.dp,
                            ChatMotion.spec(), label = "message group gap",
                        )
                        val highlight by animateColorAsState(
                            if (highlightKey == chatRow.msg.key)
                                MaterialTheme.colorScheme.primary.copy(alpha = 0.22f)
                            else Color.Transparent,
                            label = "highlight",
                        )
                        Box(Modifier.background(highlight)) {
                            SwipeToReply(
                                enabled = !chatRow.msg.deleted,
                                onReply = { viewModel.beginReply(chatRow.msg) },
                                Modifier
                                    .padding(top = gapAbove)
                                    // the context menu re-draws this row lifted; hide the original
                                    .graphicsLayer { alpha = if (menu.anchor?.msg?.key == chatRow.msg.key) 1f - menu.lift else 1f },
                            ) {
                                val actionable = !chatRow.msg.deleted
                                val interaction = appearance.interaction
                                MessageBubble(
                                    msg = chatRow.msg,
                                    mergedTop = chatRow.mergedTop,
                                    mergedBottom = chatRow.mergedBottom,
                                    onLongPress = { bounds ->
                                        menu.open(MenuAnchor(chatRow.msg, bounds, chatRow.mergedTop, chatRow.mergedBottom))
                                    },
                                    menuState = menu,
                                    onReactionTap = { viewModel.toggleReaction(chatRow.msg, it) },
                                    onQuoteClick = ::jumpToQuoted,
                                    onDownload = viewModel::download,
                                    onOpen = { path ->
                                        // Stored files have no extension, so the viewer is chosen by the sent mime.
                                        val mime = messages.asSequence().flatMap { row ->
                                            (row.content as? MessageContent.Album)?.items?.map { it.content } ?: listOf(row.content)
                                        }.firstNotNullOfOrNull { (it as? MessageContent.Attachment)?.takeIf { a -> a.localPath == path }?.mime }
                                        openAttachment(context, path, mime)
                                    },
                                    onMediaTap = { did ->
                                        val (items, index) = chatMediaItems(context, messages, viewModel.conversationHex, name, did) { target, outgoing ->
                                            confirmDelete = PendingDelete(listOf(target), outgoing)
                                        }
                                        MediaViewer.open(items, index)
                                    },
                                    onTap = (chatRow.msg.content as? MessageContent.Sticker)?.let { s ->
                                        { packSheet = s.sticker }
                                    },
                                    peerName = name,
                                    onSenderClick = chatRow.msg.senderHex?.takeIf { isGroup }?.let { peer ->
                                        { appVM.navigator.push(Routes.PersonInfo(peer, chatRow.msg.senderName.orEmpty())) }
                                    },
                                    onDoubleTap = when {
                                        !actionable -> null
                                        interaction.doubleTapAction == DoubleTapAction.React ->
                                            { { viewModel.toggleReaction(chatRow.msg, interaction.doubleTapEmoji) } }
                                        interaction.doubleTapAction == DoubleTapAction.Reply ->
                                            { { viewModel.beginReply(chatRow.msg) } }
                                        interaction.doubleTapAction == DoubleTapAction.Edit && chatRow.msg.outgoing ->
                                            { { viewModel.beginEdit(chatRow.msg) } }
                                        else -> null
                                    },
                                )
                            }
                        }
                    }
                    is ChatRow.System -> when (val content = chatRow.msg.content) {
                        is MessageContent.Call -> CallRow(content, Modifier.padding(top = layout.groupGap.dp))
                        is MessageContent.System -> SystemRow(content, Modifier.padding(top = layout.groupGap.dp))
                        else -> {}
                    }
                    is ChatRow.Date -> ChatDateDivider(chatRow.date, calendar.today) { selectedDate = chatRow.date }
                    ChatRow.HiddenNotice -> HiddenNoticeCard(name, Modifier.padding(top = layout.groupGap.dp))
                    is ChatRow.Typing -> {
                        val gap by androidx.compose.animation.core.animateDpAsState(
                            if (chatRow.mergedTop) layout.messageGap.dp else layout.groupGap.dp,
                            ChatMotion.spec(), label = "typing group gap",
                        )
                        TypingBubble(Modifier.padding(top = gap), mergedTop = chatRow.mergedTop)
                    }
                }
            }

            }
            androidx.compose.animation.AnimatedVisibility(
                visible = isSaved && messageSnapshot != null && messages.isEmpty(),
                modifier = Modifier.align(Alignment.Center),
                enter = androidx.compose.animation.fadeIn(), exit = androidx.compose.animation.fadeOut(),
            ) { SavedEmptyCard() }
            // Drawn after the stage so it fades the messages, not the wallpaper. Sized from
            // the bar's live footprint so it tracks the composer.
            Box(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .height(with(density) { metrics.bottomPx.toDp() })
                    .background(bottomScrim()),
            )
        }
        }
        }

        menu.anchor?.let { anchor ->
            // Follows the pinned row, including viewport clamping as the composer grows.
            MessageContextMenu(
                state = menu,
                quickReactions = QuickReactions,
                haze = menuHaze,
                anchorOffsetY = { stage.pinnedOffsetY },
                actionGroups = menuActionsFor(anchor.msg, viewModel,
                    onDelete = { confirmDelete = it.deleteTargets() }, onInfo = { pendingInfo = it },
                    onForward = { appVM.navigator.push(Routes.Forward(viewModel.conversationHex,
                        it.deleteTargets().ids, forwardSummary(it, routeName))) }) { menu.close() },
            )
        }

        infoMessage?.let { msg ->
            MessageInfoSheet(viewModel.conversationHex, msg, onDismiss = { infoMessage = null })
        }

        packSheet?.let { ref ->
            StickerPackSheet(
                ref = ref,
                viewModel = stickersVM,
                onDismiss = { packSheet = null },
                onAddImages = { pack -> packSheet = null; appVM.navigator.push(Routes.NewStickerPack(pack)) },
            )
        }

        selectedDate?.let { date ->
            ChatDatePicker(
                initialDate = date,
                today = calendar.today,
                onDismiss = { selectedDate = null },
                onJump = { viewModel.jumpToDate(it, calendar.zone) },
            )
        }

        confirmDelete?.let { pending ->
            DeleteConfirmDialog(
                count = pending.ids.size,
                outgoing = pending.outgoing,
                onConfirm = {
                    pending.ids.forEach { viewModel.delete(it, forEveryone = pending.outgoing); MediaViewer.remove(it) }
                    confirmDelete = null
                },
                onDismiss = { confirmDelete = null },
            )
        }
    }
}

/** What a Delete confirms: one message, or every photo of an album. */
private class PendingDelete(val ids: List<String>, val outgoing: Boolean)

private fun UiMessage.deleteTargets() =
    PendingDelete((content as? MessageContent.Album)?.items?.map { it.dispatchIdHex } ?: listOf(dispatchIdHex), outgoing)

/** A file goes on only from this device's copy, and never out of a locked chat. */
private fun UiMessage.forwardable(conversation: String): Boolean {
    val locked = PrivateChatSession.active.value == conversation
    fun ok(c: MessageContent): Boolean = when (c) {
        is MessageContent.Attachment -> !locked && (outgoing || c.localPath != null)
        is MessageContent.Album -> c.items.all { ok(it.content) }
        is MessageContent.System, is MessageContent.Call -> false
        else -> true
    }
    return ok(content)
}

private fun forwardSummary(msg: UiMessage, chatName: String): String {
    val what = when (val c = msg.content) {
        is MessageContent.Album -> "${c.items.size} photos"
        is MessageContent.Image -> "A photo"
        is MessageContent.Attachment -> if (c.mime.startsWith("video/")) "A video" else "A file"
        is MessageContent.Voice -> "A voice message"
        is MessageContent.Sticker -> "A sticker"
        else -> "A message"
    }
    val from = msg.forwardedFrom?.takeIf { it.isNotBlank() } ?: if (msg.outgoing) "you" else msg.senderName ?: chatName
    return "$what from $from"
}

private val QuickReactions = listOf("❤️", "👍", "👎", "😂", "🔥", "😢")

@Composable
private fun menuActionsFor(
    msg: UiMessage,
    viewModel: ChatVM,
    onDelete: (UiMessage) -> Unit,
    onInfo: (UiMessage) -> Unit,
    onForward: (UiMessage) -> Unit,
    close: () -> Unit,
): List<List<MenuAction>> {
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    val main = buildList {
        val actionable = !msg.deleted
        if (actionable) add(MenuAction("Reply", R.drawable.oi_reply) {
            viewModel.beginReply(msg); close()
        })
        if (actionable && msg.outgoing) add(MenuAction("Message info", R.drawable.oi_info) {
            onInfo(msg); close()
        })
        // Copy offers whatever reads as text, a caption included.
        val text = BubbleTextLayouts.contentOf(msg)
        if (!msg.deleted && text.isNotBlank())
            add(MenuAction("Copy", R.drawable.oi_copy) {
                scope.launch {
                    val clip = ClipData.newPlainText("message", text)
                    if (PrivateChatSession.active.value == viewModel.conversationHex) {
                        clip.description.extras = android.os.PersistableBundle().apply {
                            putBoolean("android.content.extra.IS_SENSITIVE", true)
                        }
                    }
                    clipboard.setClipEntry(ClipEntry(clip))
                }
                close()
            })
        if (actionable && msg.forwardable(viewModel.conversationHex))
            add(MenuAction("Forward", R.drawable.oi_forward) { onForward(msg); close() })
        // A voice note or a sticker has no text to edit and nothing to swap in for it.
        if (actionable && msg.outgoing && msg.forwardedFrom == null && msg.content !is MessageContent.Voice && msg.content !is MessageContent.Sticker)
            add(MenuAction("Edit", R.drawable.oi_edit) {
            viewModel.beginEdit(msg); close()
        })
    }
    val destructive = buildList {
        add(MenuAction("Delete", R.drawable.oi_trash, destructive = true) { onDelete(msg); close() })
    }
    return listOf(main, destructive).filter { it.isNotEmpty() }
}

@Composable
private fun DeleteConfirmDialog(count: Int, outgoing: Boolean, onConfirm: () -> Unit, onDismiss: () -> Unit) {
    AppAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (count > 1) "Delete $count photos?" else "Delete message?") },
        text = {
            Text(
                when {
                    outgoing && count > 1 -> "They will be deleted for everyone in this chat."
                    outgoing -> "It will be deleted for everyone in this chat."
                    count > 1 -> "They will be removed from this device."
                    else -> "It will be removed from this device."
                }
            )
        },
        confirmButton = {
            TextButton(onConfirm) { Text("Delete", color = MaterialTheme.colorScheme.error) }
        },
        dismissButton = { TextButton(onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun CallRow(content: MessageContent.Call, modifier: Modifier = Modifier) {
    val marker = LocalChatColors.current.marker
    val label = when {
        content.durationSecs != null ->
            "${if (content.outgoing) "Outgoing" else "Incoming"} call · ${clock(content.durationSecs * 1000L)}"
        content.missed -> "Missed call"
        content.outgoing -> "No answer"
        else -> "Call declined"
    }
    Row(
        modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 3.dp),
        horizontalArrangement = Arrangement.Center,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        DrawableIcon(
            R.drawable.i_phone,
            Modifier.size(18.dp).padding(end = 6.dp),
            tint = marker.copy(alpha = 0.6f),
        )
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            color = marker.copy(alpha = 0.6f),
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun HiddenNoticeCard(name: String, modifier: Modifier = Modifier) {
    Box(modifier.fillMaxWidth().padding(vertical = 6.dp), contentAlignment = Alignment.Center) {
        Column(
            Modifier.widthIn(max = 250.dp).clip(RoundedCornerShape(16.dp))
                .background(Promtuz.colors.card.copy(alpha = 0.92f)).padding(horizontal = 16.dp, vertical = 14.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            DrawableIcon(R.drawable.oi_hidden_chat, size = 24.dp, tint = Promtuz.colors.text)
            Text(
                "You hid this chat. Search your code on the home screen to open it. $name isn't told.",
                style = MaterialTheme.typography.bodyMedium, color = Promtuz.colors.text, textAlign = TextAlign.Center,
            )
        }
    }
}

@Composable
private fun SavedEmptyCard() {
    Column(
        Modifier.widthIn(max = 250.dp).clip(RoundedCornerShape(16.dp))
            .background(Promtuz.colors.card.copy(alpha = 0.92f)).padding(horizontal = 16.dp, vertical = 14.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        DrawableIcon(R.drawable.i_bookmark, size = 28.dp, tint = Promtuz.colors.accent)
        Text(
            "Notes and files you send here show on all your devices.",
            style = MaterialTheme.typography.bodyMedium, color = Promtuz.colors.text, textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun SystemRow(content: MessageContent.System, modifier: Modifier = Modifier) {
    val marker = LocalChatColors.current.marker
    Row(
        modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 3.dp),
        horizontalArrangement = Arrangement.Center,
    ) {
        Text(
            BubbleTextLayouts.systemLine(content),
            style = MaterialTheme.typography.labelMedium,
            color = marker.copy(alpha = 0.6f),
            textAlign = TextAlign.Center,
        )
    }
}

private fun rowKey(row: ChatRow): Any = when (row) {
    is ChatRow.Msg -> row.msg.key
    is ChatRow.System -> row.msg.key
    is ChatRow.Typing -> "typing"
    is ChatRow.Date -> row
    ChatRow.HiddenNotice -> "hidden-notice"
}

/** Resolves the bottom on each call, so the stage reads the composer's footprint during measure. */
private class ComposerPadding(
    private val top: Dp,
    private val metrics: ComposerMetrics,
    private val density: Density,
) : PaddingValues {
    override fun calculateTopPadding(): Dp = top
    override fun calculateBottomPadding(): Dp = with(density) { metrics.bottomPx.toDp() }
    override fun calculateLeftPadding(layoutDirection: LayoutDirection): Dp = 0.dp
    override fun calculateRightPadding(layoutDirection: LayoutDirection): Dp = 0.dp
}
