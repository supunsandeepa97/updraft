//! Watch and teach, the UI side: start (tray, "watch me", the Live tool),
//! Ctrl+Alt+Space pause while recording, "done" / the stop button / the
//! tray to finish, and the review card window (name, steps, Keep text, the
//! check, Save / Discard). The drawing is in `teach_ui`.

use std::cell::RefCell;
use std::time::Instant;

use serde_json::json;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::teach_ui::{self, Hit};
use super::{MAIN, Tone, hwnd, kick, overlay, refresh, say, state};
use crate::log::{Log, runs_dir};
use crate::teach::{self, Review, session};

/// Ctrl+Alt+Space: pause / resume, registered only while recording.
pub const HOTKEY_TEACH: i32 = 4;
const TIMER_CARET: usize = 21;

struct Card {
    hwnd: HWND,
    rv: Review,
    scroll: usize,
    hover: Option<Hit>,
    caret: bool,
    note: String,
    esc_at: Option<Instant>,
    scale: f32,
}

thread_local! {
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
}

/// Text (or a start) waiting for the UI thread.
static POSTED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// From any thread: handle `text` on the UI thread ("" with via "live": start).
pub fn post_text(text: String, via: &str) {
    POSTED.lock().unwrap_or_else(|e| e.into_inner()).push((text, via.to_string()));
    // SAFETY: posting to our own main window.
    unsafe {
        let _ = PostMessageW(Some(hwnd(&MAIN)), super::WM_TEACH, WPARAM(0), LPARAM(0));
    }
}

/// The Live tool `teach_start` (any thread). False: Updraft's UI is not running.
pub fn post_start(via: &str) -> bool {
    if hwnd(&MAIN).0.is_null() {
        return false;
    }
    post_text(String::new(), via);
    true
}

/// WM_TEACH on the UI thread.
pub fn on_post() {
    let items: Vec<(String, String)> = std::mem::take(&mut *POSTED.lock().unwrap_or_else(|e| e.into_inner()));
    for (t, via) in items {
        if t.is_empty() {
            start(&via);
        } else {
            text(&t, &via);
        }
    }
}

/// Called from the teach worker on every change: redraw the overlay.
fn changed() {
    kick();
}

fn block_list() -> Vec<String> {
    state().cfg.block_list.clone()
}

/// Start watching (`via`: tray, typed, voice, live). Runs on the UI thread.
pub fn start(via: &str) {
    if session::active() {
        let mut st = state();
        say(&mut st, "I'm already watching. Say \u{201C}done\u{201D} when you finish.".into(), Tone::Waiting);
        drop(st);
        refresh();
        return;
    }
    if state().running {
        let mut st = state();
        say(&mut st, "Finish or stop the running job first, then say \u{201C}watch me\u{201D}.".into(), Tone::Waiting);
        drop(st);
        refresh();
        return;
    }
    if CARD.with(|c| c.borrow().is_some()) {
        return;
    }
    match session::start(block_list(), via, true, changed) {
        Ok(()) => {
            // SAFETY: our own window's hotkey.
            let key = unsafe {
                RegisterHotKey(Some(hwnd(&MAIN)), HOTKEY_TEACH, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32)
            }
            .is_ok();
            let mut st = state();
            st.teach_key = key;
            let msg = if key {
                "Watching: do the job once, then say \u{201C}done\u{201D}. Ctrl+Alt+Space pauses."
            } else {
                "Watching: do the job once, then say \u{201C}done\u{201D}. Ctrl+Alt+Space is taken by another app: pause from the tray."
            };
            say(&mut st, msg.into(), Tone::Working);
        }
        Err(e) => {
            let mut st = state();
            say(&mut st, e, Tone::Error);
        }
    }
    refresh();
    kick();
}

fn unhook_key() {
    // SAFETY: our own window's hotkey (failing when not registered is fine).
    let _ = unsafe { UnregisterHotKey(Some(hwnd(&MAIN)), HOTKEY_TEACH) };
    state().teach_key = false;
}

