package com.promtuz.core

import android.content.Context
import android.net.Uri
import com.promtuz.chat.presentation.state.ConnectionState
import com.promtuz.chat.utils.media.AndroidMediaAdapter
import com.promtuz.chat.utils.extensions.fromHex
import com.promtuz.chat.utils.extensions.toHex
import com.promtuz.core.adapter.CoreEventBus
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.withContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import uniffi.core.BackupMergeReport
import uniffi.core.ContactDiag
import uniffi.core.ContactInfo
import uniffi.core.InvitePreview
import uniffi.core.MediaImport
import uniffi.core.MediaRecord
import uniffi.core.MessageRecord
import uniffi.core.ReactionRecord
import uniffi.core.RelayStat
import uniffi.core.UnreadCount
import uniffi.core.computeQrMask as ffiComputeQrMask
import uniffi.core.connectRelay as ffiConnectRelay
import uniffi.core.enroll as ffiEnroll
import uniffi.core.forgetContact as ffiForgetContact
import uniffi.core.forgetRelay as ffiForgetRelay
import uniffi.core.getContacts as ffiGetContacts
import uniffi.core.getConversations as ffiGetConversations
import uniffi.core.getMessages as ffiGetMessages
import uniffi.core.getRelays as ffiGetRelays
import uniffi.core.listContactsDiag as ffiListContactsDiag
import uniffi.core.makeInviteQr as ffiMakeInviteQr
import uniffi.core.pairFromQr as ffiPairFromQr
import uniffi.core.previewInvite as ffiPreviewInvite
import uniffi.core.resetRelayCircuit as ffiResetRelayCircuit
import uniffi.core.sendMessage as ffiSendMessage
import uniffi.core.shouldLaunchApp as ffiShouldLaunchApp
import uniffi.core.deleteMessage as ffiDeleteMessage
import uniffi.core.editMessage as ffiEditMessage
import uniffi.core.messageReceiptInfo as ffiMessageReceiptInfo
import uniffi.core.markRead as ffiMarkRead
import uniffi.core.markConversationRead as ffiMarkConversationRead
import uniffi.core.unreadCounts as ffiUnreadCounts
import uniffi.core.verifyUpdateManifest as ffiVerifyUpdateManifest
import uniffi.core.reactMessage as ffiReactMessage
import uniffi.core.reactionsFor as ffiReactionsFor
import uniffi.core.setActivity as ffiSetActivity
import uniffi.core.subscribePresence as ffiSubscribePresence
import uniffi.core.onForeground as ffiOnForeground
import uniffi.core.onNetworkChanged as ffiOnNetworkChanged
import uniffi.core.setAttachmentSharingNetwork as ffiSetAttachmentSharingNetwork
import uniffi.core.onTaskRemoved as ffiOnTaskRemoved
import uniffi.core.syncMessages as ffiSyncMessages
import uniffi.core.registerPushToken as ffiRegisterPushToken
import uniffi.core.kpPublishReady as ffiKpPublishReady
import uniffi.core.setPresence as ffiSetPresence
import uniffi.core.adoptEscrowedSecret as ffiAdoptEscrowedSecret
import uniffi.core.backupExport as ffiBackupExport
import uniffi.core.backupImport as ffiBackupImport
import uniffi.core.backupImportMerge as ffiBackupImportMerge
import uniffi.core.escrowSecret as ffiEscrowSecret
import uniffi.core.exportRecoveryPhrase as ffiExportRecoveryPhrase
import uniffi.core.restoreFromPhrase as ffiRestoreFromPhrase
import uniffi.core.StagedRecord
import uniffi.core.stageRawAttachment as ffiStageRawAttachment
import uniffi.core.discardStaged as ffiDiscardStaged
import uniffi.core.stagedItems as ffiStagedItems
import uniffi.core.reviseWithStaged as ffiReviseWithStaged
import uniffi.core.downloadAttachment as ffiDownloadAttachment
import uniffi.core.getMedia as ffiGetMedia
import uniffi.core.sendVoice as ffiSendVoice
import uniffi.core.StickerPackPreview
import uniffi.core.StickerPackRecord
import uniffi.core.StickerRecord
import uniffi.core.StickerArtifact
import uniffi.core.stickerPacks as ffiStickerPacks
import uniffi.core.recentStickers as ffiRecentStickers
import uniffi.core.stickerImage as ffiStickerImage
import uniffi.core.stickerPackPreview as ffiStickerPackPreview
import uniffi.core.installStickerPack as ffiInstallStickerPack
import uniffi.core.removeStickerPack as ffiRemoveStickerPack
import uniffi.core.createStickerPack as ffiCreateStickerPack
import uniffi.core.addToStickerPack as ffiAddToStickerPack
import uniffi.core.sendSticker as ffiSendSticker
import uniffi.core.refreshStickerPacks as ffiRefreshStickerPacks
import uniffi.core.searchMessages as ffiSearchMessages
import uniffi.core.SearchHit
import uniffi.core.ConversationRecord
import uniffi.core.MemberRecord
import uniffi.core.listConversations as ffiListConversations
import uniffi.core.getConversation as ffiGetConversation
import uniffi.core.conversationWith as ffiConversationWith
import uniffi.core.conversationMembers as ffiConversationMembers
import uniffi.core.setConversationTitle as ffiSetConversationTitle
import uniffi.core.createGroup as ffiCreateGroup
import uniffi.core.addGroupMembers as ffiAddGroupMembers
import uniffi.core.removeGroupMember as ffiRemoveGroupMember
import uniffi.core.leaveGroup as ffiLeaveGroup
import uniffi.core.deleteConversation as ffiDeleteConversation
import uniffi.core.clearConversationHistory as ffiClearConversationHistory
import uniffi.core.setConversationPinned as ffiSetConversationPinned
import uniffi.core.setConversationMuted as ffiSetConversationMuted
import uniffi.core.pendingNotificationIds as ffiPendingNotificationIds
import uniffi.core.markNotified as ffiMarkNotified
import uniffi.core.getPref as ffiGetPref
import uniffi.core.setPref as ffiSetPref
import uniffi.core.recentIncoming as ffiRecentIncoming
import uniffi.core.inviteLink as ffiInviteLink
import uniffi.core.inviteFromLink as ffiInviteFromLink
import uniffi.core.timeBucket as ffiTimeBucket
import uniffi.core.validateUpdateManifest as ffiValidateUpdateManifest
import uniffi.core.updateIsInstallable as ffiUpdateIsInstallable
import uniffi.core.updateIsRequired as ffiUpdateIsRequired
import uniffi.core.profileName as ffiProfileName
import uniffi.core.profilePicture as ffiProfilePicture
import uniffi.core.clearProfilePicture as ffiClearProfilePicture
import uniffi.core.avatarOf as ffiAvatarOf
import uniffi.core.avatarGeneration as ffiAvatarGeneration
import uniffi.core.TimeBucket
import uniffi.core.UpdateManifest
import com.promtuz.core.adapter.ActivitySignal
import com.promtuz.core.adapter.PresenceSignal

