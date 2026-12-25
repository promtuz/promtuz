use gpui::App;
use session::Change;
use session::Session;
use ui::Faces;

pub fn start(cx: &mut App) {
    Faces::start(session::photo_of, cx);
    cx.subscribe(&Session::get(cx).clone(), |_, change, cx| {
        // Core names it alone when a photo changed, and with all others after every write.
        if matches!(change, Change::Data(tables) if *tables == ["peer_avatars"]) {
            Faces::renew(cx);
        }
    })
    .detach();
}
