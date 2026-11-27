import SwiftUI

@main
struct PromtuzApp: App {
    @State private var app = AppModel.shared
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        // One window: core has a single link session and one account per install.
        #if os(macOS)
        Window("Promtuz", id: "main") { root }
        #else
        WindowGroup { root }
        #endif
    }

    private var root: some View {
        ContentView()
            .environment(app)
            .onAppear { app.start() }
            .onChange(of: phase) { _, phase in
                if phase == .active { app.foreground() }
            }
    }
}