/** Sends and pairing return once queued; their outcome arrives through [dbChanged]. */
object CoreBridge {
    private val transferReader = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    /** Told when a transfer is seen running, so something can keep the process alive for it. */
    @Volatile var onTransferActive: () -> Unit = {}

    val attachmentTransfers = flow {
        while (true) {
            val rows = uniffi.core.attachmentTransfers()
            if (rows.any { it.active }) onTransferActive()
            emit(rows)
            delay(500)
        }
    }.distinctUntilChanged { a, b -> a.size == b.size && a.zip(b).all { (x, y) -> x.fileId.contentEquals(y.fileId) && x.peer.contentEquals(y.peer) && x.copy(fileId = y.fileId, peer = y.peer) == y } }
        .stateIn(transferReader, SharingStarted.WhileSubscribed(0, 0), emptyList())

    /** Videos downloading while their sender still prepares them. */
    val following = flow {
        while (true) {
            val rows = uniffi.core.followingPreparing()
            if (rows.any { it.active }) onTransferActive()
            emit(rows)
            delay(500)
        }
    }.distinctUntilChanged { a, b -> a.size == b.size && a.zip(b).all { (x, y) -> x.dispatchId.contentEquals(y.dispatchId) && x.conversationId.contentEquals(y.conversationId) && x.copy(dispatchId = y.dispatchId, conversationId = y.conversationId) == y } }
        .stateIn(transferReader, SharingStarted.WhileSubscribed(0, 0), emptyList())

    fun setFollowing(dispatchId: ByteArray, follow: Boolean) {
        transferReader.launch {
            try { if (follow) uniffi.core.followPreparing(dispatchId) else uniffi.core.unfollowPreparing(dispatchId) } catch (_: Exception) {}
        }
    }

    suspend fun attachmentTransferDetails(fileId: ByteArray, outgoing: Boolean) =
        withContext(Dispatchers.IO) { uniffi.core.attachmentTransferDetails(fileId, outgoing) }

    data class StagedImportedMedia(val id: ULong, val preview: ByteArray, val image: Boolean)

    fun onForeground() = ffiOnForeground()

    fun onNetworkChanged() = ffiOnNetworkChanged()

    internal fun setAttachmentSharingNetwork(unmeteredWifi: Boolean) =
        ffiSetAttachmentSharingNetwork(unmeteredWifi)