pub fn toggle_pause() {
    if let Some(on) = session::toggle_pause() {
        let mut st = state();
        let msg = if on { "Paused: nothing is recorded" } else { "Watching again" };
        say(&mut st, msg.into(), Tone::Waiting);
    }
    refresh();
    kick();
}

/// "done", the stop button, the tray: hooks off, then the review card.
pub fn finish() {
    unhook_key();
    let Some((res, _log)) = session::finish() else { return };
    match res {
        Ok(rv) => open_card(rv),
        Err(e) => {
            let mut st = state();
            say(&mut st, e, Tone::Waiting);
        }
    }
    refresh();
    kick();
}

pub fn cancel(why: &str) {
    unhook_key();
    session::cancel(why);
    let mut st = state();
    say(&mut st, "Stopped watching; nothing was kept.".into(), Tone::Waiting);
    drop(st);
    refresh();
    kick();
}

/// The 250 ms tick: Esc twice or too many steps end the recording.
pub fn tick() {
    if let Some(v) = session::view() {
        if v.cancelled {
            cancel("esc twice");
        } else if v.too_long {
            finish();
        }
    }
}

/// Typed or spoken text while (or to start) watching. True: handled.
pub fn text(t: &str, via: &str) -> bool {
    if session::active() {
        if teach::is_done_phrase(t) {
            finish();
            return true;
        }
        if teach::is_keep_phrase(t) {
            let ok = session::keep_last_text();
            let mut st = state();
            let msg = if ok {
                "I'll keep that text (you can untick it on the card)."
            } else {
                "There is no typing I can keep there (passwords are never kept)."
            };
            say(&mut st, msg.into(), Tone::Waiting);
            drop(st);
            refresh();
            return true;
        }
        let low = t.trim().trim_end_matches(['.', '!']).to_lowercase();
        if low == "pause" || low == "resume" {
            toggle_pause();
            return true;
        }
        if low == "cancel" || low == "stop" {
            cancel("said");
            return true;
        }
        let mut st = state();
        say(&mut st, "I'm watching. Say \u{201C}done\u{201D} when the job is finished.".into(), Tone::Waiting);
        drop(st);
        refresh();
        return true;
    }
    if teach::is_start_phrase(t) {
        start(via);
        return true;
    }
    false
}

// ------------------------------------------------------------------ the review card

fn card_size(rv: &Review, scroll: usize, scale: f32) -> (i32, i32) {
    let l = teach_ui::layout(rv.steps.len(), scroll, &teach_ui::keep_flags(rv));
    ((teach_ui::CARD_W * scale).round() as i32, (l.h * scale).round() as i32)
}

fn open_card(rv: Review) {
    // SAFETY: Win32 window creation on the UI thread; every handle is ours.
    unsafe {
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .map(|m| windows::Win32::Foundation::HINSTANCE(m.0))
            .unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(card_proc),
            hInstance: inst,
            lpszClassName: w!("UpdraftTeachReview"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let mon = overlay::primary();
        let scale = mon.scale;
        let (w, h) = card_size(&rv, 0, scale);
        let wr = mon.work;
        let x = wr.left + (wr.right - wr.left - w) / 2;
        let y = wr.top + ((wr.bottom - wr.top - h) / 2).max(0);
        let Ok(hw) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("UpdraftTeachReview"),
            w!("Save what you showed me"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(inst),
            None,
        ) else {
            return;
        };
        let round = windows::Win32::Graphics::Dwm::DWMWCP_ROUND;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hw,
            windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const std::ffi::c_void,
            std::mem::size_of_val(&round) as u32,
        );
        let n = rv.steps.len();
        CARD.with(|c| {
            *c.borrow_mut() = Some(Card {
                hwnd: hw,
                rv,
                scroll: 0,
                hover: None,
                caret: true,
                note: String::new(),
                esc_at: None,
                scale,
            })
        });
        let _ = ShowWindow(hw, SW_SHOW);
        let _ = SetForegroundWindow(hw);
        SetTimer(Some(hw), TIMER_CARET, 530, None);
        Log::new(Some(runs_dir())).record("teach.review", json!({"steps": n}));
    }
}

