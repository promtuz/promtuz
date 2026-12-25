use std::ffi::CString;
use std::ffi::c_char;
use std::ffi::c_void;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Result;
use anyhow::bail;
use gpui::App;
use gpui::Task;

use crate::DateStyle;

unsafe extern "C" {
    fn setxattr(path: *const c_char, name: *const c_char, value: *const c_void, size: usize, position: u32, options: i32) -> i32;
    fn enclave_seal(input: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn enclave_open(input: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn computer_name(out: *mut u8, capacity: usize) -> isize;
    fn system_version(out: *mut u8, capacity: usize) -> isize;
    fn reduces_motion() -> bool;
    fn format_date(seconds: i64, template: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn utc_offset(seconds: i64) -> i32;
    fn week_start() -> i32;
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

/// Seals to this Mac's Secure Enclave. `None` on a Mac without one.
pub fn hardware_seal(plain: &[u8]) -> Result<Option<Vec<u8>>> {
    call(enclave_seal, plain)
}

pub fn hardware_open(sealed: &[u8]) -> Result<Option<Vec<u8>>> {
    call(enclave_open, sealed)
}

/// What this computer is called.
pub fn device_name() -> Option<String> {
    // SAFETY: writes only inside the buffer.
    text(|out, capacity| unsafe { computer_name(out, capacity) })
}

/// The system and its version.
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

pub fn reduce_motion() -> bool {
    // SAFETY: only reads a system setting.
    unsafe { reduces_motion() }
}

/// A time the way this person's settings write it.
pub fn format_time(seconds: i64, style: DateStyle) -> String {
    let template = match style {
        DateStyle::Clock => "jmm",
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