    fun onTaskRemoved() = ffiOnTaskRemoved()

    /** Returns after a gateway has persisted the FCM registration. */
    suspend fun registerPushToken(token: ByteArray) = ffiRegisterPushToken(token)

    suspend fun syncMessages() = ffiSyncMessages()

    fun setPresence(idle: Boolean) = ffiSetPresence(idle)

    /** Safe to call before [CoreInitializer.start]. */
    fun shouldLaunchApp(): Boolean = ffiShouldLaunchApp()

    fun verifyUpdateManifest(manifest: ByteArray, signature: ByteArray): Boolean =
        ffiVerifyUpdateManifest(manifest, signature)

    fun kpPublishReady(): Boolean = ffiKpPublishReady()

    suspend fun enroll(name: String) = withContext(Dispatchers.IO) { ffiEnroll(name) }

    /** The identity as a 24-word phrase. AUTH-GATE MANDATORY: every caller sits behind device auth. */
    suspend fun exportRecoveryPhrase(): List<String> =
        withContext(Dispatchers.IO) { ffiExportRecoveryPhrase() }

    /** Raw isk for Block Store escrow. AUTH-GATE MANDATORY. */
    suspend fun escrowSecret(): ByteArray = withContext(Dispatchers.IO) { ffiEscrowSecret() }

    suspend fun restoreFromPhrase(words: List<String>, name: String) =
        withContext(Dispatchers.IO) { ffiRestoreFromPhrase(words, name) }

    suspend fun adoptEscrowedSecret(isk: ByteArray, name: String) =
        withContext(Dispatchers.IO) { ffiAdoptEscrowedSecret(isk, name) }

    suspend fun backupExport(): ByteArray = withContext(Dispatchers.IO) { ffiBackupExport() }

    /** Upserts over local rows, so it is only for the fresh install after an identity restore. */
    suspend fun backupImport(blob: ByteArray) = withContext(Dispatchers.IO) { ffiBackupImport(blob) }

    /** Inserts only missing rows and never replaces or renames, so it is safe on a live DB. */
    suspend fun backupImportMerge(blob: ByteArray): BackupMergeReport =
        withContext(Dispatchers.IO) { ffiBackupImportMerge(blob) }

    suspend fun makeInviteQr(): ByteArray = withContext(Dispatchers.IO) { ffiMakeInviteQr() }

    suspend fun pairFromQr(qrBytes: ByteArray) = withContext(Dispatchers.IO) { ffiPairFromQr(qrBytes) }

    suspend fun previewInvite(bytes: ByteArray): InvitePreview =
        withContext(Dispatchers.IO) { ffiPreviewInvite(bytes) }

    suspend fun lockConversation(id: ByteArray, code: String) = withContext(Dispatchers.IO) {
        check(com.promtuz.core.call.CallController.state.value?.conversation?.contentEquals(id) != true) {
            "End the call before locking this chat."
        }
        uniffi.core.lockConversation(id, code)
    }
    suspend fun unlockPrivateConversation(code: String, generation: Long): ByteArray? = withContext(Dispatchers.IO) {
        uniffi.core.unlockPrivateConversation(code, generation.toULong())
    }
    suspend fun unlockPrivateConversationFor(conversation: ByteArray, code: String, generation: Long): ByteArray? = withContext(Dispatchers.IO) {
        uniffi.core.unlockPrivateConversationFor(conversation, code, generation.toULong())
    }
    /** Locks with [code] first when it's given; otherwise the chat must be open. */
    suspend fun hideConversation(id: ByteArray, code: String?): uniffi.core.HiddenTag = withContext(Dispatchers.IO) {
        check(com.promtuz.core.call.CallController.state.value?.conversation?.contentEquals(id) != true) {
            "End the call before hiding this chat."
        }
        uniffi.core.hideConversation(id, code)
    }
    suspend fun unhideConversation(id: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.unhideConversation(id) }
    suspend fun hiddenTag(id: ByteArray): uniffi.core.HiddenTag? = withContext(Dispatchers.IO) { uniffi.core.hiddenTag(id) }
    fun privateConversationIds(): List<ByteArray> = uniffi.core.privateConversationIds()
    fun isPrivateConversationUnlocked(id: ByteArray): Boolean = uniffi.core.isPrivateConversationUnlocked(id)
    fun privateCodeIsPin(id: ByteArray): Boolean = uniffi.core.privateCodeIsPin(id)
    suspend fun privateConversationUnreadCount(id: ByteArray): Int = withContext(Dispatchers.IO) {
        uniffi.core.privateConversationUnreadCount(id).toInt()
    }
    suspend fun removeConversationLock(id: ByteArray) = withContext(Dispatchers.IO) {
        uniffi.core.removeConversationLock(id)
    }
    suspend fun resetPrivateConversation(id: ByteArray) = withContext(Dispatchers.IO) {
        uniffi.core.resetPrivateConversation(id)
    }

