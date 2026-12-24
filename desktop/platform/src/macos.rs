use anyhow::Result;
use anyhow::bail;
use gpui::App;
use gpui::Task;

unsafe extern "C" {
    fn enclave_seal(input: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn enclave_open(input: *const u8, len: usize, out: *mut u8, capacity: usize) -> isize;
    fn computer_name(out: *mut u8, capacity: usize) -> isize;
    fn system_version(out: *mut u8, capacity: usize) -> isize;
    fn reduces_motion() -> bool;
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
    text(computer_name)
}

/// The system and its version.
pub fn system() -> String {
    text(system_version).unwrap_or_else(|| "macOS".into())
}

fn text(read: unsafe extern "C" fn(*mut u8, usize) -> isize) -> Option<String> {
    let mut out = vec![0; 1024];
    // SAFETY: the Swift side writes at most `capacity` bytes and returns how many, less than 0
    // when it failed.
    let len = unsafe { read(out.as_mut_ptr(), out.len()) };
    out.truncate(usize::try_from(len).ok()?);
    String::from_utf8(out).ok()
}

pub fn reduce_motion() -> bool {
    // SAFETY: only reads a system setting.
    unsafe { reduces_motion() }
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