fn close_card(saved: bool) {
    let card = CARD.with(|c| c.borrow_mut().take());
    if let Some(mut c) = card {
        if !saved {
            c.rv.wipe();
            Log::new(Some(runs_dir())).record("teach.discard", json!({"why": "card", "steps": c.rv.steps.len()}));
        }
        // SAFETY: our own window.
        unsafe {
            let _ = KillTimer(Some(c.hwnd), TIMER_CARET);
            let _ = DestroyWindow(c.hwnd);
        }
    }
}

fn save() {
    let res = CARD.with(|c| {
        let c = c.borrow();
        let c = c.as_ref()?;
        Some((c.rv.to_routine(&crate::memory::today()), c.rv.clone()))
    });
    let Some((res, rv)) = res else { return };
    let r = match res {
        Ok(r) => r,
        Err(e) => return set_note(format!("Can't save yet: {e}.")),
    };
    let (name, checked, n) = (r.name.clone(), r.checked(), r.steps.iter().filter(|s| !s.check).count());
    let kept = rv.steps.iter().filter(|s| s.keep && s.can_keep()).count();
    match crate::memory::save_taught(r) {
        Ok(_) => {
            Log::new(Some(runs_dir())).record(
                "teach.save",
                json!({"steps": n, "checked": checked, "kept_text": kept}),
            );
            close_card(true);
            let mut st = state();
            let msg = if checked {
                format!(
                    "Saved \u{201C}{name}\u{201D}. Say \u{201C}run {name}\u{201D}: the first time I only show it on screen, then ask before doing it for real."
                )
            } else {
                format!(
                    "Saved \u{201C}{name}\u{201D} with no check: \u{201C}run {name}\u{201D} shows the steps on screen, it doesn't do them."
                )
            };
            say(&mut st, msg, Tone::Done);
            drop(st);
            refresh();
        }
        Err(e) => set_note(format!("Can't save: {e}.")),
    }
}

fn set_note(n: String) {
    CARD.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.note = n;
            // SAFETY: our own window.
            let _ = unsafe { InvalidateRect(Some(c.hwnd), None, false) };
        }
    });
}