    suspend fun contacts(): List<ContactInfo> = withContext(Dispatchers.IO) { ffiGetContacts() }

    suspend fun profileName(): String = withContext(Dispatchers.IO) { ffiProfileName() }

    suspend fun contactCard(ipk: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.contactCard(ipk) }
    suspend fun previewContactCard(bytes: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.previewContactCard(bytes) }
    suspend fun chatFromCard(bytes: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.chatFromCard(bytes) }
    suspend fun acceptMessageRequest(ipk: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.acceptMessageRequest(ipk) }
    suspend fun deleteMessageRequest(ipk: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.deleteMessageRequest(ipk) }
    suspend fun blockMessageRequest(ipk: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.blockMessageRequest(ipk) }
    suspend fun unblock(ipk: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.unblock(ipk) }
    suspend fun blockedPeople() = withContext(Dispatchers.IO) { uniffi.core.blockedPeople() }
    suspend fun messageRequestsEnabled() = withContext(Dispatchers.IO) { uniffi.core.messageRequestsEnabled() }
    suspend fun setMessageRequestsEnabled(enabled: Boolean) = withContext(Dispatchers.IO) { uniffi.core.setMessageRequestsEnabled(enabled) }

    suspend fun profileBio(): String = withContext(Dispatchers.IO) { uniffi.core.profileBio() }
    suspend fun setProfileDetails(name: String, bio: String) = withContext(Dispatchers.IO) { uniffi.core.setProfileDetails(name, bio) }
    suspend fun personProfile(ipk: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.personProfile(ipk) }
    suspend fun setContactNickname(ipk: ByteArray, name: String) = withContext(Dispatchers.IO) { uniffi.core.setContactNickname(ipk, name) }
    suspend fun groupPicture(conv: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.groupPicture(conv) }
    suspend fun clearGroupPicture(conv: ByteArray) = uniffi.core.clearGroupPicture(conv)

    suspend fun setGroupPictureEncoded(conv: ByteArray, avif: ByteArray) =
        uniffi.core.setGroupPictureEncoded(conv, avif)

    suspend fun profilePicture(): ByteArray? = withContext(Dispatchers.IO) { ffiProfilePicture() }

    suspend fun setProfilePictureEncoded(avif: ByteArray) =
        withContext(Dispatchers.IO) { uniffi.core.setProfilePictureEncoded(avif) }

    suspend fun clearProfilePicture() = withContext(Dispatchers.IO) { ffiClearProfilePicture() }

    suspend fun avatarOf(ipk: ByteArray): ByteArray? = withContext(Dispatchers.IO) { ffiAvatarOf(ipk) }

    suspend fun avatarGeneration(): ULong = withContext(Dispatchers.IO) { ffiAvatarGeneration() }

    suspend fun contactsDiag(): List<ContactDiag> = withContext(Dispatchers.IO) { ffiListContactsDiag() }

    /** Deletes the contact and all its local state, irreversibly. The peer is not told. */
    suspend fun forgetContact(ipk: ByteArray) = withContext(Dispatchers.IO) { ffiForgetContact(ipk) }

    suspend fun storagePreview(conversation: ByteArray, dispatch: ByteArray) =
        withContext(Dispatchers.IO) { uniffi.core.storagePreview(conversation, dispatch) }
    suspend fun storageMedia() = withContext(Dispatchers.IO) { uniffi.core.storageMedia() }
    suspend fun removeStoredMedia(targets: List<uniffi.core.StorageTarget>) =
        withContext(Dispatchers.IO) { uniffi.core.removeStoredMedia(targets) }

    /** The latest message of each conversation. */
    suspend fun conversations(): List<MessageRecord> = withContext(Dispatchers.IO) { ffiGetConversations() }

    suspend fun listConversations(): List<ConversationRecord> =
        withContext(Dispatchers.IO) { ffiListConversations() }

    suspend fun savedMessagesId(): ByteArray? = withContext(Dispatchers.IO) { uniffi.core.savedMessagesId() }
    fun clockOffsetSecs(): Long = uniffi.core.clockOffsetSecs()

