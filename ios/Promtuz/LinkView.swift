import SwiftUI

/// A new install joins an account by showing a code that the main phone scans.
struct LinkView: View {
    @State private var name = LinkView.defaultName
    @State private var code: String?
    @State private var intro: LinkIntro?
    @State private var notice: String?

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                Text("Link this device").font(.largeTitle.bold())
                if let intro {
                    VStack(spacing: 12) {
                        Text(String(intro.name.prefix(1)).uppercased())
                            .font(.system(size: 40, weight: .semibold))
                            .frame(width: 96, height: 96)
                            .background(Circle().fill(.tint.opacity(0.2)))
                        Text("Approve on \(intro.name)'s phone").font(.title2)
                        Text("Tap Link on your main phone to finish.").foregroundStyle(.secondary)
                        ProgressView()
                    }
                    .transition(.opacity)
                } else {
                    Group {
                        if let code {
                            QRCode(text: code).padding(24)
                        } else {
                            ProgressView()
                        }
                    }
                    .frame(width: 300, height: 300)
                    .background(RoundedRectangle(cornerRadius: 28).fill(.white))
                    Text("On your main phone, open Settings › Devices › Link a device.")
                        .multilineTextAlignment(.center)
                }
                if let notice {
                    Text(notice).foregroundStyle(.red).multilineTextAlignment(.center)
                }
                VStack(alignment: .leading, spacing: 6) {
                    Text("Shows up as").font(.footnote).foregroundStyle(.tint)
                    TextField("Name", text: $name)
                        .textFieldStyle(.roundedBorder)
                        .disabled(intro != nil)
                }
                .frame(maxWidth: 360)
            }
            .padding(24)
            .frame(maxWidth: .infinity)
            .animation(.default, value: intro?.name)
        }
        .task(id: name) { await run() }
        .onDisappear { linkCancel() }
    }

    /// A new code whenever the name changes or a wait ends without a link.
    private func run() async {
        try? await Task.sleep(for: .milliseconds(600))
        while !Task.isCancelled {
            intro = nil
            do {
                let offered = try await linkOffer(name: name.isEmpty ? Self.defaultName : name, kind: Self.kind)
                try Task.checkCancellation()
                code = offered
                notice = nil
                let who = try await linkAwaitMain()
                try Task.checkCancellation()
                intro = who
                try await linkAwaitGrant()
                AppModel.shared.linked()
                return
            } catch {
                // A rename starts a new loop; the old one's Rust wait ends later and must not touch state.
                guard !Task.isCancelled else { return }
                if let who = intro {
                    notice = "Linking was cancelled on \(who.name)'s phone. Scan the new code to try again."
                } else if code == nil {
                    notice = "Can't reach the network. Trying again…"
                }
                code = nil
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    #if os(macOS)
    private static let kind: UInt8 = 2
    private static var defaultName: String { String((Host.current().localizedName ?? "Mac").prefix(32)) }
    #else
    private static var kind: UInt8 { UIDevice.current.userInterfaceIdiom == .pad ? 1 : 0 }
    private static var defaultName: String { String(UIDevice.current.name.prefix(32)) }
    #endif
}
