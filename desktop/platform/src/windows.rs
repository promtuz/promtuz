use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use gpui::App;
use gpui::Task;
use windows::Security::Credentials::UI::UserConsentVerificationResult;
use windows::Security::Credentials::UI::UserConsentVerifier;
use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::DATE_SHORTDATE;
use windows::Win32::Globalization::DATE_YEARMONTH;
use windows::Win32::Globalization::ENUM_DATE_FORMATS_FLAGS;
use windows::Win32::Globalization::GetDateFormatEx;
use windows::Win32::Globalization::GetLocaleInfoEx;
use windows::Win32::Globalization::GetTimeFormatEx;
use windows::Win32::Globalization::LOCALE_IFIRSTDAYOFWEEK;
use windows::Win32::Globalization::LOCALE_SMONTHDAY;
use windows::Win32::Globalization::TIME_NOSECONDS;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Power::GetSystemPowerStatus;
use windows::Win32::System::Power::SYSTEM_POWER_STATUS;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::GetLastInputInfo;
use windows::Win32::UI::Input::KeyboardAndMouse::LASTINPUTINFO;
use windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
use windows::Win32::UI::WindowsAndMessaging::SPI_GETCLIENTAREAANIMATION;
use windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS;
use windows::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity;
use windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;
use windows::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE;
use windows::Win32::UI::WindowsAndMessaging::WDA_MONITOR;
use windows::Win32::UI::WindowsAndMessaging::WDA_NONE;
use windows::core::BOOL;
use windows::core::HSTRING;
use windows::core::Owned;
use windows::core::PCWSTR;
use windows::core::w;
use windows_future::IAsyncOperation;

use crate::DateStyle;
use crate::Owner;
use crate::fallback::local;

/// Of the key in the security chip.
const CHIP_KEY: PCWSTR = w!("com.promtuz.Desktop");

/// Runs `with` on a key that never leaves the security chip.
fn chip<T>(create: bool, with: impl FnOnce(NCRYPT_KEY_HANDLE, *const core::ffi::c_void) -> windows::core::Result<T>) -> windows::core::Result<T> {
    // SAFETY: every handle is closed once by its owner, and the rest lives through the calls.
    unsafe {
        let mut provider = Owned::new(NCRYPT_PROV_HANDLE::default());
        NCryptOpenStorageProvider(&mut *provider, MS_PLATFORM_CRYPTO_PROVIDER, 0)?;
        let mut key = Owned::new(NCRYPT_KEY_HANDLE::default());
        let known = NCryptOpenKey(*provider, &mut *key, CHIP_KEY, CERT_KEY_SPEC(0), NCRYPT_SILENT_FLAG);
        // Never over one that is there and only fails to open.
        if create && known.as_ref().is_err_and(|error| error.code() == windows::Win32::Foundation::NTE_BAD_KEYSET) {
            NCryptCreatePersistedKey(*provider, &mut *key, BCRYPT_RSA_ALGORITHM, CHIP_KEY, CERT_KEY_SPEC(0), NCRYPT_FLAGS(0))?;
            NCryptSetProperty(NCRYPT_HANDLE(key.0), NCRYPT_LENGTH_PROPERTY, &2048u32.to_le_bytes(), NCRYPT_FLAGS(0))?;
            NCryptFinalizeKey(*key, NCRYPT_SILENT_FLAG)?;
        } else {
            known?;
        }
        let padding = BCRYPT_OAEP_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM, ..Default::default() };
        with(*key, (&raw const padding).cast())
    }
}

/// Seals to this computer's TPM. `None` without a usable one.
pub fn hardware_seal(plain: &[u8]) -> Result<Option<Vec<u8>>> {
    let sealed = chip(true, |key, padding| {
        let (mut out, mut len) = (vec![0; 512], 0);
        // SAFETY: writes no more than `out` holds.
        unsafe { NCryptEncrypt(key, Some(plain), Some(padding), Some(&mut out), &mut len, NCRYPT_PAD_OAEP_FLAG)? };
        out.truncate(len as usize);
        Ok(out)
    });
    if let Err(error) = &sealed {
        eprintln!("the security chip isn't used: {error}");
    }
    // One that seals and can't open would lose everything.
    Ok(sealed.ok().filter(|sealed| hardware_open(sealed).is_ok_and(|opened| opened.as_deref() == Some(plain))))
}

