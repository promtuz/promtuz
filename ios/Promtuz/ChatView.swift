import SwiftUI

struct ChatView: View {
    @Environment(AppModel.self) private var app
    let conversation: ConversationRecord

    @State private var messages: [MessageRecord] = []
    @State private var draft = ""
    @FocusState private var composing: Bool

    var body: some View {
        VStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(spacing: 6) {
                        ForEach(messages.filter { !$0.inAlbum }, id: \.id) { m in
                            Bubble(message: m).id(m.id)
                        }
                    }
                    .padding(12)
                }
                .defaultScrollAnchor(.bottom)
                .onChange(of: messages.last?.id) { _, id in
                    if let id { withAnimation { proxy.scrollTo(id, anchor: .bottom) } }
                }
            }
            if conversation.canSend {
                HStack(spacing: 8) {
                    TextField("Message", text: $draft, axis: .vertical)
                        .lineLimit(1...6)
                        .textFieldStyle(.roundedBorder)
                        .focused($composing)
                        .onSubmit(send)
                    Button(action: send) {
                        Image(systemName: "arrow.up.circle.fill").font(.title)
                    }
                    .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .keyboardShortcut(.return, modifiers: .command)
                }
                .padding(10)
                .background(.bar)
            }
        }
        .navigationTitle(conversation.displayName)
        .task(id: app.messagesVersion) { load() }
    }

    private func load() {
        messages = (try? getMessages(conversationId: conversation.id, limit: 200, beforeId: "")) ?? []
        if (app.unread[conversation.id] ?? 0) > 0 {
            try? markConversationRead(conversationId: conversation.id)
        }
    }

    private func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        do {
            try sendMessage(conversationId: conversation.id, content: text, replyTo: nil)
            draft = ""
            composing = true
            load()
        } catch {}
    }
}

private struct Bubble: View {
    let message: MessageRecord

    var body: some View {
        if message.system != 0 {
            Text(message.content).font(.caption).foregroundStyle(.secondary).frame(maxWidth: .infinity)
        } else {
            HStack {
                if message.outgoing { Spacer(minLength: 48) }
                VStack(alignment: .trailing, spacing: 2) {
                    Text(text).italic(message.deleted || isMedia)
                    HStack(spacing: 3) {
                        if message.edited { Text("edited") }
                        Text(Date(timeIntervalSince1970: TimeInterval(message.timestamp)), style: .time)
                        if message.outgoing { Image(systemName: tick) }
                    }
                    .font(.caption2)
                    .foregroundStyle(message.outgoing ? .white.opacity(0.75) : .secondary)
                }
                .padding(.horizontal, 12).padding(.vertical, 8)
                .foregroundStyle(message.outgoing ? .white : .primary)
                .background(RoundedRectangle(cornerRadius: 18).fill(message.outgoing ? AnyShapeStyle(.tint) : AnyShapeStyle(.quaternary)))
                if !message.outgoing { Spacer(minLength: 48) }
            }
        }
    }

    private var isMedia: Bool { message.content.isEmpty && !message.deleted }

    private var text: String {
        if message.deleted { return "This message was deleted" }
        if isMedia { return "Photo or file. Open it on your phone for now." }
        return message.content
    }

    private var tick: String {
        switch message.status {
        case 0: "clock"
        case 2: "exclamationmark.circle"
        case 3, 4: "checkmark.circle.fill"
        default: "checkmark"
        }
    }
}
