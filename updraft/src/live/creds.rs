//! The Gemini API key in Windows Credential Manager (a generic credential,
//! encrypted by Windows for this user). Updraft never prints it, never writes
//! it to a file or the log, and redacts it from every error text.

use windows::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows::Win32::Security::Credentials::{
    CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// The secret stored under `target`, None when there is none.
pub fn read(target: &str) -> Result<Option<String>, String> {
    let t = HSTRING::from(target);
    let mut p: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: CredReadW fills `p` with a block freed by CredFree below.
    unsafe {
        if CredReadW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None, &mut p).is_err() {
            return if GetLastError() == ERROR_NOT_FOUND {
                Ok(None)
            } else {
                Err("Windows Credential Manager could not be read".into())
            };
        }
        let c = &*p;
        let blob = if c.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(p as *const _);
        let s = String::from_utf8(blob).map_err(|_| "the stored key is not text".to_string())?;
        let s = s.trim().to_string();
        Ok((!s.is_empty()).then_some(s))
    }
}

/// Store `secret` under `target` (replaces an older one).
pub fn write(target: &str, secret: &str) -> Result<(), String> {
    let mut t: Vec<u16> = target.encode_utf16().chain([0]).collect();
    let mut user: Vec<u16> = "Updraft".encode_utf16().chain([0]).collect();
    let mut blob = secret.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(t.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    // SAFETY: every pointer in `cred` lives until the call returns.
    let r = unsafe { CredWriteW(&cred, 0) };
    blob.iter_mut().for_each(|b| *b = 0);
    r.map_err(|_| "Windows Credential Manager refused the key".to_string())
}

/// Remove the credential (the tray's "Remove API key"; tests use a throwaway target).
pub fn delete(target: &str) -> Result<(), String> {
    use windows::Win32::Security::Credentials::CredDeleteW;
    let t = HSTRING::from(target);
    // SAFETY: a plain call with a valid string.
    unsafe { CredDeleteW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None) }.map_err(|_| "not found".to_string())
}

/// What Live says when there is no key (never a silent demo).
pub fn no_key_message() -> String {
    format!(
        "Updraft needs your Gemini API key and none is stored. Get one at https://aistudio.google.com/apikey, \
         then right-click the Updraft tray icon and choose \"Gemini API key...\" (or run `updraft.exe --set-gemini-key`). \
         It is kept in Windows Credential Manager as \"{}\". Google's free tier may use your data to improve its products.",
        super::KEY_TARGET
    )
}

/// Ask for the key in a console window of its own, with echo off. The
/// release exe is a GUI app, so the console it was started from keeps
/// reading too; a fresh window avoids that fight.
pub fn prompt_secret(prompt: &str) -> Result<String, String> {
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{
        AllocConsole, CONSOLE_MODE, ENABLE_ECHO_INPUT, FreeConsole, GetConsoleMode, ReadConsoleW, SetConsoleMode,
    };
    // SAFETY: console calls on handles opened here and closed on drop.
    unsafe {
        let _ = FreeConsole();
        AllocConsole().map_err(|_| "cannot open a console window".to_string())?;
        let input = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("CONIN$")
            .map_err(|e| format!("console: {e}"))?;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .open("CONOUT$")
            .map_err(|e| format!("console: {e}"))?;
        let h = HANDLE(input.as_raw_handle());
        let mut mode = CONSOLE_MODE(0);
        let _ = GetConsoleMode(h, &mut mode);
        let _ = SetConsoleMode(h, CONSOLE_MODE(mode.0 & !ENABLE_ECHO_INPUT.0));
        let _ = write!(output, "{prompt}");
        let _ = output.flush();
        let mut buf = vec![0u16; 1024];
        let mut read = 0u32;
        let r = ReadConsoleW(h, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut read, None);
        let _ = SetConsoleMode(h, mode);
        let _ = writeln!(output);
        let s = String::from_utf16_lossy(&buf[..read as usize]).trim().to_string();
        buf.iter_mut().for_each(|c| *c = 0);
        r.map_err(|_| "could not read the key".to_string())?;
        Ok(s)
    }
}

/// Show a line in the prompt window and wait for Enter (so it can be read).
pub fn console_message(text: &str) {
    use std::io::{Read, Write};
    if let Ok(mut out) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        let _ = writeln!(out, "{text}\nPress Enter to close.");
        let _ = out.flush();
        if let Ok(mut i) = std::fs::OpenOptions::new().read(true).write(true).open("CONIN$") {
            let mut b = [0u8; 8];
            let _ = i.read(&mut b);
        }
    }
}

/// A Gemini key looks like `AIza` + 35 URL-safe characters; other shapes
/// are accepted with a warning by the caller.
pub fn looks_like_key(k: &str) -> bool {
    k.len() >= 30 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_throwaway_credential_round_trips() {
        // Never the real Updraft/GEMINI_API_KEY: the no-key path must stay true here.
        let target = format!("Updraft/TEST_ONLY_{}", std::process::id());
        assert_eq!(read(&target).unwrap(), None, "key-not-found is None, not an error");
        write(&target, "test-value-not-a-key").unwrap();
        assert_eq!(read(&target).unwrap().as_deref(), Some("test-value-not-a-key"));
        delete(&target).unwrap();
        assert_eq!(read(&target).unwrap(), None);
        assert!(no_key_message().contains("Gemini API key..."));
        assert!(!no_key_message().contains("AIza"));
        assert!(looks_like_key("AIzaSyA-0123456789abcdefghijklmnopqrstu"));
        assert!(!looks_like_key("short"));
    }
}