    fun ownDevices(): List<uniffi.core.OwnDevice> = uniffi.core.ownDevices()
    fun isMainDevice(): Boolean = uniffi.core.isMainDevice()
    fun deviceRemoval(): uniffi.core.Removal? = uniffi.core.deviceRemoval()
    suspend fun removeDevice(id: UInt) = uniffi.core.removeDevice(id)
    suspend fun removeOtherDevices() = uniffi.core.removeOtherDevices()
    suspend fun leaveAccount() = uniffi.core.leaveAccount()
    suspend fun renameDevice(id: UInt, name: String) = uniffi.core.renameDevice(id, name)
    suspend fun linkScan(code: String): uniffi.core.LinkCandidate = uniffi.core.linkScan(code)
    suspend fun linkDecide(approve: Boolean) = uniffi.core.linkDecide(approve)
    suspend fun linkOffer(name: String, kind: UByte): String = uniffi.core.linkOffer(name, kind)
    suspend fun linkAwaitMain(): uniffi.core.LinkIntro = uniffi.core.linkAwaitMain()
    suspend fun linkAwaitGrant() = uniffi.core.linkAwaitGrant()
    fun linkCancel() = uniffi.core.linkCancel()

    suspend fun conversation(id: ByteArray): ConversationRecord? =
        withContext(Dispatchers.IO) { ffiGetConversation(id) }

    suspend fun conversationWith(peerIpk: ByteArray): ByteArray =
        withContext(Dispatchers.IO) { ffiConversationWith(peerIpk) }

    /** Local only: nobody is told. Refused while we manage a group others are still in, unless
     *  [force], the escape hatch for a group whose own state is what broke. */
    suspend fun deleteConversation(conversationId: ByteArray, force: Boolean = false) =
        withContext(Dispatchers.IO) { ffiDeleteConversation(conversationId, force) }

    suspend fun clearConversationHistory(conversationId: ByteArray) =
        withContext(Dispatchers.IO) { ffiClearConversationHistory(conversationId) }

    suspend fun setConversationPinned(id: ByteArray, pinned: Boolean) =
        withContext(Dispatchers.IO) { ffiSetConversationPinned(id, pinned) }

    suspend fun setConversationMuted(id: ByteArray, muted: Boolean) =
        withContext(Dispatchers.IO) { ffiSetConversationMuted(id, muted) }

    suspend fun pref(key: String): String? = withContext(Dispatchers.IO) { ffiGetPref(key) }

    suspend fun setPref(key: String, value: String) =
        withContext(Dispatchers.IO) { ffiSetPref(key, value) }

    /** The newest undeleted incoming messages, oldest first. */
    suspend fun recentIncoming(id: ByteArray, limit: Int): List<MessageRecord> =
        withContext(Dispatchers.IO) { ffiRecentIncoming(id, limit.toUInt()) }

    fun inviteLink(invite: ByteArray): String = ffiInviteLink(invite)
    fun inviteFromLink(url: String): ByteArray? = ffiInviteFromLink(url)

    fun timeBucket(tsMs: Long, nowMs: Long, utcOffsetSecs: Int): TimeBucket =
        ffiTimeBucket(tsMs.toULong(), nowMs.toULong(), utcOffsetSecs)

    fun validateUpdateManifest(m: UpdateManifest) = ffiValidateUpdateManifest(m)
    fun updateIsInstallable(offered: Int, installed: Long, switchingChannel: Boolean) =
        ffiUpdateIsInstallable(offered.toUInt(), installed.toULong(), switchingChannel)
    fun updateIsRequired(installed: String, offered: String) = ffiUpdateIsRequired(installed, offered)

    /** Includes departed members, so old messages still name someone. */
    suspend fun members(conversationId: ByteArray): List<MemberRecord> =
        withContext(Dispatchers.IO) { ffiConversationMembers(conversationId) }

    suspend fun setConversationTitle(conversationId: ByteArray, title: String) =
        withContext(Dispatchers.IO) { ffiSetConversationTitle(conversationId, title) }

    suspend fun createGroup(title: String, members: List<ByteArray>): ByteArray =
        withContext(Dispatchers.IO) { ffiCreateGroup(title, members) }

    // Only the committer's phone changes a group. Each call below returns false
    // when it asked the committer to, and the change lands once it has.

    suspend fun addGroupMembers(conversationId: ByteArray, members: List<ByteArray>): Boolean =
        withContext(Dispatchers.IO) { ffiAddGroupMembers(conversationId, members) }

    suspend fun removeGroupMember(conversationId: ByteArray, memberIpk: ByteArray): Boolean =
        withContext(Dispatchers.IO) { ffiRemoveGroupMember(conversationId, memberIpk) }

    /** Make a member a member (0), an admin (1) or an owner (2). */
    suspend fun setGroupRole(conversationId: ByteArray, memberIpk: ByteArray, role: Int): Boolean =
        withContext(Dispatchers.IO) { uniffi.core.setGroupRole(conversationId, memberIpk, role.toUByte()) }

    suspend fun setGroupRules(conversationId: ByteArray, rules: uniffi.core.GroupRulesRecord): Boolean =
        withContext(Dispatchers.IO) { uniffi.core.setGroupRules(conversationId, rules) }

