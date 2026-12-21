//! The UIA worker for a recording: its own thread (COM, its own
//! `IUIAutomation`). It turns the hooks' raw events into resolved ones and
//! feeds the recorder:
//! - button-down: the window under the point (own or private windows are
//!   never read further), then `ElementFromPoint`, walked up to the first
//!   element with an action pattern, read at once (menus vanish after the
//!   click);
//! - keys: the window in front and the focused element (its role and
//!   whether it is a password field); the character only when it is not
//!   one;
//! - every 250 ms: whether the window in front is private (the pause).
//!
//! Only the exe, role, automation id and (in memory) the name are read;
//! never values, window text or titles beyond the private check.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_CHAR, MapVirtualKeyW};
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};

use super::hook::Raw;
use super::{Elem, Ev, Recorder, private_reason};
use crate::log::Log;
use crate::winsys;

struct Uia {
    uia: IUIAutomation,
}

impl Uia {
    fn new() -> Option<Uia> {
        // SAFETY: COM is initialised on this thread first.
        let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
        Some(Uia { uia })
    }

    fn has_action(e: &IUIAutomationElement) -> bool {
        [
            UIA_InvokePatternId,
            UIA_TogglePatternId,
            UIA_SelectionItemPatternId,
            UIA_ExpandCollapsePatternId,
            UIA_ValuePatternId,
        ]
        .into_iter()
        // SAFETY: a pattern query on a live element.
        .any(|p| unsafe { e.GetCurrentPattern(p) }.is_ok())
    }

    fn describe(e: &IUIAutomationElement, exe: &str) -> Elem {
        // SAFETY: Current* reads on a live element of this thread's client.
        unsafe {
            Elem {
                exe: exe.to_string(),
                role: freefall_windows::uia::role(e.CurrentControlType().map(|c| c.0).unwrap_or(0)).to_string(),
                id: e.CurrentAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                name: e.CurrentName().map(|s| s.to_string()).unwrap_or_default(),
                password: e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false),
                own: false,
                private: None,
            }
        }
    }

    /// Under a click-through layer (Updraft's rail, pill or orb, or another
    /// app's overlay) the hit test lands on that layer: search the app's
    /// window for the smallest element with an action that holds the point.
    fn under_own(&self, root: isize, x: f64, y: f64, exe: &str) -> Option<Elem> {
        use windows::Win32::UI::Accessibility::TreeScope_Descendants;
        // SAFETY: COM calls on live elements of this thread's client.
        unsafe {
            let w = self.uia.ElementFromHandle(windows::Win32::Foundation::HWND(root as *mut std::ffi::c_void)).ok()?;
            let all = w.FindAll(TreeScope_Descendants, &self.uia.CreateTrueCondition().ok()?).ok()?;
            let mut best: Option<(i64, IUIAutomationElement)> = None;
            for i in 0..all.Length().ok()?.min(4000) {
                let Ok(e) = all.GetElement(i) else { continue };
                let Ok(r) = e.CurrentBoundingRectangle() else { continue };
                let (px, py) = (x as i32, y as i32);
                if px < r.left || px >= r.right || py < r.top || py >= r.bottom || !Self::has_action(&e) {
                    continue;
                }
                let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
                if best.as_ref().is_none_or(|(a, _)| area < *a) {
                    best = Some((area, e));
                }
            }
            best.map(|(_, e)| Self::describe(&e, exe))
        }
    }

    /// The element under a point, walked up to one that does something.
    fn at(&self, x: f64, y: f64, exe: &str, root: isize) -> Option<Elem> {
        let p = POINT { x: x.floor() as i32, y: y.floor() as i32 };
        // SAFETY: a hit test and parent walks on live elements.
        unsafe {
            let first = self.uia.ElementFromPoint(p).ok()?;
            // A click-through layer on top (Updraft's own, another app's
            // overlay) takes UIA's hit test but not the click: when the
            // element is not of the window under the point, search that
            // window instead.
            let mut want = 0u32;
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                windows::Win32::Foundation::HWND(root as *mut std::ffi::c_void),
                Some(&mut want),
            );
            if root != 0 && first.CurrentProcessId().is_ok_and(|pid| pid as u32 != want) {
                return self.under_own(root, x, y, exe);
            }
            let walker = self.uia.ControlViewWalker().ok();
            let mut cur = first.clone();
            for _ in 0..6 {
                if Self::has_action(&cur) {
                    return Some(Self::describe(&cur, exe));
                }
                let Some(parent) = walker.as_ref().and_then(|w| w.GetParentElement(&cur).ok()) else { break };
                if parent.CurrentControlType().is_ok_and(|c| c == UIA_WindowControlTypeId) {
                    break;
                }
                cur = parent;
            }
            Some(Self::describe(&first, exe))
        }
    }

    fn focused(&self, exe: &str) -> Option<Elem> {
        // SAFETY: a plain query.
        let e = unsafe { self.uia.GetFocusedElement() }.ok()?;
        Some(Self::describe(&e, exe))
    }
}