/// Edit the card; resize the window when its height changes.
fn edit(f: impl FnOnce(&mut Card)) {
    CARD.with(|c| {
        let mut b = c.borrow_mut();
        let Some(c) = b.as_mut() else { return };
        let before = card_size(&c.rv, c.scroll, c.scale);
        f(c);
        let max = c.rv.steps.len().saturating_sub(teach_ui::ROWS_SHOWN);
        c.scroll = c.scroll.min(max);
        let after = card_size(&c.rv, c.scroll, c.scale);
        // SAFETY: our own window.
        unsafe {
            if before != after {
                let mut r = RECT::default();
                let _ = GetWindowRect(c.hwnd, &mut r);
                let _ = SetWindowPos(c.hwnd, None, r.left, r.top, after.0, after.1, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let _ = InvalidateRect(Some(c.hwnd), None, false);
        }
    });
}

fn hit_at(lp: LPARAM) -> Option<Hit> {
    let (x, y) = super::lparam_xy(lp);
    CARD.with(|c| {
        let b = c.borrow();
        let c = b.as_ref()?;
        let l = teach_ui::layout(c.rv.steps.len(), c.scroll, &teach_ui::keep_flags(&c.rv));
        teach_ui::hit(&l, x as f32 / c.scale, y as f32 / c.scale)
    })
}

fn click(h: Hit) {
    match h {
        Hit::Save => save(),
        Hit::Discard => {
            close_card(false);
            let mut st = state();
            say(&mut st, "Discarded; nothing was kept.".into(), Tone::Waiting);
            drop(st);
            refresh();
        }
        Hit::Up(i) => edit(|c| c.rv.move_up(i)),
        Hit::Down(i) => edit(|c| c.rv.move_down(i)),
        Hit::Delete(i) => edit(|c| c.rv.delete(i)),
        Hit::Keep(i) => edit(|c| {
            c.rv.toggle_keep(i);
        }),
        Hit::Check => edit(|c| c.rv.check_on = !c.rv.check_on),
        Hit::Name => {}
    }
}

unsafe extern "system" fn card_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: standard window procedure on our own window.
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(h, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                CARD.with(|c| {
                    if let Some(c) = c.borrow().as_ref() {
                        let dpi = 96.0 * c.scale;
                        overlay::paint_with(hdc, rc.right, rc.bottom, dpi, |p| {
                            teach_ui::draw_review(p, &c.rv, c.scroll, c.hover, c.caret, &c.note)
                        });
                    }
                });
                let _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_TIMER if wp.0 == TIMER_CARET => {
                edit(|c| c.caret = !c.caret);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let hit = hit_at(lp);
                let changed = CARD.with(|c| {
                    let mut b = c.borrow_mut();
                    let Some(c) = b.as_mut() else { return false };
                    let ch = c.hover != hit;
                    c.hover = hit;
                    ch
                });
                if changed {
                    let _ = InvalidateRect(Some(h), None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(hit) = hit_at(lp) {
                    click(hit);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xFFFF) as i16;
                edit(|c| {
                    if delta < 0 {
                        c.scroll += 1;
                    } else {
                        c.scroll = c.scroll.saturating_sub(1);
                    }
                });
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 == 0x0D => {
                save();
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 == 0x1B => {
                // Esc twice discards (one Esc only warns: the card holds the steps).
                let twice = CARD.with(|c| {
                    let mut b = c.borrow_mut();
                    let Some(c) = b.as_mut() else { return false };
                    let t = c.esc_at.is_some_and(|t| t.elapsed().as_secs_f64() < 1.2);
                    c.esc_at = Some(Instant::now());
                    t
                });
                if twice {
                    click(Hit::Discard);
                } else {
                    set_note("Press Esc again to discard these steps.".into());
                }
                LRESULT(0)
            }
            WM_CHAR => {
                let ch = char::from_u32(wp.0 as u32).unwrap_or('\0');
                edit(|c| {
                    c.caret = true;
                    c.note.clear();
                    if ch == '\u{8}' {
                        c.rv.name.pop();
                    } else if !ch.is_control() && c.rv.name.chars().count() < 60 {
                        c.rv.name.push(ch);
                    }
                });
                LRESULT(0)
            }
            WM_DESTROY => LRESULT(0),
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

/// Whether the review card is open (demo and tests).
#[allow(dead_code)]
pub fn card_open() -> bool {
    CARD.with(|c| c.borrow().is_some())
}

/// For the bar's stop button while watching: finish instead of stopping.
pub fn watching() -> bool {
    session::active()
}

// ------------------------------------------------------------------ the live check

/// `--teach-test` (with `--test-lock CalculatorApp.exe`): only when the user
/// has been idle 60 s. Opens its own Calculator, feeds synthetic recorded
/// clicks (1 + 2 =) at the real buttons' centres into the recorder (no
/// input is made or watched), saves the routine, plays it once in Guide,
/// answers "Do it for real" Yes, then replays it in Drive. Writes
/// `teach-test.txt` in the data folder; closes only its own Calculator.
pub fn run_teach_test(cfg: crate::config::Config) -> i32 {
    let run_cfg = cfg.clone();
    super::run_overlay(
        cfg,
        "teach test",
        Box::new(move || {
            use std::io::Write;
            let out_path = crate::config::data_dir().join("teach-test.txt");
            let mut out = std::fs::File::create(&out_path).ok();
            let mut w = |s: String| {
                println!("{s}");
                if let Some(f) = out.as_mut() {
                    let _ = writeln!(f, "{s}");
                }
            };
            teach_test(&run_cfg, &mut w);
            drop(out);
            // A test process: done.
            std::process::exit(0);
        }),
    )
}

fn tick_s() -> f64 {
    // SAFETY: no arguments.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() as f64 / 1000.0 }
}

/// Calculator's buttons by automation id: centre in screen pixels.
fn calc_buttons(h: isize, ids: &[&str]) -> Vec<Option<(f64, f64)>> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    // SAFETY: COM calls on this thread (initialised by the caller).
    unsafe {
        let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            return vec![None; ids.len()];
        };
        let Ok(root) = uia.ElementFromHandle(HWND(h as *mut std::ffi::c_void)) else {
            return vec![None; ids.len()];
        };
        ids.iter()
            .map(|id| {
                let e = find_id(&uia, &root, id)?;
                let r = e.CurrentBoundingRectangle().ok()?;
                Some(((r.left + r.right) as f64 / 2.0, (r.top + r.bottom) as f64 / 2.0))
            })
            .collect()
    }
}

/// What is under a point: the top-level window and the UIA element.
fn probe_point(x: f64, y: f64) -> String {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    let pt = POINT { x: x as i32, y: y as i32 };
    // SAFETY: plain queries.
    unsafe {
        let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
        let el = (|| {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let e = uia.ElementFromPoint(pt).ok()?;
            Some(format!(
                "{:?} type={} pid={} class={:?}",
                e.CurrentName().ok()?.to_string(),
                e.CurrentControlType().ok()?.0,
                e.CurrentProcessId().ok()?,
                e.CurrentClassName().ok()?.to_string()
            ))
        })();
        format!("root {:#x} el {}", root.0 as isize, el.unwrap_or_default())
    }
}

/// The first descendant with this automation id.
fn find_id(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    root: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    id: &str,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    use windows::Win32::UI::Accessibility::TreeScope_Descendants;
    // SAFETY: COM calls on live elements.
    unsafe {
        let all = root.FindAll(TreeScope_Descendants, &uia.CreateTrueCondition().ok()?).ok()?;
        for i in 0..all.Length().ok()? {
            let e = all.GetElement(i).ok()?;
            if e.CurrentAutomationId().is_ok_and(|a| a == id) {
                return Some(e);
            }
        }
        None
    }
}

fn calc_display(h: isize) -> String {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    // SAFETY: COM calls on this thread.
    unsafe {
        let r: Option<String> = (|| {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = uia.ElementFromHandle(HWND(h as *mut std::ffi::c_void)).ok()?;
            let e = find_id(&uia, &root, "CalculatorResults")?;
            Some(e.CurrentName().ok()?.to_string())
        })();
        r.unwrap_or_else(|| "?".into())
    }
}

fn teach_test(cfg: &crate::config::Config, w: &mut dyn FnMut(String)) {
    use crate::teach::Button;
    use crate::teach::hook::{Raw, feed};
    let _ = freefall_windows::win::init();
    let idle = (unsafe { windows::Win32::System::SystemInformation::GetTickCount() })
        .wrapping_sub(super::last_input_tick());
    if idle < 60_000 {
        w(format!("skipped: the user was active {:.0} s ago (needs 60 s idle)", idle as f64 / 1000.0));
        return;
    }
    if crate::winsys::find_app("CalculatorApp.exe").is_some() {
        w("skipped: a Calculator the test did not open is already running".into());
        return;
    }
    crate::memory::set_enabled(true);
    let _ = std::process::Command::new("calc.exe").spawn();
    let mut mine = None;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Some(f) = crate::winsys::find_app("CalculatorApp.exe") {
            mine = Some(f.hwnd);
            break;
        }
    }
    let Some(calc) = mine else {
        w("failed: Calculator did not open".into());
        return;
    };
    std::thread::sleep(std::time::Duration::from_millis(1200));
    crate::winsys::activate(calc);
    std::thread::sleep(std::time::Duration::from_millis(600));
    let ids = ["num1Button", "plusButton", "num2Button", "equalButton"];
    let pts = calc_buttons(calc, &ids);
    w(format!("calculator {calc:#x}; buttons {pts:?}"));
    for p in pts.iter().flatten() {
        w(format!("  at {p:?}: {}", probe_point(p.0, p.1)));
    }
    let cursor0 = crate::winsys::cursor_pos();
    let input0 = super::last_input_tick();
    // Record: synthetic events into the recorder (no hooks, no input).
    if let Err(e) = session::start(block_list(), "test", false, changed) {
        w(format!("failed: start: {e}"));
        close_calc(calc);
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(800));
    for (id, p) in ids.iter().zip(&pts) {
        let Some((x, y)) = *p else {
            w(format!("missing button {id}"));
            continue;
        };
        let t = tick_s();
        feed(Raw::Down { x, y, button: Button::Left, t });
        feed(Raw::Up { x, y, button: Button::Left, t: t + 0.08 });
        std::thread::sleep(std::time::Duration::from_millis(900));
    }
    if let Some(v) = session::view() {
        w(format!("rail: {} steps: {:?}", v.steps, v.chips.iter().map(|c| c.title.clone()).collect::<Vec<_>>()));
    }
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let Some((Ok(mut rv), _)) = session::finish() else {
        w("failed: nothing recorded".into());
        close_calc(calc);
        return;
    };
    rv.name = "add one and two".into();
    let routine = match rv.to_routine(&crate::memory::today()) {
        Ok(r) => r,
        Err(e) => {
            w(format!("failed: save: {e}"));
            close_calc(calc);
            return;
        }
    };
    for s in &routine.steps {
        w(format!("step: {}  exe={:?} sel={}", s.line, s.exe, s.sel.as_ref().map(|x| x.label()).unwrap_or_default()));
    }
    w(format!("saved: {:?} checked={}", crate::memory::save_taught(routine), true));
    Log::new(Some(runs_dir())).record("teach.save", json!({"steps": 4, "test": true}));
    // Guide first: marks on Calculator, then "Do it for real next time?" (the test says Yes).
    let answer = std::thread::spawn(|| {
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if state().pill.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                super::answer(true);
                return true;
            }
        }
        false
    });
    let log = Log::new(Some(runs_dir()));
    let mut surface = super::UiSurface {
        monitor: None,
        arbiter: freefall_client_core::safety::InputArbiter::new(),
        last_esc: None,
        grace: None,
    };
    let mut no_model = |_: &str| -> Result<crate::brain::claude::Claude, String> { Err("no model in the teach test".into()) };
    {
        let mut st = state();
        st.running = true;
        st.mode = crate::config::Mode::Drive;
        super::park_cursor(&mut st);
    }
    refresh();
    let shown0 = calc_display(calc);
    let o = crate::task::run_request(cfg, &mut surface, &log, crate::config::Mode::Drive, "run add one and two", None, &mut no_model);
    w(format!("guide run: {} (display {shown0} -> {})", o.text(), calc_display(calc)));
    w(format!("yes answered by the test: {}", answer.join().unwrap_or(false)));
    std::thread::sleep(std::time::Duration::from_millis(1500));
    // Clear first so the Drive replay shows a fresh result.
    let o = crate::task::run_request(cfg, &mut surface, &log, crate::config::Mode::Drive, "run add one and two", None, &mut no_model);
    w(format!("drive run: {} (display now {})", o.text(), calc_display(calc)));
    state().running = false;
    refresh();
    let cursor1 = crate::winsys::cursor_pos();
    let input1 = super::last_input_tick();
    w(format!(
        "user cursor {cursor0:?} -> {cursor1:?} ({}); last input tick {}",
        if cursor0 == cursor1 { "unchanged" } else { "MOVED" },
        if input0 == input1 { "unchanged (no real input)".to_string() } else { format!("CHANGED {input0} -> {input1}") }
    ));
    std::thread::sleep(std::time::Duration::from_millis(1500));
    close_calc(calc);
}

/// Close only the Calculator this test opened, by its handle.
fn close_calc(h: isize) {
    // SAFETY: posting WM_CLOSE to the window we opened.
    unsafe {
        let _ = PostMessageW(Some(HWND(h as *mut std::ffi::c_void)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}