pub fn hardware_open(sealed: &[u8]) -> Result<Option<Vec<u8>>> {
    let opened = chip(false, |key, padding| {
        let (mut out, mut len) = (vec![0; 512], 0);
        // SAFETY: writes no more than `out` holds.
        unsafe { NCryptDecrypt(key, Some(sealed), Some(padding), Some(&mut out), &mut len, NCRYPT_PAD_OAEP_FLAG)? };
        out.truncate(len as usize);
        Ok(out)
    });
    Ok(Some(opened?))
}

/// Windows checks what comes from others before it opens it. Not every disk can keep this.
pub fn mark_from_outside(path: &Path) {
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n").ok();
}

/// The folder here that Microsoft keeps on its servers too.
pub fn cloud_folder() -> Option<(&'static str, PathBuf)> {
    let drive = PathBuf::from(std::env::var_os("OneDrive")?);
    drive.is_dir().then_some(("OneDrive", drive))
}

pub fn open_clock_settings(cx: &App) {
    cx.open_url("ms-settings:dateandtime");
}

/// What this computer is called.
pub fn device_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// The system this runs on, and whether that is a laptop.
pub fn system() -> String {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: writes one `SYSTEM_POWER_STATUS`.
    let read = unsafe { GetSystemPowerStatus(&mut power) };
    // Unknown and "no battery" both have the highest bit.
    if read.is_ok() && power.BatteryFlag < 128 { "Windows, laptop" } else { "Windows" }.into()
}

/// Since the last key or movement, in any app.
pub fn untouched() -> Duration {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: writes the struct, whose size it is told.
    let read = unsafe { GetLastInputInfo(&mut last) }.as_bool();
    // SAFETY: only reads a clock, which starts over after 49 days.
    let since = unsafe { GetTickCount() }.wrapping_sub(last.dwTime);
    Duration::from_millis(if read { since.into() } else { 0 })
}

pub fn reduce_motion() -> bool {
    let mut animates = BOOL(1);
    // SAFETY: writes one `BOOL`.
    let read = unsafe {
        let out = Some((&raw mut animates).cast());
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, out, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    read.is_ok() && !animates.as_bool()
}

/// What `write` puts in the buffer. It says how long that is with the zero at its end.
fn text(write: impl FnOnce(&mut [u16]) -> i32) -> String {
    let mut out = [0; 128];
    let len = write(&mut out).max(1) as usize - 1;
    String::from_utf16_lossy(&out[..len])
}

pub fn format_time(seconds: i64, style: DateStyle) -> String {
    let at = local(seconds);
    let at = SYSTEMTIME {
        wYear: at.year() as u16,
        wMonth: at.month() as u16,
        wDay: at.day() as u16,
        wHour: at.hour() as u16,
        wMinute: at.minute() as u16,
        ..Default::default()
    };
    let date = |flags: ENUM_DATE_FORMATS_FLAGS, format: PCWSTR| {
        // SAFETY: all of it lives through the call.
        text(|out| unsafe { GetDateFormatEx(PCWSTR::null(), flags, Some(&at), format, Some(out), PCWSTR::null()) })
    };
    match style {
        DateStyle::Clock => {
            let format = match crate::twelve_hours() {
                Some(true) => w!("h:mm tt"),
                Some(false) => w!("HH:mm"),
                None => PCWSTR::null(),
            };
            let flags = if format.is_null() { TIME_NOSECONDS } else { Default::default() };
            // SAFETY: as above.
            text(|out| unsafe { GetTimeFormatEx(PCWSTR::null(), flags, Some(&at), format, Some(out)) })
        },
        DateStyle::Weekday => date(ENUM_DATE_FORMATS_FLAGS(0), w!("ddd")),
        DateStyle::Day => {
            // SAFETY: as above.
            let format = text(|out| unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SMONTHDAY, Some(out)) });
            let format = HSTRING::from(format.replace("MMMM", "MMM"));
            date(ENUM_DATE_FORMATS_FLAGS(0), PCWSTR(format.as_ptr()))
        },
        DateStyle::Full => date(DATE_SHORTDATE, PCWSTR::null()),
        DateStyle::Month => date(DATE_YEARMONTH, PCWSTR::null()),
    }
}

