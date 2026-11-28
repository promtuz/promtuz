import SwiftUI

struct ContentView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if let error = app.startError {
            ContentUnavailableView("Promtuz couldn't start", systemImage: "exclamationmark.triangle", description: Text(error))
        } else if app.signedIn {
            ChatListView()
        } else {
            LinkView()
        }
    }
}