    suspend fun leaveGroup(conversationId: ByteArray) =
        withContext(Dispatchers.IO) { ffiLeaveGroup(conversationId) }

    suspend fun messages(conversationId: ByteArray, limit: Int, beforeId: String = ""): List<MessageRecord> =
        withContext(Dispatchers.IO) { ffiGetMessages(conversationId, limit.toUInt(), beforeId) }

    suspend fun sendMessage(conversationId: ByteArray, content: String, replyTo: ByteArray? = null) =
        withContext(Dispatchers.IO) { ffiSendMessage(conversationId, content, replyTo) }

    /** The conversation is captured before dispatch; lock races cannot turn a private import into a public one. */
    suspend fun importMedia(
        context: Context, uri: Uri, conversationId: ByteArray? = null, forChat: Boolean = true,
        onProgress: (Float) -> Unit = {},
    ): MediaImport {
        // An explicit ordinary chat never borrows the open private chat's protection.
        val privateId = when {
            conversationId != null -> conversationId.takeIf { id -> privateConversationIds().any { it.contentEquals(id) } }
            forChat -> com.promtuz.chat.security.PrivateChatSession.active.value?.fromHex()
            else -> null
        }
        return withContext(Dispatchers.IO) {
            val source = AndroidMediaAdapter.open(context, uri).also { it.onProgress = onProgress }
            if (privateId != null) MediaImport.fromPrivateSource(source, privateId) else MediaImport.fromSource(source)
        }
    }

    suspend fun importMedia(context: Context, bytes: ByteArray): MediaImport {
        return withContext(Dispatchers.IO) {
            val source = AndroidMediaAdapter.openBytes(context, bytes, null)
            MediaImport.fromSource(source)
        }
    }

    suspend fun stageImportedChatMedia(context: Context, uri: Uri, conversationId: ByteArray? = null, hd: Boolean = false): StagedImportedMedia? {
        val caller = kotlinx.coroutines.currentCoroutineContext()
        var accepted: StagedImportedMedia? = null
        try {
            val result = withContext(kotlinx.coroutines.NonCancellable + Dispatchers.IO) {
                val media = importMedia(context, uri, conversationId)
                when (media.mediaKind().toInt()) {
                    1 -> media.beginChatImage(hd).stage().let { StagedImportedMedia(it.id, it.avif, true) }
                    2 -> media.beginChatVideo(null, hd).stage().let { StagedImportedMedia(it.id, it.poster, false) }
                    3 -> {
                        media.discard()
                        throw uniffi.core.CoreException.Refused("This media format is not supported on this device.")
                    }
                    else -> { media.discard(); null }
                }.also { accepted = it }
            }
            caller.ensureActive()
            return result
        } finally {
            if (!caller.isActive) accepted?.let { withContext(kotlinx.coroutines.NonCancellable) { discardStaged(it.id) } }
        }
    }

    suspend fun prepareImportedAvatar(
        context: Context, uri: Uri, crop: uniffi.media.ImageCropRecord,
    ): uniffi.core.PreparedImageRecord = withContext(Dispatchers.IO) {
        importMedia(context, uri, forChat = false).beginAvatar(crop).prepare()
    }

    suspend fun prepareImportedSticker(context: Context, uri: Uri): uniffi.core.PreparedStickerRecord =
        withContext(Dispatchers.IO) { importMedia(context, uri, forChat = false).beginSticker(null).prepare() }

    fun inspectAvif(bytes: ByteArray): uniffi.media.AvifInfoRecord? = uniffi.core.inspectAvif(bytes)

    fun decodeAvifSdr(bytes: ByteArray, maxEdge: UInt): uniffi.media.DecodedImageFrameRecord =
        uniffi.core.decodeAvifSdr(bytes, maxEdge)

    suspend fun stageRawAttachment(sourcePath: String, name: String, mime: String): ULong =
        withContext(Dispatchers.IO) {
            ffiStageRawAttachment(sourcePath, name, mime)
        }

    /** Safe mid-encode: the running pass discards its result. */
    suspend fun discardStaged(id: ULong) = withContext(Dispatchers.IO) { ffiDiscardStaged(id) }

    suspend fun commitShared(conversationIds: List<ByteArray>, ids: List<ULong>, caption: String) =
        uniffi.core.commitShared(conversationIds, ids, caption)

    suspend fun stagedItems(): List<StagedRecord> = withContext(Dispatchers.IO) { ffiStagedItems() }

    /** Returns after durable local acceptance. Caption rides the first item, [replyTo] rides all. */
    suspend fun sendStaged(
        conversationId: ByteArray, ids: List<ULong>, caption: String, replyTo: ByteArray? = null,
    ) = uniffi.core.commitStaged(conversationId, ids, caption, replyTo)