/// 0 is Sunday.
pub fn first_weekday() -> i8 {
    // SAFETY: writes no more than the buffer holds.
    let first = text(|out| unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(out)) });
    // Windows counts from Monday.
    first.parse::<i8>().map_or(1, |first| (first + 1) % 7)
}

mod password;

/// Ask for the account password only when Hello isn't set up. Never retry
/// after cancellation, a policy restriction or exhausted attempts.
// ponytail: the question stays when the task is dropped, and its answer goes nowhere.
pub(crate) fn ask_user(reason: &str, cx: &App) -> Task<Owner> {
    // SAFETY: only reads which window of this thread is in front.
    let window = unsafe { GetActiveWindow() }.0 as isize;
    if window == 0 {
        return Task::ready(Owner::Unavailable);
    }
    let reason = HSTRING::from(format!("Promtuz wants to {reason}."));
    cx.background_executor().spawn(async move {
        let ask = || -> windows::core::Result<UserConsentVerificationResult> {
            let verifier = windows::core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            // SAFETY: a window that closed since is refused.
            let answer: IAsyncOperation<_> = unsafe { verifier.RequestVerificationForWindowAsync(HWND(window as _), &reason)? };
            answer.join()
        };
        match ask() {
            Ok(UserConsentVerificationResult::Verified) => Owner::Confirmed,
            Ok(UserConsentVerificationResult::Canceled | UserConsentVerificationResult::RetriesExhausted) => Owner::Cancelled,
            Ok(UserConsentVerificationResult::NotConfiguredForUser | UserConsentVerificationResult::DeviceNotPresent) => {
                password::confirm(HWND(window as _), &reason)
            },
            _ => Owner::Unavailable,
        }
    })
}

pub(crate) fn hide_windows(hidden: bool) {
    unsafe extern "system" fn set(window: HWND, hidden: LPARAM) -> BOOL {
        // SAFETY: a window of this thread.
        unsafe {
            if hidden.0 == 0 {
                SetWindowDisplayAffinity(window, WDA_NONE).ok();
            } else if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_err() {
                // Before Windows 10 2004 it can only be black.
                SetWindowDisplayAffinity(window, WDA_MONITOR).ok();
            }
        }
        true.into()
    }
    // SAFETY: `set` runs only during the call, on this thread's own windows.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(set), LPARAM(hidden as isize)) }.ok().ok();
}

/// The title bar, its words and the edge of the window, as `0xRRGGBB`. Windows 10 keeps its own.
pub fn paint_frame(card: u32, text: u32, edge: u32) {
    unsafe extern "system" fn set(window: HWND, colors: LPARAM) -> BOOL {
        // SAFETY: a window of this thread, and `colors` outlives the call.
        unsafe {
            let colors = &*(colors.0 as *const [(DWMWINDOWATTRIBUTE, u32); 3]);
            for (what, color) in colors {
                DwmSetWindowAttribute(window, *what, (color as *const u32).cast(), 4).ok();
            }
        }
        true.into()
    }
    let color = |rgb: u32| u32::from_be(rgb << 8);
    let colors = [(DWMWA_CAPTION_COLOR, color(card)), (DWMWA_TEXT_COLOR, color(text)), (DWMWA_BORDER_COLOR, color(edge))];
    // SAFETY: `set` runs only during the call, on this thread's own windows.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(set), LPARAM(&raw const colors as isize)) }.ok().ok();
}
