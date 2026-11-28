import Foundation
import Observation

/// The app's view of core. Core calls back on its own threads; everything here hops to main.
@MainActor
@Observable
final class AppModel {
    static let shared = AppModel()

    var signedIn = false
    var connection: ConnectionState = .disconnected
    var conversations: [ConversationRecord] = []
    var lastMessages: [Data: MessageRecord] = [:]
    var unread: [Data: UInt32] = [:]
    /// Bumped whenever messages change, so an open chat reloads.
    var messagesVersion = 0
    var startError: String?

    private var started = false

    func start() {
        guard !started else { return }
        started = true
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Promtuz", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        // The wrapping key stays on this device, so a restored copy could never be opened.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var excluded = dir
        try? excluded.setResourceValues(values)
        setenv("PROMTUZ_DATA_DIR", dir.path, 1)
        do {
            try `init`(secureStore: KeychainStore(), events: Events(), resolverSeeds: resolverSeeds)
        } catch {
            startError = "\(error)"
            return
        }
        signedIn = shouldLaunchApp()
        reload()
    }

    func reload() {
        guard signedIn else { return }
        conversations = listConversations()
        lastMessages = Dictionary(getConversations().map { ($0.conversationId, $0) }, uniquingKeysWith: { a, _ in a })
        unread = Dictionary(unreadCounts().map { ($0.conversationId, $0.count) }, uniquingKeysWith: { a, _ in a })
        messagesVersion += 1
    }

    func foreground() {
        guard started, startError == nil else { return }
        onForeground()
    }

    func linked() {
        signedIn = true
        reload()
    }
}

/// Core's callbacks. Calls and media alerts have no UI here yet.
final class Events: CoreEvents, @unchecked Sendable {
    func onConnection(state: ConnectionState) {
        Task { @MainActor in AppModel.shared.connection = state }
    }

    func onMessage(event: MessageEvent) {
        Task { @MainActor in AppModel.shared.reload() }
    }

    func onDbChanged(tables: [String]) {
        guard tables.contains(where: { ["messages", "conversations", "contacts", "message_media"].contains($0) }) else { return }
        Task { @MainActor in AppModel.shared.reload() }
    }

    func onActivity(conversation: Data, peer: Data, activity: UInt16) {}
    func onPresence(peer: Data, presence: Presence) {}
    func onReaction(conversation: Data, dispatchId: Data, reactor: Data, emoji: String, add: Bool) {}
    func onCall(event: CallEvent) {}
    func onCallVideo(frame: Data, keyframe: Bool) {}
    func onCallVideoKeyframe() {}
    func onCallVideoBitrate(kbps: UInt32) {}
    func onMediaAlert(alert: MediaAlert) {}
}