    suspend fun reviseWithStaged(
        conversationId: ByteArray, dispatchId: ByteArray, stagedId: ULong, caption: String,
    ) = withContext(Dispatchers.IO) {
        ffiReviseWithStaged(conversationId, dispatchId, stagedId, caption)
    }

    suspend fun downloadAttachment(fileId: ByteArray) =
        withContext(Dispatchers.IO) { ffiDownloadAttachment(fileId) }

    suspend fun searchMessages(conversationId: ByteArray, query: String, limit: Int = 200): List<SearchHit> =
        withContext(Dispatchers.IO) { ffiSearchMessages(conversationId, query, limit.toUInt()) }

    suspend fun searchAllMessages(query: String, limit: Int = 60): List<MessageRecord> =
        withContext(Dispatchers.IO) { uniffi.core.searchAllMessages(query, limit.toUInt()) }

    suspend fun sendVoice(
        conversationId: ByteArray, data: ByteArray, mime: String, durationMs: Int, waveform: ByteArray,
        replyTo: ByteArray? = null,
    ) = withContext(Dispatchers.IO) {
        ffiSendVoice(conversationId, data, mime, durationMs.toUInt(), waveform, replyTo)
    }

    suspend fun sharedMedia(conversationId: ByteArray) = withContext(Dispatchers.IO) { uniffi.core.sharedMedia(conversationId) }

    suspend fun getMedia(conversationId: ByteArray, limit: Int): List<MediaRecord> =
        withContext(Dispatchers.IO) { ffiGetMedia(conversationId, limit.toUInt()) }

    suspend fun getMessageMedia(conversationId: ByteArray, dispatchId: ByteArray): MediaRecord? =
        withContext(Dispatchers.IO) { uniffi.core.getMessageMedia(conversationId, dispatchId) }

    suspend fun messageAtTime(conversationId: ByteArray, timestamp: Long): uniffi.core.MessagePosition? =
        withContext(Dispatchers.IO) { uniffi.core.messageAtTime(conversationId, timestamp.coerceAtLeast(0).toULong()) }

    suspend fun stickerCacheBytes(): Long = withContext(Dispatchers.IO) { uniffi.core.stickerCacheBytes().toLong() }

    suspend fun clearStickerCache() = uniffi.core.clearStickerCache()

    suspend fun stickerPacks(): List<StickerPackRecord> = withContext(Dispatchers.IO) { ffiStickerPacks() }

    suspend fun recentStickers(limit: Int): List<StickerRecord> =
        withContext(Dispatchers.IO) { ffiRecentStickers(limit.toUInt()) }

    suspend fun stickerImage(sticker: StickerRecord): ByteArray = ffiStickerImage(sticker)

    suspend fun stickerPackPreview(sticker: StickerRecord): StickerPackPreview = ffiStickerPackPreview(sticker)

    suspend fun installStickerPack(sticker: StickerRecord) = ffiInstallStickerPack(sticker)

    suspend fun removeStickerPack(pack: ByteArray) = withContext(Dispatchers.IO) { ffiRemoveStickerPack(pack) }

    /** Returns the pack id once the store holds every object. */
    suspend fun createStickerPack(name: String, images: List<StickerArtifact>): ByteArray =
        ffiCreateStickerPack(name, images)

    suspend fun addToStickerPack(pack: ByteArray, images: List<StickerArtifact>) = ffiAddToStickerPack(pack, images)

    suspend fun sendSticker(conversationId: ByteArray, sticker: StickerRecord, replyTo: ByteArray? = null) =
        withContext(Dispatchers.IO) { ffiSendSticker(conversationId, sticker, replyTo) }

    /** Cheap to call often; core rate-limits per pack. */
    fun refreshStickerPacks() = ffiRefreshStickerPacks()

    suspend fun editMessage(conversationId: ByteArray, dispatchId: ByteArray, content: String) =
        withContext(Dispatchers.IO) { ffiEditMessage(conversationId, dispatchId, content) }

    suspend fun deleteMessage(conversationId: ByteArray, dispatchId: ByteArray, forEveryone: Boolean) =
        withContext(Dispatchers.IO) { ffiDeleteMessage(conversationId, dispatchId, forEveryone) }

    suspend fun react(conversationId: ByteArray, dispatchId: ByteArray, emoji: String, add: Boolean) =
        withContext(Dispatchers.IO) { ffiReactMessage(conversationId, dispatchId, emoji, add) }

    suspend fun reactions(conversationId: ByteArray): List<ReactionRecord> =
        withContext(Dispatchers.IO) { ffiReactionsFor(conversationId) }

    suspend fun forwardOrigins(conversationId: ByteArray) =
        withContext(Dispatchers.IO) { uniffi.core.forwardOrigins(conversationId) }