/// The top-level window under a point.
fn window_at(x: f64, y: f64) -> Option<winsys::Foreground> {
    // SAFETY: plain queries.
    let h = unsafe {
        let w = WindowFromPoint(POINT { x: x.floor() as i32, y: y.floor() as i32 });
        GetAncestor(w, GA_ROOT)
    };
    winsys::window_of(h.0 as isize)
}

/// Own or private: an element that says only that (nothing else is read).
/// Ok: the app's exe and its window.
#[allow(clippy::result_large_err)]
fn gate(fg: &Option<winsys::Foreground>, block: &[String]) -> Result<(String, isize), Elem> {
    let Some(f) = fg else { return Ok((String::new(), 0)) };
    if f.is_own() {
        return Err(Elem { own: true, ..Default::default() });
    }
    if let Some(app) = private_reason(block, &f.exe, &f.title) {
        return Err(Elem { exe: f.exe_name().to_string(), private: Some(app), ..Default::default() });
    }
    Ok((f.exe_name().to_string(), f.hwnd))
}

/// The worker loop: until `stop`, resolve events and feed the recorder.
/// `changed` is called after every new or changed rail item.
pub fn run(
    rx: Receiver<Raw>,
    rec: Arc<Mutex<Recorder>>,
    block: Vec<String>,
    stop: Arc<AtomicBool>,
    log: Arc<Log>,
    changed: fn(),
) {
    let _ = freefall_windows::win::init();
    let uia = Uia::new();
    let mut shift = false;
    let mut front: Option<Option<String>> = None;
    let mut logged = 0usize;
    let lock = || rec.lock().unwrap_or_else(|e| e.into_inner());
    while !stop.load(Ordering::SeqCst) {
        let raw = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(r) => Some(r),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let seq0 = lock().seq;
        // The window in front: private or not (own windows leave it as is).
        if let Some(f) = winsys::foreground().filter(|f| !f.is_own()) {
            let p = private_reason(&block, &f.exe, &f.title);
            if front.as_ref() != Some(&p) {
                front = Some(p.clone());
                lock().feed(Ev::Front { t: now(), private: p });
            }
        }
        let ev = match raw {
            None => None,
            Some(Raw::Down { x, y, button, t }) => {
                let el = match gate(&window_at(x, y), &block) {
                    Err(e) => Some(e),
                    Ok((exe, root)) => uia.as_ref().and_then(|u| u.at(x, y, &exe, root)),
                };
                Some(Ev::Down { x, y, button, t, el })
            }
            Some(Raw::Up { x, y, button, t }) => Some(Ev::Up { x, y, button, t }),
            Some(Raw::Wheel { x, y, delta, t }) => {
                let el = match gate(&window_at(x, y), &block) {
                    Err(e) => Some(e),
                    Ok((exe, root)) => uia.as_ref().and_then(|u| u.at(x, y, &exe, root)),
                };
                Some(Ev::Wheel { delta, t, el })
            }
            Some(Raw::KeyDown { vk, t }) => {
                if matches!(vk, 0x10 | 0xA0 | 0xA1) {
                    shift = true;
                }
                if super::is_modifier(vk) {
                    Some(Ev::Key { vk, ch: None, t, el: None })
                } else {
                    let el = match gate(&winsys::foreground(), &block) {
                        Err(e) => Some(e),
                        Ok((exe, _)) => uia.as_ref().and_then(|u| u.focused(&exe)),
                    };
                    // The character only outside password fields.
                    let ch = if el.as_ref().is_some_and(|e| e.password || e.own || e.private.is_some()) {
                        None
                    } else {
                        // SAFETY: a pure table lookup (no keyboard state is changed).
                        let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0xFFFF;
                        char::from_u32(c).filter(|c| *c != '\0').map(|c| {
                            if shift { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }
                        })
                    };
                    Some(Ev::Key { vk, ch, t, el })
                }
            }
            Some(Raw::KeyUp { vk, t }) => {
                if matches!(vk, 0x10 | 0xA0 | 0xA1) {
                    shift = false;
                }
                Some(Ev::KeyUp { vk, t })
            }
        };
        let (seq1, n, kind) = {
            let mut r = lock();
            if let Some(ev) = ev {
                r.feed(ev);
            }
            let n = r.step_count();
            (r.seq, n, r.steps().last().map(|s| s.kind()))
        };
        if n > logged {
            logged = n;
            log.record("teach.step", serde_json::json!({"n": n, "kind": kind}));
        }
        if seq1 != seq0 {
            changed();
        }
    }
}

fn now() -> f64 {
    // The hooks' clock (GetTickCount, seconds), so pauses line up with events.
    // SAFETY: no arguments.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() as f64 / 1000.0 }
}

/// Exposed for the session: the same clock as the hook events.
pub fn clock() -> f64 {
    now()
}
