package com.promtuz.chat.presentation.viewmodel

import com.promtuz.chat.domain.model.MessageLocation
import com.promtuz.chat.security.PrivateChatSession
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import android.app.Application
import android.content.Context
import android.widget.Toast
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.navigation3.runtime.NavBackStack
import androidx.navigation3.runtime.NavKey
import com.promtuz.chat.R
import com.promtuz.chat.domain.model.ChatSummary
import com.promtuz.chat.domain.model.Presence
import com.promtuz.chat.domain.model.systemContent
import com.promtuz.chat.navigation.AppNavigator
import com.promtuz.chat.navigation.Routes
import com.promtuz.chat.presentation.state.InviteSheet
import com.promtuz.chat.security.RecoveryStore
import com.promtuz.chat.ui.components.BubbleTextLayouts
import com.promtuz.chat.utils.extensions.fromHex
import com.promtuz.chat.utils.extensions.reason
import com.promtuz.chat.utils.extensions.toHex
import com.promtuz.core.CoreBridge
import com.promtuz.core.observeQuery
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.retryWhen
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import timber.log.Timber
import uniffi.core.MessageRecord
import com.promtuz.chat.presentation.state.ConnectionState as CS

class AppVM(
    private val application: Application, private val bridge: CoreBridge
) : ViewModel() {
    private val context: Context get() = application.applicationContext

    var backStack = NavBackStack<NavKey>(if (CoreBridge.shouldLaunchApp()) Routes.App else Routes.Welcome)
    val navigator = AppNavigator(backStack)
    private val _messageToShow = MutableStateFlow<MessageLocation?>(null)
    val messageToShow = _messageToShow.asStateFlow()

    fun showMessage(message: MessageLocation) {
        _messageToShow.value = message
        // Reuse the existing chat entry and its scroll/draft state when it is already in the stack.
        val hidden = bridge.privateConversationIds().any { it.contentEquals(message.conversation.fromHex()) }
        val privateGeneration = if (hidden) PrivateChatSession.sessionId else null
        val route = backStack.filterIsInstance<Routes.Chat>().lastOrNull {
            it.conversation == message.conversation && (!hidden || it.sessionId == privateGeneration)
        } ?: Routes.Chat(message.conversation, message.chatName, sessionId = privateGeneration)
        navigator.openExternal(route)
    }

    fun consumeMessage(message: MessageLocation) {
        _messageToShow.compareAndSet(message, null)
    }

    var pendingInvite: ByteArray? = null
    var pendingContactCard: String? = null

    private val _dynamicTitle = MutableStateFlow(context.resources.getString(R.string.app_name))
    val dynamicTitle: StateFlow<String> = _dynamicTitle.asStateFlow()

    /** Requests included. Core orders it, pinned first, so the list keeps no ordering rule of its own. */
    val chats: StateFlow<List<ChatSummary>> =
        observeQuery(setOf("contacts", "messages", "conversations", "conversation_members", "private_sessions")) {
            loadSummaries()
        }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    /** Latest unread arrival not yet exposed in the Home viewport. */
    val unseenOnHome = observeQuery(setOf("messages", "prefs")) {
        bridge.unreadCounts().mapNotNull { unread ->
            val conv = unread.conversationId.toHex()
            val newest = bridge.recentIncoming(unread.conversationId, 1).lastOrNull()?.id
            if (newest != null && bridge.pref("home_seen:$conv") != newest) conv to newest else null
        }.toMap()
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyMap())

    fun sawHomeRows(conversations: Set<String>) {
        val arrivals = unseenOnHome.value.filterKeys { it in conversations }
        if (arrivals.isEmpty()) return
        viewModelScope.launch {
            // Capture the exact IDs shown; an arrival during this write stays unseen.
            arrivals.forEach { (conv, id) -> bridge.setPref("home_seen:$conv", id) }
        }
    }

    val presenceByPeer: StateFlow<Map<String, Presence>> get() = bridge.presenceByPeer

    /** Keyed by conversation, since a contact can type in a group without typing in your DM. */
    internal val conversationActivity = ConversationActivity(viewModelScope, ACTIVITY_TTL_MS)
    val activityByChat: StateFlow<Map<String, Int>> = conversationActivity.byChat

    private val _invite = MutableStateFlow<InviteSheet?>(null)
    val invite: StateFlow<InviteSheet?> = _invite.asStateFlow()

    init {
        if (!CoreBridge.shouldLaunchApp()) viewModelScope.launch {
            if (RecoveryStore.tryAutoRestore(context)) completeOnboarding()
        }

        // Each subscribe replaces the connection's whole set, so this is the only subscriber
        // and it resends every contact on each connect and contact change.
        viewModelScope.launch {
            combine(
                bridge.connection,
                observeQuery(setOf("contacts")) { bridge.contacts().map { it.ipk.toHex() }.sorted() },
            ) { state, ipks -> state to ipks }
                .distinctUntilChanged()
                .collect { (state, ipks) ->
                    if (state == CS.Connected) try {
                        bridge.subscribePresence(ipks.map { it.fromHex() })
                    } catch (_: Exception) {}
                }
        }

        // Each member times out, since an offline peer never sends a stop.
        viewModelScope.launch {
            bridge.activity.collect { sig ->
                conversationActivity.update(sig.conversation.toHex(), sig.peer.toHex(), sig.bits)
            }
        }

        // A lock or removal applied from another device closes the core session first.
        viewModelScope.launch {
            bridge.dbChanged.collect { tables ->
                if ("private_sessions" in tables || "private_conversations" in tables) {
                    PrivateChatSession.syncFromCore()
                    _privateSummary.value = _privateSummary.value
                        ?.takeIf { it.conversationHex == PrivateChatSession.active.value }
                }
            }
        }

        viewModelScope.launch {
            var titleResetJob: Job? = null

            bridge.connection.collect { state ->
                    titleResetJob?.cancel()

                    _dynamicTitle.value = when (state) {
                        CS.Idle -> context.resources.getString(R.string.app_name)
                        // Held until the next state replaces it (Syncing → Connected).
                        CS.Disconnected, CS.Connecting, CS.Failed, CS.Handshaking, CS.Resolving, CS.Syncing, CS.Removed -> context.resources.getString(
                            state.text
                        )

                        CS.Connected -> {
                            context.resources.getString(state.text).also {
                                titleResetJob = launch {
                                    delay(1200)
                                    _dynamicTitle.value =
                                        context.resources.getString(R.string.app_name)
                                }
                            }
                        }
                    }
                }
        }

    }

    companion object {
        private const val TAG = "AppVM"

        private const val ACTIVITY_TTL_MS = 6_000L
    }

    val privateIds = observeQuery(setOf("messages", "conversations", "private_conversations")) {
        bridge.privateConversationIds().map { it.toHex() }.toSet()
    }.retryWhen { _, _ ->
        delay(1000)
        true
    }.stateIn(viewModelScope, SharingStarted.Eagerly, null)

    private val _privateSummary = MutableStateFlow<ChatSummary?>(null)
    val privateSummary = _privateSummary.asStateFlow()

    private val _chatEpochs = MutableStateFlow<Map<String, Long>>(emptyMap())
    val chatEpochs = _chatEpochs.asStateFlow()

    fun invalidateChat(conversationHex: String) {
        _chatEpochs.update { epochs ->
            epochs + (conversationHex to ((epochs[conversationHex] ?: 0L) + 1))
        }
    }

    suspend fun privateSearchResult(id: ByteArray): ChatSummary? {
        val generation = PrivateChatSession.generation
        val hex = id.toHex()
        if (PrivateChatSession.active.value != hex) return null
        val c = bridge.conversation(id) ?: return null
        val contact = c.peer?.let { peer -> bridge.contacts().firstOrNull { it.ipk.contentEquals(peer) } }
        val last = bridge.messages(id, 1).lastOrNull()
        val lastMedia = last?.let { bridge.getMessageMedia(id, it.dispatchId) }
        val unread = bridge.privateConversationUnreadCount(id)
        val summary = ChatSummary(
            conversationHex = id.toHex(), name = contact?.name?.ifBlank { c.displayName } ?: c.displayName,
            kind = c.kind.toInt(), peerHex = c.peer?.toHex(), memberCount = c.members.size,
            lastPreview = last?.let { preview(id, it) }, lastMessageId = last?.id,
            lastDispatchId = last?.dispatchId?.toHex(),
            // get_messages leaves media_kind unset, so a captionless picture would read as empty.
            lastMediaKind = lastMedia?.kind?.toInt() ?: 0,
            lastMediaMime = lastMedia?.mime.orEmpty(),
            timestampMs = (last?.timestamp ?: c.createdAt).toLong() * 1000,
            status = contact?.status?.toInt() ?: 1, rejectReason = contact?.rejectReason?.toInt(),
            lastOutgoing = last?.outgoing == true, lastDeleted = last?.deleted == true,
            lastStatus = last?.status?.toInt() ?: 1,
            unreadCount = unread,
            muted = c.muted, rawTitle = c.title, amMember = c.amMember, canLeave = c.canLeave,
            ownerIsStuck = c.ownerIsStuck, commits = c.commits, request = c.request,
            locked = true, unlocked = true, hidden = c.hidden,
        )
        // A background transition can revoke access while the IO reads are in flight.
        if (PrivateChatSession.generation != generation ||
            PrivateChatSession.active.value != hex ||
            !PrivateChatSession.foreground) return null
        _privateSummary.value = summary
        return summary
    }

    fun clearPrivateSummary() { _privateSummary.value = null }

    fun canOpenChat(conversationHex: String): Boolean {
        val id = conversationHex.fromHex()
        return bridge.privateConversationIds().none { it.contentEquals(id) } ||
            bridge.isPrivateConversationUnlocked(id)
    }

    fun openChat(conversationHex: String, name: String) {
        // A locked chat opens to its code screen.
        if (!canOpenChat(conversationHex)) return navigator.push(Routes.Chat(conversationHex, name))
        val hidden = bridge.privateConversationIds().any { it.contentEquals(conversationHex.fromHex()) }
        if (hidden && !PrivateChatSession.arm(conversationHex)) {
            PrivateChatSession.clear()
            clearPrivateSummary()
            // A search queued for this chat must not fire on some later open.
            pendingChatSearch.compareAndSet(conversationHex, null)
            return
        }
        navigator.push(Routes.Chat(conversationHex, name,
            sessionId = if (hidden) PrivateChatSession.sessionId else null))
    }

    /** Known before its chat record loads, so the header never starts as a contact's. */
    var savedHex: String? = null
        private set

    fun openSavedMessages() = viewModelScope.launch {
        val conv = runCatching { bridge.savedMessagesId() }.getOrNull() ?: return@launch
        savedHex = conv.toHex()
        openChat(conv.toHex(), "Saved Messages")
    }

    fun openChatWith(peerHex: String, name: String) = viewModelScope.launch {
        val conv = runCatching { bridge.conversationWith(peerHex.fromHex()) }.getOrNull() ?: return@launch
        openChat(conv.toHex(), name)
    }

    fun markConversationRead(conversationHex: String) = viewModelScope.launch {
        try { bridge.markConversationRead(conversationHex.fromHex()) } catch (_: Exception) {}
    }

    /** A direct chat forgets the contact too, since half-forgetting one leaves a phantom row.
     *  [onDone] runs only once the chat is really gone. */
    fun deleteChat(summary: ChatSummary, onDone: () -> Unit = {}) = viewModelScope.launch {
        val result = if (summary.isGroup) {
            runCatching { bridge.deleteConversation(summary.conversationHex.fromHex()) }
        } else {
            summary.peerHex?.let { runCatching { bridge.forgetContact(it.fromHex()) } }
                ?: Result.success(Unit)
        }
        result.onSuccess { onDone() }
            .onFailure { complain(it, "Couldn't delete this chat") }
    }

    fun clearHistory(conversationHex: String) = viewModelScope.launch {
        runCatching { bridge.clearConversationHistory(conversationHex.fromHex()) }
            .onFailure { complain(it, "Couldn't clear this chat") }
    }

    /** The home list has no error state, and a tap that silently does nothing reads as a broken app. */
    private fun complain(e: Throwable, fallback: String) {
        val why = e.reason(fallback)
        Timber.tag(TAG).e(e, "$fallback: $why")
        Toast.makeText(context, why, Toast.LENGTH_LONG).show()
    }

    /** Leaving needs the network and can fail; [onDone] runs only when both steps succeed. */
    fun leaveAndDelete(summary: ChatSummary, onDone: () -> Unit = {}) = viewModelScope.launch {
        val conv = summary.conversationHex.fromHex()
        runCatching { bridge.leaveGroup(conv) }
            .onFailure { complain(it, "Couldn't leave this group") }
            .onSuccess {
                runCatching { bridge.deleteConversation(conv) }
                    .onSuccess { onDone() }
                    .onFailure { complain(it, "Left the group, but the chat wouldn't delete") }
            }
    }

    fun showInvite(bytes: ByteArray) {
        _invite.value = InviteSheet.Decoding
        viewModelScope.launch {
            _invite.value = try {
                val p = bridge.previewInvite(bytes)
                InviteSheet.Confirm(bytes, p.ipk, p.name, p.alreadyContact, p.expiryMs.toLong())
            } catch (e: Exception) {
                Timber.tag(TAG).w(e, "previewInvite failed")
                InviteSheet.Invalid()
            }
        }
    }

    /** Core saves the contact only after the welcome publishes, so its arrival is the success
     *  signal; nothing within the window means the peer is unreachable. */
    fun acceptInvite(bytes: ByteArray, ipk: ByteArray, name: String) {
        _invite.value = InviteSheet.Pairing(name)
        viewModelScope.launch {
            try {
                bridge.pairFromQr(bytes)
            } catch (e: Exception) {
                // A synchronous refusal, such as pairing with ourselves.
                Timber.tag(TAG).w(e, "pairFromQr failed")
                _invite.value = InviteSheet.Invalid(e.message ?: "Couldn't start pairing.")
                return@launch
            }
            val appeared = withTimeoutOrNull(12_000) {
                while (bridge.contacts().none { it.ipk.contentEquals(ipk) }) delay(400)
                true
            } ?: false
            _invite.value =
                if (appeared) InviteSheet.Added(ipk, name) else InviteSheet.Unreachable(bytes, name)
        }
    }

    fun dismissInvite() {
        _invite.value = null
    }

    fun completeOnboarding() {
        navigator.reset(Routes.App)
        pendingInvite?.let { showInvite(it); pendingInvite = null }
        pendingContactCard?.let { navigator.openExternal(Routes.ContactCard(encoded = it)); pendingContactCard = null }
    }

    private suspend fun loadSummaries(): List<ChatSummary> = try {
        val contactByIpk = bridge.contacts().associateBy { it.ipk.toList() }
        val lastByConv = bridge.conversations().associateBy { it.conversationId.toList() }
        val unread = bridge.unreadCounts().associate { it.conversationId.toList() to it.count.toInt() }

        bridge.listConversations().mapNotNull { c ->
            val key = c.id.toList()
            // Core lists no message of a locked chat, so an open one is read like the chat screen reads it.
            val unlocked = c.locked && bridge.isPrivateConversationUnlocked(c.id)
            val last = if (unlocked) runCatching { bridge.messages(c.id, 1).lastOrNull() }.getOrNull() else lastByConv[key]
            val contact = c.peer?.let { contactByIpk[it.toList()] }
            val lastMedia = last?.takeIf { unlocked || it.mediaKind.toInt() == 2 }?.let { bridge.getMessageMedia(c.id, it.dispatchId) }
            // Opened to message someone, then left without writing anything.
            if (c.kind.toInt() == 0 && contact == null && !c.request && last == null) return@mapNotNull null
            // Saved Messages joins the list with its first message; the menu opens it before then.
            if (c.kind.toInt() == 2 && last == null) return@mapNotNull null
            ChatSummary(
                conversationHex = c.id.toHex(),
                name = if (c.kind.toInt() != 0 || c.request) c.displayName
                       else contact?.name.orEmpty(),
                kind = c.kind.toInt(),
                peerHex = c.peer?.toHex(),
                memberCount = c.members.size,
                lastPreview = last?.let { preview(c.id, it) },
                lastMessageId = last?.id,
                lastDispatchId = last?.dispatchId?.toHex(),
                lastMediaKind = if (unlocked) lastMedia?.kind?.toInt() ?: 0 else last?.mediaKind?.toInt() ?: 0,
                lastMediaMime = lastMedia?.mime.orEmpty(),
                timestampMs = (last?.timestamp ?: c.createdAt).toLong() * 1000,
                status = contact?.status?.toInt() ?: 1,
                rejectReason = contact?.rejectReason?.toInt(),
                unreadCount = if (unlocked) bridge.privateConversationUnreadCount(c.id) else unread[key] ?: 0,
                // A membership line already names who did it.
                lastOutgoing = last?.outgoing == true && last.system.toInt() !in setOf(1, 2, 3, 4, 6, 7, 8),
                lastDeleted = last?.deleted == true,
                lastStatus = last?.status?.toInt() ?: 1,
                pinned = c.pinned,
                muted = c.muted,
                amMember = c.amMember,
                canLeave = c.canLeave,
                ownerIsStuck = c.ownerIsStuck,
                commits = c.commits,
                rawTitle = c.title,
                request = c.request,
                locked = c.locked,
                unlocked = unlocked,
                hidden = c.hidden,
            )
        }
    } catch (e: Exception) {
        Timber.tag(TAG).e(e, "Failed to load chats")
        emptyList()
    }

    private suspend fun preview(conversation: ByteArray, last: MessageRecord): String =
        when (val code = last.system.toInt()) {
            0 -> last.content
            5 -> "Call"
            else -> {
                val names = bridge.members(conversation).associate { it.ipk.toHex() to if (it.me) "You" else it.name }
                BubbleTextLayouts.systemLine(systemContent(code, last.senderIpk?.toHex(), last.content, names))
            }
        }
}
