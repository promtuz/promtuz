use std::ffi::CString;
use std::ffi::c_char;
use std::ffi::c_void;
use std::os::unix::ffi::OsStrExt as _;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::UNIX_EPOCH;

use crate::Denied;
use crate::VideoLook;
use crate::VideoPlan;
use anyhow::Result;
use anyhow::bail;
use async_channel::Sender;
use gpui::App;
use gpui::AppContext as _;
use gpui::ObjectFit;
use gpui::Task;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use objc2_core_video::CVPixelBufferGetHeight;
use objc2_core_video::CVPixelBufferGetWidth;

use crate::DateStyle;
use crate::Owner;
use crate::Permission;

unsafe extern "C" {
    fn setxattr(path: *const c_char, name: *const c_char, value: *const c_void, size: usize, position: u32, options: i32) -> i32;
    fn enclave_seal(input: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn enclave_open(input: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn computer_name(out: *mut u8, capacity: usize) -> isize;
    fn system_version(out: *mut u8, capacity: usize) -> isize;
    fn reduces_motion() -> bool;
    #[link_name = "CGEventSourceSecondsSinceLastEventType"]
    fn seconds_since_input(state: i32, kind: u32) -> f64;
    fn format_date(seconds: i64, template: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn utc_offset(seconds: i64) -> i32;
    fn renamex_np(from: *const std::ffi::c_char, to: *const std::ffi::c_char, flags: u32) -> i32;
    fn week_start() -> i32;
    fn ask_owner(reason: *const u8, len: usize, context: *mut c_void, done: extern "C" fn(*mut c_void, i32)) -> *mut c_void;
    fn stop_asking(question: *mut c_void);
    fn set_hidden(hidden: bool);
    fn at_login() -> i32;
    fn set_badge(count: u32);
    fn post_notice(tag: *const c_char, title: *const c_char, body: *const c_char, can_read: bool, sound: bool) -> bool;
    fn play_chime();
    fn menu_icon(svg: *const u8, len: usize, chosen: extern "C" fn(bool));
    fn may_notify() -> i32;
    fn may_record() -> i32;
    fn watch_path(changed: extern "C" fn(bool));
    fn set_at_login(on: bool);
    fn opened_at_login() -> bool;
    fn sound_open(input: *const u8, len: usize, length: *mut f64) -> *mut c_void;
    fn sound_play(sound: *mut c_void, rate: f32) -> bool;
    fn sound_pause(sound: *mut c_void);
    fn sound_seek(sound: *mut c_void, at: f64);
    fn sound_at(sound: *mut c_void) -> f64;
    fn sound_close(sound: *mut c_void);
    fn film_open(source: *const c_void, length: i64, mime: *const u8, len: usize, read: ReadFilm, drop: extern "C" fn(*const c_void)) -> *mut c_void;
    fn film_play(film: *mut c_void, on: bool);
    fn film_mute(film: *mut c_void, on: bool);
    fn film_seek(film: *mut c_void, at: f64);
    fn film_at(film: *mut c_void, length: *mut f64, state: *mut i32) -> f64;
    fn film_frame(film: *mut c_void) -> *mut CVPixelBuffer;
    fn film_close(film: *mut c_void);
    fn mic_open(sink: *const c_void, denied: *mut bool, take: extern "C" fn(*const c_void, *const f32, usize), drop: extern "C" fn(*const c_void)) -> *mut c_void;
    fn video_look(path: *const u8, len: usize, out: *mut VideoLook) -> bool;
    fn video_frame(path: *const u8, len: usize, at: f64, wide: usize, tall: usize, out: *mut u8) -> bool;
    fn video_convert(
        path: *const u8, len: usize, to: *const u8, to_len: usize, wide: usize, tall: usize, rate: f64, bitrate: f64, audio_bitrate: isize, from: f64, until: f64,
        context: *const c_void, goes: extern "C" fn(*const c_void, f32) -> bool,
    ) -> bool;
    fn mic_close(mic: *mut c_void);
    fn photo(input: *const u8, len: usize, size: *mut u32, out: *mut u8) -> bool;
}

/// The system checks what comes from others before it opens it. Not every disk can keep this.
pub fn mark_from_outside(path: &Path) {
    let since = UNIX_EPOCH.elapsed().unwrap_or_default().as_secs();
    let mark = format!("0081;{since:08x};Promtuz;");
    if let Ok(path) = CString::new(path.as_os_str().as_bytes()) {
        // SAFETY: both names end with a zero, and the mark is read only during the call.
        unsafe { setxattr(path.as_ptr(), c"com.apple.quarantine".as_ptr(), mark.as_ptr().cast(), mark.len(), 0, 0) };
    }
}

/// The size of a picture that only the system can read, like an iPhone's. Never for one that others
/// sent: its decoders run inside this app.
pub fn photo_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut size = [0; 2];
    // SAFETY: reads `len` bytes and writes two numbers.
    let known = unsafe { photo(bytes.as_ptr(), bytes.len(), size.as_mut_ptr(), std::ptr::null_mut()) };
    (known && size.iter().all(|side| (1..=30_000).contains(side))).then_some((size[0], size[1]))
}

/// Its pixels as RGBA, no longer than `edge` on any side.
pub fn photo_pixels(bytes: &[u8], edge: u32) -> Option<(Vec<u8>, u32, u32)> {
    let (wide, tall) = photo_size(bytes)?;
    let scale = (edge.min(16_384) as f64 / wide.max(tall) as f64).min(1.);
    let mut size = [wide, tall].map(|side| ((side as f64 * scale).round() as u32).max(1));
    let mut out = vec![0; size[0] as usize * size[1] as usize * 4];
    // SAFETY: writes `size` pixels of four bytes, which is what `out` holds.
    if !unsafe { photo(bytes.as_ptr(), bytes.len(), size.as_mut_ptr(), out.as_mut_ptr()) } {
        return None;
    }
    for pixel in out.as_chunks_mut::<4>().0.iter_mut().filter(|pixel| !matches!(pixel[3], 0 | 255)) {
        let all = pixel[3] as u32;
        pixel[..3].iter_mut().for_each(|it| *it = (*it as u32 * 255 / all).min(255) as u8);
    }
    Some((out, size[0], size[1]))
}

/// Seals to this Mac's Secure Enclave. `None` on a Mac without one.
pub fn hardware_seal(plain: &[u8]) -> Result<Option<Vec<u8>>> {
    call(enclave_seal, plain)
}

pub fn hardware_open(sealed: &[u8]) -> Result<Option<Vec<u8>>> {
    call(enclave_open, sealed)
}

/// Two paths on one disk trade places, with no moment in between.
pub fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    const SWAP: u32 = 2;
    let [a, b] = [a, b].map(|it| std::ffi::CString::new(it.as_os_str().as_encoded_bytes()));
    let (a, b) = (a?, b?);
    // SAFETY: both end in a zero and live until it returns.
    if unsafe { renamex_np(a.as_ptr(), b.as_ptr(), SWAP) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// The folder here that Apple keeps on its servers too.
pub fn cloud_folder() -> Option<(&'static str, PathBuf)> {
    let drive = std::env::home_dir()?.join("Library/Mobile Documents/com~apple~CloudDocs");
    drive.is_dir().then_some(("iCloud Drive", drive))
}

pub fn open_clock_settings(cx: &App) {
    cx.open_url("x-apple.systempreferences:com.apple.Date-Time-Settings.extension");
}

/// What this computer is called.
pub fn device_name() -> Option<String> {
    // SAFETY: writes only inside the buffer.
    text(|out, capacity| unsafe { computer_name(out, capacity) })
}

/// The system, its version and what kind of Mac this is.
pub fn system() -> String {
    // SAFETY: writes only inside the buffer.
    text(|out, capacity| unsafe { system_version(out, capacity) }).unwrap_or_else(|| "macOS".into())
}

/// `read` writes at most the capacity it is given and returns how many bytes, less than 0 when it
/// failed.
fn text(read: impl FnOnce(*mut u8, usize) -> isize) -> Option<String> {
    let mut out = vec![0; 1024];
    let len = read(out.as_mut_ptr(), out.len());
    out.truncate(usize::try_from(len).ok()?);
    String::from_utf8(out).ok()
}

/// `on_change` hears whether the network is free to use, first right away. Call it once.
pub fn watch_network(on_change: extern "C" fn(bool)) {
    // SAFETY: a plain function, which stays for as long as the app.
    unsafe { watch_path(on_change) };
}

pub fn watches_network() -> bool {
    true
}

/// Unread messages on the app's icon. Only from the main thread.
pub fn badge(count: u32) {
    // SAFETY: the Swift side keeps nothing.
    unsafe { set_badge(count) };
}

pub const HAS_BADGE: bool = true;
pub const HAS_SOUNDS: bool = true;

/// A notification that can make a sound, which gpui's can't. Its clicks and its end still go through
/// gpui. `false` outside of a real app.
pub fn notify(tag: &str, title: &str, body: &str, can_read: bool, sound: bool) -> bool {
    let [tag, title, body] = [tag, title, body].map(|it| CString::new(it.replace('\0', "")).unwrap_or_default());
    // SAFETY: the Swift side copies all three during the call.
    unsafe { post_notice(tag.as_ptr(), title.as_ptr(), body.as_ptr(), can_read, sound) }
}

/// A small sound for what arrives in front of the person. Only from the main thread.
pub fn chime() {
    // SAFETY: takes nothing.
    unsafe { play_chime() };
}

pub const HAS_MENU_BAR: bool = true;

/// Shows the app in the menu bar while there is a picture, of which only the shape counts. `chosen`
/// hears `true` for opening the app and `false` for quitting it. Only from the main thread.
pub fn show_in_menu_bar(svg: Option<&[u8]>, chosen: extern "C" fn(bool)) {
    let svg = svg.unwrap_or_default();
    // SAFETY: the picture is copied during the call, and `chosen` stays for as long as the app.
    unsafe { menu_icon(svg.as_ptr(), svg.len(), chosen) };
}

/// Blocks.
pub fn permissions() -> Vec<Permission> {
    // SAFETY: both only read what the person answered.
    let all = unsafe {
        [
            ("Notifications", may_notify(), "x-apple.systempreferences:com.apple.Notifications-Settings.extension"),
            ("Microphone", may_record(), "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"),
        ]
    };
    let known = all.into_iter().filter(|(_, answer, _)| *answer >= 0);
    known.map(|(name, answer, page)| Permission { name, allowed: (answer > 0).then_some(answer > 1), page }).collect()
}

/// Since the last key or movement, in any app.
pub fn untouched() -> Duration {
    // The state of the whole session, and every kind of event.
    // SAFETY: only reads the window server's clock.
    Duration::try_from_secs_f64(unsafe { seconds_since_input(0, u32::MAX) }).unwrap_or_default()
}

pub fn reduce_motion() -> bool {
    // SAFETY: only reads a system setting.
    unsafe { reduces_motion() }
}

/// A time the way this person's settings write it.
pub fn format_time(seconds: i64, style: DateStyle) -> String {
    let template = match style {
        DateStyle::Clock => match crate::twelve_hours() {
            Some(true) => "hmm",
            Some(false) => "Hmm",
            None => "jmm",
        },
        DateStyle::Weekday => "EEE",
        DateStyle::Day => "MMMd",
        DateStyle::Full => "yMMMd",
        DateStyle::Month => "yMMMM",
    };
    // SAFETY: the Swift side only reads the template during the call.
    text(|out, capacity| unsafe { format_date(seconds, template.as_ptr(), template.len(), out, capacity) })
        .unwrap_or_default()
}

/// Seconds east of UTC at that time.
pub fn offset_at(seconds: i64) -> i32 {
    // SAFETY: only reads the time zone.
    unsafe { utc_offset(seconds) }
}

/// The day this person's weeks start on, 0 for Sunday.
pub fn first_weekday() -> i8 {
    // SAFETY: only reads a system setting.
    unsafe { week_start() as i8 }
}

/// `false` when a key is already saved under this name, which stays as it was.
pub fn save_key(name: &str, key: &[u8], cx: &App) -> Task<Result<bool>> {
    cx.write_credentials_if_not_exists(name, "master key", key)
}

type Enclave = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> isize;

fn call(f: Enclave, input: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut out = vec![0; input.len() + 1024];
    // SAFETY: the Swift side reads `len` bytes, writes at most `capacity` and returns how many,
    // 0 without an enclave and less when it failed.
    let len = unsafe { f(input.as_ptr(), input.len(), out.as_mut_ptr(), out.len()) };
    if len < 0 {
        bail!("the Secure Enclave refused");
    }
    out.truncate(len as usize);
    Ok((len > 0).then_some(out))
}

/// Asks for Touch ID or the password of this Mac. The system's window says "Promtuz is trying to `reason`".
/// Dropping the task takes the question back.
pub(crate) fn ask_user(reason: &str, cx: &App) -> Task<Owner> {
    extern "C" fn done(context: *mut c_void, answer: i32) {
        // SAFETY: the box made below, and this runs once.
        let tx = unsafe { Box::from_raw(context.cast::<Sender<i32>>()) };
        tx.try_send(answer).ok();
    }
    struct Question(*mut c_void);
    // SAFETY: only `drop` uses it, and an `LAContext` may be stopped from any thread.
    unsafe impl Send for Question {}
    impl Drop for Question {
        fn drop(&mut self) {
            // SAFETY: from `ask_owner`, and given back once.
            unsafe { stop_asking(self.0) };
        }
    }
    let (tx, rx) = async_channel::bounded(1);
    // SAFETY: `reason` is copied during the call.
    let question = Question(unsafe { ask_owner(reason.as_ptr(), reason.len(), Box::into_raw(Box::new(tx)).cast(), done) });
    cx.background_spawn(async move {
        let _question = question;
        match rx.recv().await {
            Ok(0) => Owner::Confirmed,
            Ok(1) => Owner::Cancelled,
            Ok(2) => Owner::NoPassword,
            _ => Owner::Unavailable,
        }
    })
}

pub(crate) fn hide_windows(hidden: bool) {
    // SAFETY: takes no memory.
    unsafe { set_hidden(hidden) };
}

/// Whether the system opens this app at login. `None` where it can't.
pub fn opens_at_login() -> Option<bool> {
    // SAFETY: only reads the system's answer.
    let answer = unsafe { at_login() };
    (answer >= 0).then_some(answer > 0)
}

pub fn open_at_login(on: bool) {
    // SAFETY: takes no memory of ours.
    unsafe { set_at_login(on) }
}

/// Whether the system started this, and nobody asked to see it. Only known while the app starts.
pub fn was_opened_at_login() -> bool {
    // SAFETY: on the main thread, as the app starts.
    unsafe { opened_at_login() }
}

/// A voice message, ready to play. The system's decoders run inside this app, so only for one that
/// the person asked to hear.
pub struct Sound {
    player:   *mut c_void,
    pub secs: f32,
}

// SAFETY: the player is only used through the one that owns it.
unsafe impl Send for Sound {}

impl Sound {
    pub fn open(bytes: &[u8]) -> Option<Self> {
        let mut secs = 0.;
        // SAFETY: reads `len` bytes, which it copies, and writes one number.
        let player = unsafe { sound_open(bytes.as_ptr(), bytes.len(), &mut secs) };
        // Built any earlier, one without a player would be closed.
        (!player.is_null()).then(|| Self { player, secs: secs as f32 })
    }

    pub fn play(&mut self, rate: f32) -> bool {
        // SAFETY: the player lives until `drop`, here and below.
        unsafe { sound_play(self.player, rate) }
    }

    pub fn pause(&mut self) {
        unsafe { sound_pause(self.player) }
    }

    pub fn seek(&mut self, at: f32) {
        unsafe { sound_seek(self.player, at.into()) }
    }

    /// `None` when it doesn't play, or no longer.
    pub fn at(&self) -> Option<f32> {
        let at = unsafe { sound_at(self.player) };
        (at >= 0.).then_some(at as f32)
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        unsafe { sound_close(self.player) }
    }
}

type Read = dyn FnMut(u64, &mut [u8]) -> Option<usize> + Send;
type ReadFilm = extern "C" fn(*const c_void, i64, *mut u8, usize) -> isize;

struct Source {
    read:  Mutex<Box<Read>>,
    /// The player waits forever for what can't be read.
    broke: Arc<AtomicBool>,
}


/// A video. Like a sound, only for one that the person asked to see.
pub struct Film {
    player: *mut c_void,
    frame:  Option<CFRetained<CVPixelBuffer>>,
    broke:  Arc<AtomicBool>,
}

// SAFETY: used by one thread at a time, and what plays it takes any.
unsafe impl Send for Film {}

extern "C" fn read_film(source: *const c_void, at: i64, out: *mut u8, len: usize) -> isize {
    // SAFETY: the box made in `open`, which lives until `drop_film`, and `len` bytes that are ours to write.
    let (source, out) = unsafe { (&*source.cast::<Source>(), std::slice::from_raw_parts_mut(out, len)) };
    let read = std::panic::catch_unwind(AssertUnwindSafe(|| source.read.lock().ok()?(at as u64, out)));
    read.ok().flatten().map_or_else(
        || {
            source.broke.store(true, Ordering::Relaxed);
            -1
        },
        |got| got as isize,
    )
}

extern "C" fn drop_film(source: *const c_void) {
    // SAFETY: called once, when nothing reads any more.
    drop(unsafe { Box::from_raw(source.cast_mut().cast::<Source>()) });
}

impl Film {
    /// Blocks until its head was read. `read` fills what it is given with the bytes from there on.
    pub fn open(size: u64, mime: &str, read: impl FnMut(u64, &mut [u8]) -> Option<usize> + Send + 'static) -> Option<Self> {
        let broke = Arc::<AtomicBool>::default();
        let source = Box::into_raw(Box::new(Source { read: Mutex::new(Box::new(read)), broke: broke.clone() })).cast();
        // SAFETY: `source` belongs to the player from here on.
        let player = unsafe { film_open(source, size as i64, mime.as_ptr(), mime.len(), read_film, drop_film) };
        (!player.is_null()).then(|| Self { player, frame: None, broke })
    }

    pub fn play(&mut self, on: bool) {
        // SAFETY: the player lives until `drop`, here and below.
        unsafe { film_play(self.player, on) }
    }

    pub fn mute(&mut self, on: bool) {
        unsafe { film_mute(self.player, on) }
    }

    pub fn seek(&mut self, at: f32) {
        unsafe { film_seek(self.player, at.into()) }
    }

    /// Where it is, how long it is, and whether it plays. `None` once it broke.
    pub fn at(&self) -> Option<(f32, f32, bool)> {
        let (mut long, mut state) = (0., 0);
        let at = unsafe { film_at(self.player, &mut long, &mut state) };
        let real = |secs: f64| if secs.is_finite() { secs as f32 } else { 0. };
        (state >= 0 && !self.broke.load(Ordering::Relaxed)).then(|| (real(at), real(long), state > 0))
    }

    /// Takes the picture for now, and says how large it is.
    pub fn step(&mut self) -> Option<(f32, f32)> {
        let frame = NonNull::new(unsafe { film_frame(self.player) });
        // SAFETY: it was retained for us.
        self.frame = frame.map(|frame| unsafe { CFRetained::from_raw(frame) }).or_else(|| self.frame.take());
        self.frame.as_ref().map(|frame| (CVPixelBufferGetWidth(frame) as f32, CVPixelBufferGetHeight(frame) as f32))
    }

    pub fn paint(&self) -> Option<gpui::Surface> {
        Some(gpui::surface(self.frame.clone()?).object_fit(ObjectFit::Contain))
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        unsafe { film_close(self.player) }
    }
}

/// Records from the moment it is opened.
pub struct Mic(*mut c_void);

// SAFETY: only ever closed, which any thread may do.
unsafe impl Send for Mic {}

type Sink = Mutex<Box<dyn FnMut(&[f32]) + Send>>;

extern "C" fn take_sound(sink: *const c_void, sound: *const f32, len: usize) {
    // SAFETY: the box made in `open`, which lives until `drop_sink`, and `len` samples.
    let (sink, sound) = unsafe { (&*sink.cast::<Sink>(), std::slice::from_raw_parts(sound, len)) };
    std::panic::catch_unwind(AssertUnwindSafe(|| sink.lock().map(|mut sink| sink(sound)).ok())).ok();
}

extern "C" fn drop_sink(sink: *const c_void) {
    // SAFETY: called once, when nothing records any more.
    drop(unsafe { Box::from_raw(sink.cast_mut().cast::<Sink>()) });
}

impl Mic {
    pub const HERE: bool = true;

    /// Blocks while the system asks whether we may. `Err` says whether we may not, or there is none.
    /// `sink` gets one channel at 48 kHz, and nothing at all once the microphone is gone.
    pub fn open(sink: impl FnMut(&[f32]) + Send + 'static) -> std::result::Result<Self, Denied> {
        let sink: Sink = Mutex::new(Box::new(sink));
        let mut denied = false;
        // SAFETY: `sink` belongs to the microphone from here on.
        let mic = unsafe { mic_open(Box::into_raw(Box::new(sink)).cast(), &mut denied, take_sound, drop_sink) };
        if mic.is_null() { Err(Denied(denied)) } else { Ok(Self(mic)) }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        // SAFETY: closed once.
        unsafe { mic_close(self.0) }
    }
}

/// What a video is, or `None` when the system can't read it. Only for one that the person picked,
/// here and below.
pub fn look_at_video(path: &Path) -> Option<VideoLook> {
    let (path, mut look) = (path.as_os_str().as_bytes(), VideoLook::default());
    // SAFETY: reads the path and writes one look.
    unsafe { video_look(path.as_ptr(), path.len(), &mut look) }.then_some(look)
}

/// One picture of it as RGBA, no longer than `edge` on any side.
pub fn video_pixels(path: &Path, seconds: f64, edge: u32) -> Option<(Vec<u8>, u32, u32)> {
    let look = look_at_video(path)?;
    let scale = (edge as f64 / look.width.max(look.height)).min(1.);
    let [wide, tall] = [look.width, look.height].map(|side| (side * scale).round().max(1.) as usize);
    let (path, mut out) = (path.as_os_str().as_bytes(), vec![0; wide * tall * 4]);
    // SAFETY: writes that many pixels of four bytes, which is what `out` holds.
    let read = unsafe { video_frame(path.as_ptr(), path.len(), seconds, wide, tall, out.as_mut_ptr()) };
    read.then_some((out, wide as u32, tall as u32))
}

/// Writes it to `to`, where nothing may be yet, as `plan` says. Blocks, and asks `goes` how far it is
/// and whether to go on.
pub fn convert_video(path: &Path, to: &Path, plan: &VideoPlan, mut goes: impl FnMut(f32) -> bool) -> bool {
    extern "C" fn ask(context: *const c_void, part: f32) -> bool {
        // SAFETY: `goes` below, which only this call uses until it returns.
        let goes = unsafe { &mut *context.cast_mut().cast::<&mut dyn FnMut(f32) -> bool>() };
        std::panic::catch_unwind(AssertUnwindSafe(|| goes(part))).unwrap_or(false)
    }
    let (path, to) = (path.as_os_str().as_bytes(), to.as_os_str().as_bytes());
    let mut goes: &mut dyn FnMut(f32) -> bool = &mut goes;
    let (from, until) = plan.cut.unwrap_or((0., f64::INFINITY));
    // SAFETY: only uses these while it runs.
    unsafe {
        video_convert(
            path.as_ptr(), path.len(), to.as_ptr(), to.len(), plan.width as usize, plan.height as usize, plan.rate, plan.bitrate,
            plan.audio_bitrate as isize, from, until, (&raw mut goes).cast(), ask,
        )
    }
}
