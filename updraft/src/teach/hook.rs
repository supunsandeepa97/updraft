//! The recording hooks: a second, Updraft-owned pair of low-level hooks
//! (WH_MOUSE_LL, WH_KEYBOARD_LL), installed only while recording, on a
//! thread of their own with a message loop. The takeover monitor's hooks
//! carry no point, button or key, so they cannot be reused.
//!
//! The hook procedures do the least possible: copy the event into a channel
//! and pass it on (`CallNextHookEx`); never UIA work (Windows drops a
//! low-level hook that takes more than about 300 ms). Updraft's own
//! injected input (`EVENT_TAG`) is dropped here. Dropping `Hooks` unhooks.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use freefall_client_core::safety::EVENT_TAG;
use freefall_windows::hooks::{Pumped, pumped};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
};

use super::Button;

/// One event as the hook saw it (physical pixels, seconds).
#[derive(Clone, Debug, PartialEq)]
pub enum Raw {
    Down { x: f64, y: f64, button: Button, t: f64 },
    Up { x: f64, y: f64, button: Button, t: f64 },
    Wheel { x: f64, y: f64, delta: i32, t: f64 },
    KeyDown { vk: u32, t: f64 },
    KeyUp { vk: u32, t: f64 },
}

static SINK: Mutex<Option<Sender<Raw>>> = Mutex::new(None);

/// A new channel for this recording: the hooks (and the test feed) write to it.
pub fn open_sink() -> Receiver<Raw> {
    let (tx, rx) = channel();
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    rx
}

pub fn close_sink() {
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Send one event into the recording (the hooks, and `--teach-test`'s
/// synthetic feed: no real input is made).
pub fn feed(r: Raw) {
    if let Ok(g) = SINK.lock()
        && let Some(tx) = g.as_ref()
    {
        let _ = tx.send(r);
    }
}

/// Map a mouse hook message to an event. Pure (tested).
pub fn mouse_event(msg: u32, x: i32, y: i32, data: u32, extra: usize, time_ms: u32) -> Option<Raw> {
    if extra as i64 == EVENT_TAG {
        return None;
    }
    let (x, y, t) = (x as f64, y as f64, time_ms as f64 / 1000.0);
    Some(match msg {
        0x0201 => Raw::Down { x, y, button: Button::Left, t },
        0x0202 => Raw::Up { x, y, button: Button::Left, t },
        0x0204 => Raw::Down { x, y, button: Button::Right, t },
        0x0205 => Raw::Up { x, y, button: Button::Right, t },
        0x0207 => Raw::Down { x, y, button: Button::Middle, t },
        0x0208 => Raw::Up { x, y, button: Button::Middle, t },
        0x020A => Raw::Wheel { x, y, delta: (data >> 16) as u16 as i16 as i32, t },
        _ => return None,
    })
}

/// Map a keyboard hook message to an event. Pure (tested).
pub fn key_event(msg: u32, vk: u32, extra: usize, time_ms: u32) -> Option<Raw> {
    if extra as i64 == EVENT_TAG {
        return None;
    }
    let t = time_ms as f64 / 1000.0;
    match msg {
        0x0100 | 0x0104 => Some(Raw::KeyDown { vk, t }),
        0x0101 | 0x0105 => Some(Raw::KeyUp { vk, t }),
        _ => None,
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if let Some(r) = key_event(wparam.0 as u32, k.vkCode, k.dwExtraInfo, k.time) {
            feed(r);
        }
    }
    // SAFETY: the event always goes on; recording never swallows input.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to an MSLLHOOKSTRUCT.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if let Some(r) = mouse_event(wparam.0 as u32, m.pt.x, m.pt.y, m.mouseData, m.dwExtraInfo, m.time) {
            feed(r);
        }
    }
    // SAFETY: as above.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The installed hooks; dropping this unhooks them and ends their thread.
pub struct Hooks {
    thread: u32,
}

impl Hooks {
    pub fn install() -> Result<Hooks, String> {
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        std::thread::Builder::new()
            .name("updraft-teach-hooks".into())
            .spawn(move || {
                // SAFETY: the hooks are installed and removed on this thread,
                // which runs the message loop they need.
                unsafe {
                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                    let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                    let (kb, ms) = match (kb, ms) {
                        (Ok(kb), Ok(ms)) => (kb, ms),
                        (kb, ms) => {
                            if let Ok(h) = kb {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            if let Ok(h) = ms {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            let _ = ready_tx.send(Err("the recording hooks could not be installed".into()));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                    let mut msg = MSG::default();
                    while let Pumped::Message = pumped(GetMessageW(&mut msg, None, 0, 0).0) {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                }
            })
            .map_err(|e| format!("teach hooks: {e}"))?;
        let thread = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "the recording hooks did not start".to_string())??;
        Ok(Hooks { thread })
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: ends the hook thread's message loop; it unhooks itself.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_messages_map_to_events_and_own_input_is_dropped() {
        assert_eq!(
            mouse_event(0x0201, 10, 20, 0, 0, 1500),
            Some(Raw::Down { x: 10.0, y: 20.0, button: Button::Left, t: 1.5 })
        );
        assert_eq!(
            mouse_event(0x0205, 1, 2, 0, 0, 0),
            Some(Raw::Up { x: 1.0, y: 2.0, button: Button::Right, t: 0.0 })
        );
        // Wheel delta is the signed high word: -120 is a notch down.
        let down = (-120i16 as u16 as u32) << 16;
        assert_eq!(mouse_event(0x020A, 0, 0, down, 0, 0), Some(Raw::Wheel { x: 0.0, y: 0.0, delta: -120, t: 0.0 }));
        assert_eq!(mouse_event(0x0200, 0, 0, 0, 0, 0), None, "moves are not recorded");
        assert_eq!(mouse_event(0x0201, 0, 0, 0, EVENT_TAG as usize, 0), None, "Updraft's own input");
        assert_eq!(key_event(0x0104, 0x53, 0, 2000), Some(Raw::KeyDown { vk: 0x53, t: 2.0 }));
        assert_eq!(key_event(0x0101, 0x53, 0, 0), Some(Raw::KeyUp { vk: 0x53, t: 0.0 }));
        assert_eq!(key_event(0x0100, 0x53, EVENT_TAG as usize, 0), None);
    }
}
