//! Fallback for a computer without a configured Windows Hello verifier.
//! CredUI collects credentials on the secure desktop. A successful prompt
//! alone is not authentication: require a logon token for this process's user.

use std::ffi::c_void;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::HWND;
use windows::Win32::Security::Credentials::*;
use windows::Win32::Security::EqualSid;
use windows::Win32::Security::GetTokenInformation;
use windows::Win32::Security::LOGON32_LOGON_INTERACTIVE;
use windows::Win32::Security::LOGON32_PROVIDER_DEFAULT;
use windows::Win32::Security::LogonUserW;
use windows::Win32::Security::TOKEN_QUERY;
use windows::Win32::Security::TOKEN_USER;
use windows::Win32::Security::TokenUser;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::Threading::OpenProcessToken;
use windows::core::HSTRING;
use windows::core::PCWSTR;
use windows::core::PWSTR;
use windows::core::w;
use zeroize::Zeroize;
use zeroize::Zeroizing;

use crate::Owner;

#[derive(Default)]
struct Packed {
    data: *mut c_void,
    len:  u32,
}

impl Drop for Packed {
    fn drop(&mut self) {
        if !self.data.is_null() {
            // SAFETY: CredUI transfers ownership of exactly len bytes to us.
            unsafe {
                std::slice::from_raw_parts_mut(self.data.cast::<u8>(), self.len as usize).zeroize();
                CoTaskMemFree(Some(self.data));
            }
        }
    }
}

#[derive(Default)]
struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: this owns one handle from OpenProcessToken or LogonUserW.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

impl Token {
    fn user(&self) -> windows::core::Result<Vec<usize>> {
        let mut bytes = 0;
        // SAFETY: query the size first, then use aligned storage for TOKEN_USER
        // and its trailing SID. Never dereference the buffer on failure.
        unsafe {
            let _ = GetTokenInformation(self.0, TokenUser, None, 0, &mut bytes);
            let mut data = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
            GetTokenInformation(self.0, TokenUser, Some(data.as_mut_ptr().cast()), bytes, &mut bytes)?;
            Ok(data)
        }
    }
}

fn verify(packed: &Packed) -> windows::core::Result<()> {
    let mut account = [0u16; 1024];
    let mut domain = [0u16; 512];
    let mut password = Zeroizing::new([0u16; 512]);
    let mut user = [0u16; 1024];
    let mut current = Token::default();
    let mut candidate = Token::default();
    // SAFETY: all output lengths are in UTF-16 units. CredUI terminates
    // the strings on success. Logs and application state never receive them.
    unsafe {
        CredUnPackAuthenticationBufferW(
            CRED_PACK_PROTECTED_CREDENTIALS,
            packed.data,
            packed.len,
            Some(PWSTR(account.as_mut_ptr())),
            &mut (account.len() as u32),
            Some(PWSTR(domain.as_mut_ptr())),
            Some(&mut (domain.len() as u32)),
            Some(PWSTR(password.as_mut_ptr())),
            &mut (password.len() as u32),
        )?;
        if password[0] == 0 || account[0] == 0 {
            return Err(windows::Win32::Foundation::E_ACCESSDENIED.into());
        }
        // Providers can return a separate domain, DOMAIN\name, a UPN, or
        // just the local name. A UPN requires a null domain for LogonUser.
        let name = PCWSTR(account.as_ptr());
        let (name, domain) = if domain[0] != 0 {
            (name, PCWSTR(domain.as_ptr()))
        } else if account.contains(&(b'\\' as u16)) {
            CredUIParseUserNameW(name, &mut user, &mut domain).ok()?;
            (PCWSTR(user.as_ptr()), PCWSTR(domain.as_ptr()))
        } else if account.contains(&(b'@' as u16)) {
            (name, PCWSTR::null())
        } else {
            (name, w!("."))
        };
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut current.0)?;
        LogonUserW(name, domain, PCWSTR(password.as_ptr()), LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, &mut candidate.0)?;
        password.zeroize();
        let a = current.user()?;
        let b = candidate.user()?;
        EqualSid((*a.as_ptr().cast::<TOKEN_USER>()).User.Sid, (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

pub(super) fn confirm(window: HWND, reason: &HSTRING) -> Owner {
    let info = CREDUI_INFOW {
        cbSize: size_of::<CREDUI_INFOW>() as u32,
        hwndParent: window,
        pszCaptionText: w!("Promtuz"),
        pszMessageText: PCWSTR(reason.as_ptr()),
        ..Default::default()
    };
    let mut packed = Packed::default();
    // SAFETY: the strings and output storage live for the synchronous call.
    let status = unsafe {
        CredUIPromptForWindowsCredentialsW(
            Some(&info),
            0,
            &mut 0,
            None,
            0,
            &mut packed.data,
            &mut packed.len,
            None,
            CREDUIWIN_ENUMERATE_CURRENT_USER | CREDUIWIN_SECURE_PROMPT,
        )
    };
    match status {
        0 if !packed.data.is_null() && verify(&packed).is_ok() => Owner::Confirmed,
        n if n == ERROR_CANCELLED.0 => Owner::Cancelled,
        _ => Owner::Unavailable,
    }
}
