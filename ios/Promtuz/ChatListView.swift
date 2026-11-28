import SwiftUI

struct ChatListView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        NavigationSplitView {
            List(app.conversations, id: \.id) { c in
                NavigationLink(value: c.id) {
                    ChatRow(conversation: c, last: app.lastMessages[c.id], unread: app.unread[c.id] ?? 0)
                }
            }
            .navigationTitle(title)
            .navigationDestination(for: Data.self) { id in
                if let c = app.conversations.first(where: { $0.id == id }) {
                    ChatView(conversation: c)
                }
            }
            .overlay {
                if app.conversations.isEmpty {
                    ContentUnavailableView("No chats yet", systemImage: "bubble.left.and.bubble.right")
                }
            }
        } detail: {
            Text("Select a chat").foregroundStyle(.secondary)
        }
    }

    private var title: String {
        switch app.connection {
        case .connected: "Promtuz"
        case .syncing: "Updating…"
        case .resolving, .connecting, .handshaking: "Connecting…"
        default: "Waiting for network"
        }
    }
}

private struct ChatRow: View {
    let conversation: ConversationRecord
    let last: MessageRecord?
    let unread: UInt32

    var body: some View {
        HStack(spacing: 12) {
            Avatar(name: conversation.displayName, saved: conversation.kind == 2)
            VStack(alignment: .leading, spacing: 2) {
                HStack {
                    Text(conversation.displayName).font(.headline).lineLimit(1)
                    Spacer()
                    if let last {
                        Text(Date(timeIntervalSince1970: TimeInterval(last.timestamp)), style: .time)
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
                HStack {
                    Text(last.map(preview) ?? "").font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                    Spacer()
                    if unread > 0 {
                        Text("\(unread)").font(.caption.bold()).foregroundStyle(.white)
                            .padding(.horizontal, 7).padding(.vertical, 2)
                            .background(Capsule().fill(.tint))
                    }
                }
            }
        }
        .padding(.vertical, 4)
    }

    private func preview(_ m: MessageRecord) -> String {
        if m.deleted { return "Deleted message" }
        switch m.mediaKind {
        case 1: return m.content.isEmpty ? "Photo" : m.content
        case 2: return m.content.isEmpty ? "File" : m.content
        case 3: return "Voice message"
        default: return m.content
        }
    }
}

struct Avatar: View {
    let name: String
    var saved = false

    var body: some View {
        ZStack {
            Circle().fill(saved ? AnyShapeStyle(.tint) : AnyShapeStyle(.tint.opacity(0.2)))
            if saved {
                Image(systemName: "bookmark.fill").foregroundStyle(.white)
            } else {
                Text(initials).font(.headline)
            }
        }
        .frame(width: 44, height: 44)
    }

    private var initials: String {
        name.split(separator: " ").prefix(2).compactMap(\.first).map(String.init).joined().uppercased()
    }
}