    suspend fun forwardMessages(source: ByteArray, dispatchIds: List<ByteArray>, targets: List<ByteArray>, comment: String) =
        withContext(Dispatchers.IO) { uniffi.core.forwardMessages(source, dispatchIds, targets, comment) }

    suspend fun messageReceiptInfo(conversationId: ByteArray, dispatchIds: List<ByteArray>) =
        withContext(Dispatchers.IO) { ffiMessageReceiptInfo(conversationId, dispatchIds) }

    suspend fun markRead(conversationId: ByteArray, uptoDispatchId: ByteArray) =
        withContext(Dispatchers.IO) { ffiMarkRead(conversationId, uptoDispatchId) }

    suspend fun markConversationRead(conversationId: ByteArray) =
        withContext(Dispatchers.IO) { ffiMarkConversationRead(conversationId) }

    suspend fun unreadCounts(): List<UnreadCount> =
        withContext(Dispatchers.IO) { ffiUnreadCounts() }

    suspend fun pendingNotificationIds(conversationId: ByteArray): List<String> =
        withContext(Dispatchers.IO) { ffiPendingNotificationIds(conversationId) }

    suspend fun markNotified(ids: List<String>) =
        withContext(Dispatchers.IO) { ffiMarkNotified(ids) }

    /** [activityBits] is an OR of Activity bits; 0 is idle. */
    suspend fun setActivity(conversationId: ByteArray, activityBits: Int) =
        withContext(Dispatchers.IO) { ffiSetActivity(conversationId, activityBits.toUShort()) }

    suspend fun subscribePresence(contacts: List<ByteArray>) =
        withContext(Dispatchers.IO) { ffiSubscribePresence(contacts) }

    fun computeQrMask(grid: ByteArray, size: Int): ByteArray = ffiComputeQrMask(grid, size.toUInt())

    suspend fun relays(): List<RelayStat> = withContext(Dispatchers.IO) { ffiGetRelays() }

    suspend fun resetRelayCircuit(id: String) = withContext(Dispatchers.IO) { ffiResetRelayCircuit(id) }

    /** Local only; the resolver re-adds it on the next fetch. */
    suspend fun forgetRelay(id: String) = withContext(Dispatchers.IO) { ffiForgetRelay(id) }

    suspend fun connectRelay(id: String) = withContext(Dispatchers.IO) { ffiConnectRelay(id) }

    // Call control returns once queued, and progress arrives on CoreEvents.onCall. The audio and
    // video functions stay synchronous because they run on their own real-time threads.
    fun callStart(peer: ByteArray, video: Boolean = false): ByteArray {
        check(com.promtuz.core.call.CallController.AVAILABLE) { "Calls are temporarily unavailable" }
        return uniffi.core.callStart(peer, video)
    }

    fun callSetCamera(on: Boolean) = uniffi.core.callSetCamera(on)

    /** One encoded H.264 access unit (Annex-B) from the video encoder. */
    fun callPushVideo(frame: ByteArray, keyframe: Boolean) = uniffi.core.callPushVideo(frame, keyframe)

    fun callAccept(call: ByteArray) = uniffi.core.callAccept(call)

    fun callReject(call: ByteArray) = uniffi.core.callReject(call)

    fun callHangup(call: ByteArray) = uniffi.core.callHangup(call)

    fun callSetMuted(muted: Boolean) = uniffi.core.callSetMuted(muted)

    fun callNetworkChanged() = uniffi.core.callNetworkChanged()

    /** One captured 20 ms frame of 48 kHz mono PCM (1920 LE bytes). */
    fun callPushAudio(pcm: ByteArray) = uniffi.core.callPushAudio(pcm)

    /** The next [frames] of playback as LE PCM; silence outside a call. */
    fun callPullAudio(frames: Int): ByteArray = uniffi.core.callPullAudio(frames.toUInt())

    fun callCurrent() = uniffi.core.callCurrent()

    fun contactName(peer: ByteArray): String = uniffi.core.contactName(peer)

    val connection: StateFlow<ConnectionState> get() = CoreEventBus.connection

    val call: StateFlow<com.promtuz.core.call.CallController.Ui?>
        get() = com.promtuz.core.call.CallController.state

    /** Names of the tables that changed; drives [observeQuery]. */
    val dbChanged: SharedFlow<Set<String>> get() = CoreEventBus.dbChanged

    /** Not stored; the UI times them out. */
    val activity: SharedFlow<ActivitySignal> get() = CoreEventBus.activity

    val presence: SharedFlow<PresenceSignal> get() = CoreEventBus.presence

    /** Last-known presence keyed by hex IPK. */
    val presenceByPeer get() = CoreEventBus.presenceByPeer
}
