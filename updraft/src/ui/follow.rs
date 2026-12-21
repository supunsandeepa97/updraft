//! Marks follow their windows: a cheap per-frame window check (moved,
//! resized, minimized, cloaked, gone, covered) on the UI thread, and a
//! worker thread with its own UI Automation reader that re-finds elements
//! by selector (on a resize, else at most every 500 ms). The UI thread never
//! waits for UIA and never holds `State` while it runs.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, WindowFromPoint,
};

/// What the per-frame check saw of a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Win {
    /// Its rect in screen px (x y w h).
    At([f64; 4]),
    /// Minimized, cloaked or closed.
    Gone,
}

fn h(hwnd: isize) -> HWND {
    HWND(hwnd as *mut std::ffi::c_void)
}

pub fn window(hwnd: isize) -> Win {
    let w = h(hwnd);
    // SAFETY: plain queries on a window handle (an invalid one just fails).
    unsafe {
        if !IsWindow(Some(w)).as_bool() || IsIconic(w).as_bool() {
            return Win::Gone;
        }
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4).is_ok() && cloaked != 0 {
            return Win::Gone;
        }
        let mut r = RECT::default();
        if GetWindowRect(w, &mut r).is_err() {
            return Win::Gone;
        }
        Win::At([r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64])
    }
}

/// Another app's window is over this screen point (ours never count).
pub fn covered(hwnd: isize, x: f64, y: f64) -> bool {
    // SAFETY: plain queries.
    unsafe {
        let top = WindowFromPoint(POINT { x: x as i32, y: y as i32 });
        if top.0.is_null() {
            return false;
        }
        let root = GetAncestor(top, GA_ROOT);
        if root.0 as isize == hwnd {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        pid != std::process::id() && {
            // A child or owned popup of the target (a menu, a tooltip) is the app's own.
            let mut tpid = 0u32;
            GetWindowThreadProcessId(h(hwnd), Some(&mut tpid));
            pid != tpid
        }
    }
}

/// One re-find request: the window and its marks' selectors.
pub struct Ask {
    pub hwnd: isize,
    pub sels: Vec<(u32, (String, String, String))>,
}

/// The worker's answer: a mark id and where its element is now (screen px), if found.
pub type Found = Vec<(u32, Option<[f64; 4]>)>;

pub struct Resolver {
    tx: Sender<Ask>,
    rx: Receiver<Found>,
    pub busy: bool,
}

impl Resolver {
    pub fn start() -> Resolver {
        let (tx, ask_rx) = channel::<Ask>();
        let (found_tx, rx) = channel::<Found>();
        let _ = std::thread::Builder::new().name("updraft-follow".into()).spawn(move || worker(ask_rx, found_tx));
        Resolver { tx, rx, busy: false }
    }

    pub fn ask(&mut self, a: Ask) {
        if !self.busy && self.tx.send(a).is_ok() {
            self.busy = true;
        }
    }

    /// An answer, if one came.
    pub fn take(&mut self) -> Option<Found> {
        match self.rx.try_recv() {
            Ok(f) => {
                self.busy = false;
                Some(f)
            }
            Err(TryRecvError::Disconnected) => {
                self.busy = false;
                None
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

fn worker(rx: Receiver<Ask>, tx: Sender<Found>) {
    // Its own COM apartment (MTA) and its own UIA reader.
    if freefall_windows::win::init().is_err() {
        return;
    }
    let mut obs = match crate::observe::Observer::new() {
        Ok(o) => o,
        Err(_) => {
            // No UIA: answer "not looked" (nothing hides) for every request.
            for _ in rx {
                let _ = tx.send(Vec::new());
            }
            return;
        }
    };
    for a in rx {
        let _ = tx.send(find(&mut obs, &a));
    }
}

fn find(obs: &mut crate::observe::Observer, a: &Ask) -> Found {
    let Some(fg) = crate::winsys::window_of(a.hwnd) else {
        return a.sels.iter().map(|(id, _)| (*id, None)).collect();
    };
    let Some(b) = fg.binding else {
        return Vec::new();
    };
    let m = obs.mapping_for(&fg, 1568);
    let (table, _) = obs.table(b, m.region, m.frame, 150);
    let [rx, ry, rw, rh] = m.region;
    let (fw, fh) = (m.frame[0].max(1) as f64, m.frame[1].max(1) as f64);
    a.sels
        .iter()
        .map(|(id, (role, aid, name))| {
            let sel = crate::memory::Sel { role: role.clone(), id: aid.clone(), name: name.clone() };
            let rect = crate::memory::find(&table, &sel)
                .and_then(|n| table.iter().find(|e| e.n == Some(n)))
                .map(|e| {
                    [
                        rx + e.x as f64 * rw / fw,
                        ry + e.y as f64 * rh / fh,
                        e.w as f64 * rw / fw,
                        e.h as f64 * rh / fh,
                    ]
                });
            (*id, rect)
        })
        .collect()
}
