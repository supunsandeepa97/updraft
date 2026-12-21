//! "Gemini API key...": a small native window where the user pastes their
//! own Gemini API key. The key is stored only in Windows Credential Manager
//! (`live::creds`, encrypted by Windows for this user); it is never shown
//! again, written to a file, the config or the log. Modal on the UI thread
//! (its own message loop, like a message box); hidden from screen capture.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, COLOR_WINDOW, CreateFontW, DeleteObject, GetSysColorBrush, HBRUSH, HFONT, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::live::{KEY_TARGET, creds};

/// Where the user gets a key (opened in their browser).
pub const KEY_PAGE: &str = "https://aistudio.google.com/apikey";

const ID_EDIT: i32 = 101;
const ID_SAVE: i32 = 1; // IDOK: Enter
const ID_CANCEL: i32 = 2; // IDCANCEL: Esc
const ID_LINK: i32 = 103;

static OPEN: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
static SAVED: AtomicBool = AtomicBool::new(false);
static EDIT: AtomicIsize = AtomicIsize::new(0);
static ERR: AtomicIsize = AtomicIsize::new(0);

/// What the dialog ended with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyResult {
    Saved,
    Cancelled,
    /// Another copy of the dialog is already open.
    AlreadyOpen,
}

fn hwnd(a: &AtomicIsize) -> HWND {
    HWND(a.load(Ordering::SeqCst) as *mut core::ffi::c_void)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Read the edit control, store the key, wipe every copy. Some(error) keeps the dialog open.
fn save() -> Option<String> {
    let mut buf = [0u16; 512];
    // SAFETY: our own edit control and a sized buffer.
    let n = unsafe { GetWindowTextW(hwnd(&EDIT), &mut buf) }.max(0) as usize;
    let mut key = String::from_utf16_lossy(&buf[..n]);
    buf.iter_mut().for_each(|c| *c = 0);
    let trimmed = key.trim().to_string();
    // SAFETY: wipes our own edit control.
    unsafe {
        let _ = SetWindowTextW(hwnd(&EDIT), w!(""));
    }
    let r = if trimmed.is_empty() {
        Some("Paste your key first.".to_string())
    } else if !creds::looks_like_key(&trimmed) {
        Some("That does not look like a Gemini API key. Copy it again from the page.".into())
    } else {
        creds::write(KEY_TARGET, &trimmed).err()
    };
    // Plain Strings cannot be zeroed reliably; overwrite what we can.
    // SAFETY: the bytes stay valid UTF-8 (ASCII zeros).
    unsafe {
        key.as_bytes_mut().iter_mut().for_each(|b| *b = 0);
    }
    let mut t = trimmed;
    // SAFETY: as above.
    unsafe {
        t.as_bytes_mut().iter_mut().for_each(|b| *b = 0);
    }
    r
}

fn set_error(msg: &str) {
    let m = wide(msg);
    // SAFETY: our own static control.
    unsafe {
        let _ = SetWindowTextW(hwnd(&ERR), PCWSTR(m.as_ptr()));
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as i32;
            let code = ((wp.0 >> 16) & 0xFFFF) as u32;
            match id {
                ID_SAVE => match save() {
                    None => {
                        SAVED.store(true, Ordering::SeqCst);
                        DONE.store(true, Ordering::SeqCst);
                    }
                    Some(e) => set_error(&e),
                },
                ID_CANCEL => DONE.store(true, Ordering::SeqCst),
                ID_LINK if code == STN_CLICKED => {
                    let _ = crate::winsys::shell_open(KEY_PAGE);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            DONE.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        // SAFETY: default handling for our own window.
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Show the dialog and wait for Save or Cancel. `first_run` words the
/// header for a PC with no key yet.
pub fn ask(owner: Option<HWND>, first_run: bool) -> KeyResult {
    if OPEN.swap(true, Ordering::SeqCst) {
        return KeyResult::AlreadyOpen;
    }
    DONE.store(false, Ordering::SeqCst);
    SAVED.store(false, Ordering::SeqCst);
    // SAFETY: Win32 window creation and a local message loop on the UI thread;
    // every handle is ours and destroyed before return.
    let r = unsafe { run(owner, first_run) };
    OPEN.store(false, Ordering::SeqCst);
    r
}

unsafe fn run(owner: Option<HWND>, first_run: bool) -> KeyResult {
    // SAFETY: see `ask`.
    unsafe {
        let inst = GetModuleHandleW(None).map(|m| windows::Win32::Foundation::HINSTANCE(m.0)).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetSysColorBrush(COLOR_WINDOW).0),
            lpszClassName: w!("UpdraftKeyDialog"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let dpi = GetDpiForSystem().max(96) as i32;
        let s = |v: i32| v * dpi / 96;
        let (cw, ch) = (s(460), s(214));
        // The window size for that client area, centred on the primary monitor.
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
        let _ = AdjustWindowRectEx(&mut rc, style, false, WS_EX_DLGMODALFRAME);
        let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let dlg = match CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_TOPMOST,
            w!("UpdraftKeyDialog"),
            w!("Updraft: Gemini API key"),
            style,
            (sw - ww) / 2,
            (sh - wh) / 3,
            ww,
            wh,
            owner,
            None,
            Some(inst),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return KeyResult::Cancelled,
        };
        let face = wide("Segoe UI");
        let font: HFONT = CreateFontW(
            -s(13), 0, 0, 0, 400, 0, 0, 0, Default::default(), Default::default(), Default::default(),
            CLEARTYPE_QUALITY, 0, PCWSTR(face.as_ptr()),
        );
        let link_font: HFONT = CreateFontW(
            -s(13), 0, 0, 0, 400, 0, 1, 0, Default::default(), Default::default(), Default::default(),
            CLEARTYPE_QUALITY, 0, PCWSTR(face.as_ptr()),
        );
        let child = |class: PCWSTR, text: &str, st: u32, x: i32, y: i32, w_: i32, h_: i32, id: i32, ex: u32| {
            let t = wide(text);
            let c = CreateWindowExW(
                WINDOW_EX_STYLE(ex),
                class,
                PCWSTR(t.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(st),
                x,
                y,
                w_,
                h_,
                Some(dlg),
                Some(HMENU(id as isize as *mut core::ffi::c_void)),
                Some(inst),
                None,
            )
            .unwrap_or_default();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            c
        };
        let intro = if first_run {
            "Updraft runs on Google Gemini with your own free API key. Paste it here; \
             it stays on this PC in Windows Credential Manager and goes only to Google."
        } else {
            "Paste a new Gemini API key. It replaces the stored one and stays on this PC \
             in Windows Credential Manager; it goes only to Google."
        };
        const ES_PASSWORD: u32 = 0x0020;
        const ES_AUTOHSCROLL: u32 = 0x0080;
        const SS_NOTIFY: u32 = 0x0100;
        const BS_DEFPUSHBUTTON: u32 = 0x0001;
        child(w!("STATIC"), intro, 0, s(16), s(14), s(428), s(40), -1, 0);
        let link = child(w!("STATIC"), "Get a free key at aistudio.google.com/apikey", SS_NOTIFY, s(16), s(60), s(428), s(20), ID_LINK, 0);
        SendMessageW(link, WM_SETFONT, Some(WPARAM(link_font.0 as usize)), Some(LPARAM(1)));
        let edit = child(
            w!("EDIT"),
            "",
            ES_PASSWORD | ES_AUTOHSCROLL | WS_TABSTOP.0 | WS_BORDER.0,
            s(16),
            s(88),
            s(428),
            s(26),
            ID_EDIT,
            0,
        );
        EDIT.store(edit.0 as isize, Ordering::SeqCst);
        let err = child(w!("STATIC"), "", 0, s(16), s(120), s(428), s(36), -1, 0);
        ERR.store(err.0 as isize, Ordering::SeqCst);
        child(w!("BUTTON"), "Save", BS_DEFPUSHBUTTON | WS_TABSTOP.0, s(268), s(168), s(84), s(30), ID_SAVE, 0);
        child(w!("BUTTON"), "Cancel", WS_TABSTOP.0, s(360), s(168), s(84), s(30), ID_CANCEL, 0);
        // Never in a screenshot (Live's own video included).
        let _ = super::overlay::exclude_from_capture(dlg);
        if let Some(o) = owner {
            let _ = EnableWindow(o, false);
        }
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(Some(edit));
        let mut msg = MSG::default();
        while !DONE.load(Ordering::SeqCst) {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                0 => {
                    // WM_QUIT: hand it back to the outer loop.
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                -1 => break,
                _ => {}
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // The edit control's text is wiped in save(); wipe it on cancel too.
        let _ = SetWindowTextW(edit, w!(""));
        if let Some(o) = owner {
            let _ = EnableWindow(o, true);
        }
        let _ = DestroyWindow(dlg);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(link_font.0));
        EDIT.store(0, Ordering::SeqCst);
        ERR.store(0, Ordering::SeqCst);
        if SAVED.load(Ordering::SeqCst) { KeyResult::Saved } else { KeyResult::Cancelled }
    }
}
