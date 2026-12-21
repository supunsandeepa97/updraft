//! The UI: tray icon, Ctrl+Space command box, Ctrl+Shift+Space voice, the overlay (the orb at the
//! top centre with its task pill, warning pill and subtitles; the AI
//! pointer; answer card, Guide marks, optional edge glow) and the confirm pill. Win32 on
//! the main thread; the overlay is drawn with Direct2D into per-pixel-alpha
//! layered windows (`overlay`, `render`, motion maths in `anim`). A task runs
//! on a thread of its own and talks to the UI through `STATE` and posted
//! messages. Every Updraft window is excluded from screen capture.
//!
//! Live mode (Ctrl+Shift+Space or the tray): the orb shows for as long as
//! Gemini sees the screen and hears the mic (Listening, Thinking, Working,
//! Speaking); the session runs on a thread
//! of its own (`live::session::run`).

pub mod anim;
pub mod demo;
pub mod demo_draw;
pub mod demo_fx;
pub mod demo_teach;
pub mod draw;
pub mod follow;
pub mod toast;
pub mod fx;
pub mod keydlg;
pub mod overlay;
pub mod render;
pub mod teach_ui;
pub mod teach_win;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::safety::{Decision, EVENT_TAG, InputArbiter, UserEventKind};
use freefall_windows::win::monitor::Monitor;
use windows::Win32::Foundation::{
    COLORREF, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreateSolidBrush, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawTextW, EndPaint, GetDC, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow, HBRUSH, HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT, ReleaseDC, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, UnregisterHotKey, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_Y,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::brain::claude::{Spare, find_claude};
use crate::brain::prompt::SYSTEM_PROMPT;
use crate::config::{Config, Mode, config_path, data_dir};
use crate::instant::{self, Instant as InstantCmd};
use crate::live::agent::{Flags, UiNote};
use crate::live::session::{self as live_session, LiveOpts, Show};
use crate::live::{KEY_TARGET, creds};
use crate::log::{Log, runs_dir};
use crate::task::{Note, Outcome, Runner, Surface};
use crate::winsys;
use anim::Tone;
use render::theme;

const WM_TRAY: u32 = WM_APP + 1;
const WM_REFRESH: u32 = WM_APP + 2;
/// Sent by a second launch: open the box so starting the exe always shows something.
const WM_SHOW_BOX: u32 = WM_APP + 3;
/// Start the overlay's animation timer (timers belong to the UI thread).
const WM_GLIDE: u32 = WM_APP + 4;
/// The demo is over.
const WM_DEMO_END: u32 = WM_APP + 5;
/// Watch and teach work for the UI thread (text, or the Live tool's start).
const WM_TEACH: u32 = WM_APP + 6;
/// First start with no Gemini key: open the key dialog.
const WM_KEY_DIALOG: u32 = WM_APP + 7;
const HOTKEY_ID: i32 = 1;
/// Ctrl+Shift+Space: Live on and off.
const HOTKEY_LIVE: i32 = 2;
/// Ctrl+Shift+Y: "Yes" on the confirm pill, registered only while it shows.
const HOTKEY_PILL: i32 = 3;
const TIMER_ID: usize = 1;
/// The overlay's animation frames (16 ms while something moves, 33 ms for loops).
const TIMER_ANIM: usize = 2;
/// The command box's open animation.
const TIMER_BOX: usize = 3;
/// The command box's caret glow (40 ms while it runs).
const TIMER_CARET: usize = 4;
/// How long the AI cursor stays after its last move (then fades out).
const CURSOR_STAYS: Duration = Duration::from_secs(6);

/// Updraft's own pointer on the overlay: where it is about to act (or, in
/// Dry-run, where it would). Separate from the user's mouse. The overlay
/// glides it on a spring; this is only the target.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CursorNote {
    /// Where the first glide starts (the user's mouse).
    from: (f64, f64),
    to: (f64, f64),
    /// A new number for every target.
    seq: u64,
    until: Instant,
}

static CURSOR_SEQ: AtomicU64 = AtomicU64::new(0);

// Edit control colours (COLORREF is 0x00BBGGRR): the box surface and ink.
const fn bgr(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}
const BOX_BG: COLORREF = bgr(theme::BOX_BG);
const INK: COLORREF = bgr(theme::INK);
const INK3: COLORREF = bgr(theme::INK3);

struct Pill {
    line: String,
    reason: String,
    deadline: Instant,
    /// The whole wait, for the draining countdown bar.
    total: Duration,
    tx: Sender<bool>,
}

/// What the task runner asks of the draw toolkit's marks.
#[derive(Clone, Debug)]
pub(super) enum DrawEv {
    Add(Box<crate::drawline::DrawNote>),
    Clear(crate::drawline::Clear),
    /// The task ended: every mark leaves within this many seconds.
    Expire(f64),
}

struct State {
    cfg: Config,
    /// Typed tasks (the command box).
    mode: Mode,
    /// Live sessions: Drive unless chosen otherwise (tray or `live_mode`).
    live_mode: Mode,
    /// The mode the running Live session uses (fixed when it starts).
    live_running_mode: Mode,
    model: String,
    running: bool,
    status: String,
    card: Option<(String, Instant)>,
    /// The card's accent: working (say), done, error.
    card_tone: Tone,
    ring: Option<(f64, f64, Instant)>,
    cursor: Option<CursorNote>,
    /// Draw-toolkit events for the overlay (it owns the marks).
    draw_q: Vec<DrawEv>,
    acting: bool,
    pill: Option<Pill>,
    prev_fg: isize,
    last: Option<(Mode, String)>,
    turns: u32,
    tokens_in: u64,
    tokens_out: u64,
    spare: Spare,
    /// Set while a Live session runs; `end` on it stops the session.
    live: Option<Arc<Flags>>,
    /// The newest Live status line (connecting, hidden screen...).
    live_line: String,
    /// The typed task's title (its request), shown in the task pill.
    title: String,
    /// What the task does now, after the title.
    step: String,
    /// Claude is writing: the orb swirls and a light band sweeps the pointer's drop.
    thinking: bool,
    /// The warning pill's text, until when (None: until cleared).
    warning: Option<(String, Option<Instant>)>,
    /// The subtitle: text, whether it is the user's own words, until when.
    sub: Option<(String, bool, Instant)>,
    /// When Updraft last said something (the orb's Speaking state).
    spoke: Option<Instant>,
    /// Where the agent last worked: the orb follows that monitor.
    work_at: Option<(f64, f64)>,
    /// Watch and teach: Ctrl+Alt+Space is registered while recording.
    teach_key: bool,
    /// The edge glow while working (config `edge_glow`, off by default).
    edge_glow: bool,
    /// The command box shows (the orb shows Idle).
    box_open: bool,
    /// Ctrl+Shift+Space was pressed and Updraft listens (the orb shows Listening).
    hearing: bool,
    /// Summons (start, Ctrl+Shift+Space, voice start) so far and the last
    /// one's time: each plays the orb's birth.
    summon_n: u64,
    summon_at: Option<Instant>,
    /// What the agent does now, in its words: the AI cursor's label.
    doing: String,
    /// Where the last click landed, for the ripple.
    ripple: Option<((f64, f64), Instant)>,
    /// A done (green) or error (red) flash of the AI cursor.
    flash: Option<(Tone, Instant)>,
    /// A refused or failed line: the pointer's ring alone turns red (the orb does not).
    ptr_flash: Option<(Tone, Instant)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);
/// The command box is open while a task runs: the task waits (typing in the
/// box is not a takeover, and Updraft's own box is not the target).
static PAUSED: AtomicBool = AtomicBool::new(false);
/// The user talks after Ctrl+Shift+Space (local speech to text).
static LISTENING: AtomicBool = AtomicBool::new(false);
/// The mic level while listening (f32 bits, 0..1), for the orb.
pub(super) static VOICE_LEVEL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The running typed task acts with Updraft's own pointer only: the user's
/// mouse, keys and window switches are theirs and never stop it.
static OWN_POINTER: AtomicBool = AtomicBool::new(false);
/// Own-pointer mode: Esc twice within this many seconds stops (Esc once is
/// just a key the user typed somewhere).
const OWN_ESC_S: f64 = 0.6;
/// When the box closed, for a short grace (the hand leaving the keyboard).
static RESUMED: Mutex<Option<Instant>> = Mutex::new(None);
/// Corrections typed while a task runs, for its next look.
static CORRECTIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static MAIN: AtomicIsize = AtomicIsize::new(0);
static BOX: AtomicIsize = AtomicIsize::new(0);
static EDIT: AtomicIsize = AtomicIsize::new(0);
static PILL: AtomicIsize = AtomicIsize::new(0);
static EDIT_PROC: AtomicIsize = AtomicIsize::new(0);
static EDIT_FONT: AtomicIsize = AtomicIsize::new(0);
static DARK_BRUSH: AtomicIsize = AtomicIsize::new(0);
static PILL_KEY: AtomicBool = AtomicBool::new(false);
/// Set by `--ui-demo`: the box opens without taking focus and nothing runs.
static DEMO: AtomicBool = AtomicBool::new(false);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.get().expect("state").lock().unwrap_or_else(|p| p.into_inner())
}

fn hwnd(a: &AtomicIsize) -> HWND {
    HWND(a.load(Ordering::SeqCst) as *mut c_void)
}

fn refresh() {
    // SAFETY: posting to our own window; a closed one just fails.
    unsafe {
        let _ = PostMessageW(Some(hwnd(&MAIN)), WM_REFRESH, WPARAM(0), LPARAM(0));
    }
}

/// The orb is summoned (start, Ctrl+Shift+Space, voice start): it plays
/// its birth on the next frame.
fn summon() {
    {
        let mut st = state();
        st.summon_n += 1;
        st.summon_at = Some(Instant::now());
    }
    refresh();
    kick();
}

/// Ask the UI thread to start animating (the overlay picks the pace).
fn kick() {
    // SAFETY: posting to our own main window; it starts the timer.
    unsafe {
        let _ = PostMessageW(Some(hwnd(&MAIN)), WM_GLIDE, WPARAM(0), LPARAM(0));
    }
}

fn set_card(st: &mut State, msg: String, secs: u64, tone: Tone) {
    st.card = Some((msg, Instant::now() + Duration::from_secs(secs)));
    st.card_tone = tone;
}

/// Longer than this, an answer goes in the card; shorter, in the subtitles.
const SUB_MAX_CHARS: usize = 150;

/// Show what Updraft says: subtitles under the orb (two lines at most), or
/// the answer card when it is long.
fn say(st: &mut State, msg: String, tone: Tone) {
    let msg = msg.trim().to_string();
    if msg.is_empty() {
        return;
    }
    let now = Instant::now();
    if msg.chars().count() > SUB_MAX_CHARS {
        set_card(st, msg, 25, tone);
    } else {
        let secs = anim::subtitle_secs(&msg);
        st.sub = Some((msg, false, now + Duration::from_secs_f64(secs)));
    }
    st.spoke = Some(now);
}

/// The demo's Live lines (as the Live show would set them).
fn live_show_user(text: &str) {
    heard(&mut state(), text.into());
    refresh();
}

fn live_show_agent(text: &str) {
    say(&mut state(), text.into(), Tone::Working);
    refresh();
}

/// The user's own words as a subtitle (Live transcripts), dimmer.
fn heard(st: &mut State, msg: String) {
    let msg = msg.trim().to_string();
    if !msg.is_empty() {
        let secs = anim::subtitle_secs(&msg);
        st.sub = Some((msg, true, Instant::now() + Duration::from_secs_f64(secs)));
    }
}

/// A short title for the task pill.
fn title_of(request: &str) -> String {
    let one: String = request.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut c = one.chars();
    let first: String = c.next().map(|f| f.to_uppercase().collect()).unwrap_or_default();
    let t = first + c.as_str();
    if t.chars().count() > 48 {
        t.chars().take(47).collect::<String>() + "\u{2026}"
    } else {
        t
    }
}

// ------------------------------------------------------------------ overlay layers

/// Every overlay layer is click-through.
unsafe extern "system" fn layer_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        // SAFETY: default handling for everything else.
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Start, keep or stop the animation timer at the pace the overlay asks for.
fn schedule(pace: overlay::Pace) {
    let main = hwnd(&MAIN);
    // SAFETY: a timer on our own window, from its own thread.
    unsafe {
        match pace.ms() {
            Some(ms) => {
                SetTimer(Some(main), TIMER_ANIM, ms, None);
            }
            None => {
                let _ = KillTimer(Some(main), TIMER_ANIM);
            }
        }
    }
}

// ------------------------------------------------------------------ command box

thread_local! {
    /// The box's current scale (its fonts and child layout follow it).
    static BOX_SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    /// The box's open animation: start, final y, slide in pixels.
    /// The box opening: start, and its final x, y, w, h.
    static BOX_OPEN: std::cell::Cell<Option<BoxOpen>> = const { std::cell::Cell::new(None) };
    /// The box closing (a 120 ms fade, then hidden).
    static BOX_CLOSE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// The caret glow runs (from open until the first key).
    static CARET_GLOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The box's monitor and its rectangle in pixels (x, y, w, h).
fn box_geometry() -> (overlay::Mon, i32, i32, i32, i32) {
    let mon = overlay::primary();
    let s = mon.scale;
    let (mw, mh) = (
        (mon.work.right - mon.work.left) as f32 / s,
        (mon.work.bottom - mon.work.top) as f32 / s,
    );
    let (x, y) = render::place::boxed(mw, mh);
    (
        mon,
        mon.work.left + (x * s).round() as i32,
        mon.work.top + (y * s).round() as i32,
        (theme::BOX_W * s).round() as i32,
        (theme::BOX_H * s).round() as i32,
    )
}

/// Size the edit control and its font for a monitor scale.
fn layout_box(s: f32) {
    let edit = hwnd(&EDIT);
    // SAFETY: our own child window and a font we own.
    unsafe {
        if BOX_SCALE.get() != s {
            BOX_SCALE.set(s);
            let face: Vec<u16> = overlay::family().encode_utf16().chain([0]).collect();
            let f = CreateFontW(
                -(theme::BOX_FONT * s).round() as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                Default::default(),
                Default::default(),
                Default::default(),
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(face.as_ptr()),
            );
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            let old = EDIT_FONT.swap(f.0 as isize, Ordering::SeqCst);
            if old != 0 {
                let _ = DeleteObject(HGDIOBJ(old as *mut c_void));
            }
            // EM_SETMARGINS: 2 px each side, so the placeholder lines up with the caret.
            SendMessageW(edit, 0x00D3, Some(WPARAM(3)), Some(LPARAM(2 | (2 << 16))));
        }
        let line = 22.0;
        let _ = MoveWindow(
            edit,
            (theme::BOX_EDIT_LEFT * s).round() as i32,
            ((theme::BOX_EDIT_TOP + (theme::BOX_EDIT_H - line) / 2.0) * s).round() as i32,
            ((theme::BOX_W - theme::BOX_EDIT_LEFT - 16.0) * s).round() as i32,
            (line * s).round() as i32,
            true,
        );
    }
}

fn box_status() -> String {
    let st = state();
    let turns = if st.turns > 0 {
        format!(
            " · turn {} · {:.1}k in / {} out tokens",
            st.turns,
            st.tokens_in as f64 / 1000.0,
            st.tokens_out
        )
    } else {
        String::new()
    };
    let brain = if cfg!(feature = "claude") { st.model.as_str() } else { st.cfg.live_model.as_str() };
    format!("{} · {}{} · {}", brain, st.mode.as_str(), turns, st.status)
}

fn hide_box(restore: bool) {
    let prev = {
        let mut st = state();
        st.box_open = false;
        st.prev_fg
    };
    if PAUSED.swap(false, Ordering::SeqCst) {
        *RESUMED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    kick();
    BOX_OPEN.set(None);
    CARET_GLOW.set(None);
    let bx = hwnd(&BOX);
    // SAFETY: our own windows.
    unsafe {
        let _ = KillTimer(Some(hwnd(&MAIN)), TIMER_CARET);
        // Close: a 120 ms fade (instant when animations are off).
        if !overlay::reduce_motion() && IsWindowVisible(bx).as_bool() && !DEMO.load(Ordering::SeqCst) {
            set_layered(bx, true);
            let _ = SetLayeredWindowAttributes(bx, COLORREF(0), 255, LWA_ALPHA);
            BOX_CLOSE.set(Some(Instant::now()));
            SetTimer(Some(hwnd(&MAIN)), TIMER_BOX, 15, None);
        } else {
            BOX_CLOSE.set(None);
            let _ = KillTimer(Some(hwnd(&MAIN)), TIMER_BOX);
            let _ = ShowWindow(bx, SW_HIDE);
        }
    }
    if restore && !DEMO.load(Ordering::SeqCst) {
        winsys::activate(prev);
    }
}

fn set_layered(h: HWND, on: bool) {
    // SAFETY: our own window's extended style.
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let new = if on {
            ex | WS_EX_LAYERED.0 as isize
        } else {
            ex & !(WS_EX_LAYERED.0 as isize)
        };
        if new != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, new);
        }
    }
}

fn show_box() {
    let demo = DEMO.load(Ordering::SeqCst);
    {
        let st = state();
        if st.running && st.live.is_none() {
            PAUSED.store(true, Ordering::SeqCst);
        }
    }
    let bx = hwnd(&BOX);
    // SAFETY: window calls on our own windows; the hotkey lets us take the foreground.
    unsafe {
        if !demo {
            let fg = GetForegroundWindow();
            if fg != bx {
                state().prev_fg = fg.0 as isize;
            }
        }
        state().box_open = true;
        kick();
        let (mon, x, y, w, h) = box_geometry();
        layout_box(mon.scale);
        // Open: scale 0.97 -> 1 about the bottom centre, fade in and rise
        // 6 DIP over 160 ms (instant when animations are off). A close in
        // progress is cancelled.
        let closing = BOX_CLOSE.take().is_some();
        let animate = !overlay::reduce_motion() && (!IsWindowVisible(bx).as_bool() || closing);
        if animate {
            set_layered(bx, true);
            let _ = SetLayeredWindowAttributes(bx, COLORREF(0), 0, LWA_ALPHA);
        } else if closing {
            set_layered(bx, false);
        }
        let (sx, sy, sw, sh) = if animate { box_frame(x, y, w, h, 0.0, mon.scale) } else { (x, y, w, h) };
        let flags = if demo {
            SWP_SHOWWINDOW | SWP_NOACTIVATE
        } else {
            SWP_SHOWWINDOW
        };
        let _ = SetWindowPos(bx, Some(HWND_TOPMOST), sx, sy, sw, sh, flags);
        if !demo {
            let _ = SetForegroundWindow(bx);
            let _ = SetFocus(Some(hwnd(&EDIT)));
        }
        let _ = InvalidateRect(Some(bx), None, false);
        if animate {
            BOX_OPEN.set(Some((Instant::now(), x, y, w, h)));
            SetTimer(Some(hwnd(&MAIN)), TIMER_BOX, 15, None);
        }
        // The caret glow pulses until the first key (not under reduce-motion).
        if !overlay::reduce_motion() && GetWindowTextLengthW(hwnd(&EDIT)) == 0 {
            CARET_GLOW.set(Some(Instant::now()));
            SetTimer(Some(hwnd(&MAIN)), TIMER_CARET, 40, None);
        }
    }
}

/// The box opening: start, and its final x, y, w, h.
type BoxOpen = (Instant, i32, i32, i32, i32);

/// The box's rect at open progress `e` (0..1): scaled 0.97 -> 1 about its
/// bottom centre and 6 DIP lower at the start.
fn box_frame(x: i32, y: i32, w: i32, h: i32, e: f64, scale: f32) -> (i32, i32, i32, i32) {
    let s = 0.97 + 0.03 * e;
    let (sw, sh) = ((w as f64 * s).round() as i32, (h as f64 * s).round() as i32);
    let rise = (6.0 * scale as f64 * (1.0 - e)).round() as i32;
    (x + (w - sw) / 2, y + (h - sh) + rise, sw, sh)
}

/// One step of the box's open or close animation.
fn box_tick() {
    let bx = hwnd(&BOX);
    if let Some(t0) = BOX_CLOSE.get() {
        let k = anim::progress(t0.elapsed().as_secs_f64(), 0.12);
        // SAFETY: our own window and timer.
        unsafe {
            if k >= 1.0 {
                BOX_CLOSE.set(None);
                let _ = KillTimer(Some(hwnd(&MAIN)), TIMER_BOX);
                let _ = ShowWindow(bx, SW_HIDE);
                set_layered(bx, false);
            } else {
                let a = (1.0 - anim::ease_std(k)) * 255.0;
                let _ = SetLayeredWindowAttributes(bx, COLORREF(0), a.round() as u8, LWA_ALPHA);
            }
        }
        return;
    }
    let Some((t0, x, y, w, h)) = BOX_OPEN.get() else {
        // SAFETY: our own timer.
        let _ = unsafe { KillTimer(Some(hwnd(&MAIN)), TIMER_BOX) };
        return;
    };
    let k = anim::progress(t0.elapsed().as_secs_f64(), 0.16);
    let e = anim::ease_out_cubic(k);
    // SAFETY: our own window.
    unsafe {
        let (fx, fy, fw, fh) = box_frame(x, y, w, h, e, BOX_SCALE.get().max(1.0));
        let _ = SetWindowPos(bx, None, fx, fy, fw, fh, SWP_NOZORDER | SWP_NOACTIVATE);
        if k >= 1.0 {
            BOX_OPEN.set(None);
            let _ = KillTimer(Some(hwnd(&MAIN)), TIMER_BOX);
            // Back to a plain window (keeps the Windows 11 rounded corners).
            set_layered(bx, false);
            let _ = RedrawWindow(
                Some(bx),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
            );
        } else {
            let _ = SetLayeredWindowAttributes(bx, COLORREF(0), (e * 255.0).round() as u8, LWA_ALPHA);
        }
    }
}

/// One caret-glow frame: repaint the edit while the glow runs.
fn caret_tick() {
    let edit = hwnd(&EDIT);
    // SAFETY: our own window and timer.
    unsafe {
        let on = CARET_GLOW.get().is_some() && GetWindowTextLengthW(edit) == 0 && GetFocus() == edit;
        if !on {
            CARET_GLOW.set(None);
            let _ = KillTimer(Some(hwnd(&MAIN)), TIMER_CARET);
        }
        let _ = InvalidateRect(Some(edit), None, true);
    }
}

fn toggle_box() {
    // Open or closing counts by the state, not the window (it fades out).
    let visible = state().box_open;
    if visible {
        hide_box(true);
    } else {
        show_box();
    }
}

/// Ctrl+Space: the typed box (open or close). Nothing listens on it.
fn hotkey_down() {
    toggle_box();
}

/// The engine Ctrl+Shift+Space starts: the tray's choice; "auto" is Gemini
/// Live when a Gemini key is stored and its quota was not used up today,
/// else Claude (local).
fn voice_engine(choice: &str) -> &'static str {
    // The default build: Gemini Live is the only voice.
    if !cfg!(feature = "claude") {
        let _ = choice;
        return "gemini";
    }
    match choice {
        "gemini" => "gemini",
        "claude" => "claude",
        _ => {
            let key = crate::live::creds::read(crate::live::KEY_TARGET)
                .ok()
                .flatten()
                .is_some_and(|k| !k.trim().is_empty());
            if key && !quota_spent_today() { "gemini" } else { "claude" }
        }
    }
}

fn quota_file() -> std::path::PathBuf {
    data_dir().join("gemini-quota.txt")
}

/// Gemini said "no quota" today for the Live model now chosen. The file
/// holds the date and the model ("2026-12-21 gemini-live-1"); a quota close
/// of one model never blocks another (gemini-4-live has no daily cap listed).
/// Only a real quota close (1011 / 429 / RESOURCE_EXHAUSTED) writes it:
/// nothing counts sessions or assumes a daily number.
fn quota_spent_today() -> bool {
    let model = state().cfg.live_model.clone();
    std::fs::read_to_string(quota_file()).is_ok_and(|t| quota_marks(&t, &crate::usage::today(), &model))
}

/// Whether the marker text says `model` ran out on `today`. An old marker
/// without a model name meant the default model.
fn quota_marks(text: &str, today: &str, model: &str) -> bool {
    let mut it = text.split_whitespace();
    let (Some(date), m) = (it.next(), it.next()) else {
        return false;
    };
    // Markers from before the model was written meant gemini-live-1 (the default then).
    date == today && m.unwrap_or("gemini-live-1") == model
}

fn mark_quota_spent() {
    let model = state().cfg.live_model.clone();
    let _ = std::fs::write(quota_file(), format!("{} {model}", crate::usage::today()));
}

/// Ctrl+Shift+Space, the one voice key: starts the engine picked in the
/// tray. Claude (local): press, talk, and it ends by itself on a pause (or
/// press again); while a task runs, what you say is a correction. Gemini
/// Live: starts or ends the Live session.
fn voice_key() {
    if DEMO.load(Ordering::SeqCst) {
        return;
    }
    if LISTENING.load(Ordering::SeqCst) {
        // A second press: send what was said now.
        LISTENING.store(false, Ordering::SeqCst);
        return;
    }
    let (choice, live) = {
        let st = state();
        (st.cfg.voice.clone(), st.live.is_some())
    };
    if live || !cfg!(feature = "claude") {
        toggle_live();
        return;
    }
    let running = state().running;
    if voice_engine(&choice) == "gemini" && !running {
        // Live's start plays the orb's birth.
        toggle_live();
        return;
    }
    // Starting to listen: the orb is born (a second press is a dismiss).
    summon();
    start_listening();
}

/// Local listening: speech to text on this PC, then Claude.
fn start_listening() {
    crate::voice::hush();
    if !crate::voice::can_listen() {
        let mut st = state();
        st.warning = Some((
            crate::voice::NOT_INSTALLED.into(),
            Some(Instant::now() + Duration::from_secs(6)),
        ));
        drop(st);
        refresh();
        show_box();
        return;
    }
    if !state().running {
        // A stale stop (Esc twice earlier) must not end this listen at once.
        STOP.store(false, Ordering::SeqCst);
    }
    LISTENING.store(true, Ordering::SeqCst);
    {
        let mut st = state();
        st.hearing = true;
        st.sub = None;
    }
    refresh();
    kick();
    std::thread::Builder::new()
        .name("updraft-listen".into())
        .spawn(listen_thread)
        .ok();
}

fn listen_feed(s: &mut crate::voice::sherpa::AsrStream<'_>, skip: f32, pcm: Vec<u8>, last: &mut String) {
    use crate::live::audio;
    let samples = audio::from_bytes(&pcm);
    VOICE_LEVEL.store((audio::level(&samples) as f32).to_bits(), Ordering::Relaxed);
    s.accept(&crate::voice::to_f32(&samples));
    let now = s.text_after(skip);
    if now != *last {
        last.clone_from(&now);
        let mut st = state();
        heard(&mut st, now.to_lowercase());
        drop(st);
        refresh();
    }
}

/// The mic into the speech model until the user pauses (about 1.2 s of
/// quiet after speech) or presses Ctrl+Shift+Space again; the final text
/// goes the typed-task way (a new task, a correction, or "stop"). About
/// 400 ms more of the mic is fed after the stop, so the last word is whole.
fn listen_thread() {
    use crate::live::audio;
    let (tx, rx) = channel::<Vec<u8>>();
    let mic = audio::Mic::start(40, move |pcm| {
        let _ = tx.send(pcm);
    });
    let mut mic = match mic {
        Ok(m) => m,
        Err(e) => {
            LISTENING.store(false, Ordering::SeqCst);
            let mut st = state();
            st.hearing = false;
            say(&mut st, format!("No microphone: {e}"), Tone::Error);
            drop(st);
            refresh();
            return;
        }
    };
    let stop_at_start = STOP.load(Ordering::SeqCst);
    let result = crate::voice::with_asr(|asr| {
        let crate::voice::Primed { stream: mut s, skip } = crate::voice::primed(asr);
        let mut last = String::new();
        let mut end = crate::voice::EndOfSpeech::default();
        while LISTENING.load(Ordering::SeqCst) {
            if let Ok(pcm) = rx.recv_timeout(Duration::from_millis(60)) {
                let ms = (pcm.len() / 32) as u32; // 16 kHz, 16-bit mono
                let level = audio::level(&audio::from_bytes(&pcm));
                listen_feed(&mut s, skip, pcm, &mut last);
                if end.push(level, ms.max(1)) {
                    LISTENING.store(false, Ordering::SeqCst);
                }
            }
            if STOP.load(Ordering::SeqCst) && !stop_at_start {
                LISTENING.store(false, Ordering::SeqCst);
            }
        }
        let released = Instant::now();
        // The end of the last word: keep listening a moment after the stop.
        let tail_end = released + Duration::from_millis(crate::voice::EndOfSpeech::TAIL_MS);
        while Instant::now() < tail_end {
            if let Ok(pcm) = rx.recv_timeout(Duration::from_millis(40)) {
                listen_feed(&mut s, skip, pcm, &mut last);
            }
        }
        mic.stop();
        while let Ok(pcm) = rx.try_recv() {
            listen_feed(&mut s, skip, pcm, &mut last);
        }
        s.finish(&crate::voice::lead_in(crate::voice::tail_ms()));
        (s.text_after(skip).to_lowercase(), released.elapsed().as_millis())
    });
    VOICE_LEVEL.store(0, Ordering::Relaxed);
    {
        let mut st = state();
        st.hearing = false;
    }
    let stopped = STOP.load(Ordering::SeqCst) && !stop_at_start;
    match result {
        // Esc twice while listening: what was heard is dropped.
        Ok(_) if stopped => {
            let mut st = state();
            st.sub = None;
            drop(st);
            refresh();
        }
        Ok((text, ms)) if !text.is_empty() => {
            {
                let mut st = state();
                heard(&mut st, text.clone());
                st.status = format!("heard in {ms} ms after the pause: {text}");
            }
            refresh();
            start_text(text);
        }
        Ok(_) => {
            let mut st = state();
            say(&mut st, "I didn\u{2019}t catch that".into(), Tone::Working);
            drop(st);
            refresh();
        }
        Err(e) => {
            let mut st = state();
            st.warning = Some((
                crate::voice::NOT_INSTALLED.into(),
                Some(Instant::now() + Duration::from_secs(6)),
            ));
            say(&mut st, format!("Voice failed: {e}"), Tone::Error);
            drop(st);
            refresh();
        }
    }
}

fn submit() {
    let mut buf = [0u16; 2048];
    // SAFETY: our own edit control and a sized buffer.
    let n = unsafe { GetWindowTextW(hwnd(&EDIT), &mut buf) };
    let text = String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string();
    // SAFETY: clears our own edit control.
    unsafe {
        let _ = SetWindowTextW(hwnd(&EDIT), w!(""));
    }
    hide_box(true);
    if text.is_empty() || DEMO.load(Ordering::SeqCst) {
        return;
    }
    start_text(text);
}

/// A request typed in the box or spoken (hold Ctrl+Space): a new task, or a
/// correction / "stop" for the running one.
fn start_text(text: String) {
    start_text_via(text, "typed");
}

fn start_text_via(text: String, via: &str) {
    // Watch and teach: "watch me", and while watching "done", "keep that
    // text" (handled on the UI thread: voice arrives on its own thread).
    if teach_win::watching() || (crate::teach::is_start_phrase(&text) && !state().running) {
        teach_win::post_text(text, via);
        return;
    }
    {
        let mut st = state();
        if st.running {
            if let Some(f) = st.live.clone() {
                // Typed into the running Gemini session, only in the mode it
                // runs in (a "?" Guide request never goes to a Drive session).
                let typed_mode = if text.starts_with('?') { Mode::Guide } else { st.mode };
                if cfg!(feature = "claude") {
                    st.status = "Live is running; talk to it, or Esc twice ends it".into();
                } else if typed_mode != st.live_running_mode {
                    let msg = format!(
                        "Gemini is working in {} now; Esc twice ends it, then type again",
                        st.live_running_mode.as_str()
                    );
                    st.status = msg.clone();
                    say(&mut st, msg, Tone::Working);
                } else {
                    let t = text.strip_prefix('?').unwrap_or(&text).trim().to_string();
                    heard(&mut st, t.clone());
                    st.status = format!("sent to Gemini: {t}");
                    st.last = Some((st.live_running_mode, t.clone()));
                    f.push_typed(&t);
                }
                drop(st);
                refresh();
                return;
            }
            // A correction for the running task (or "stop").
            if text.trim().trim_end_matches(['.', '!']).eq_ignore_ascii_case("stop") {
                drop(st);
                stop_all("stopped from the box");
                return;
            }
            heard(&mut st, text.clone());
            st.step = "Changing course".into();
            st.status = format!("correction sent: {text}");
            CORRECTIONS.lock().unwrap_or_else(|e| e.into_inner()).push(text);
            drop(st);
            refresh();
            return;
        }
        // Gemini does every request that needs a model (the default build);
        // only what runs on this PC with no model takes the local path.
        if !cfg!(feature = "claude")
            && let Some((mode, request)) = gemini_request(&st, &text)
        {
            drop(st);
            start_live(Some((request, mode)));
            return;
        }
        CORRECTIONS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        OWN_POINTER.store(st.mode == Mode::Drive && !st.cfg.use_my_mouse, Ordering::SeqCst);
        st.running = true;
        if st.cursor.is_none() {
            park_cursor(&mut st);
        }
        st.turns = 0;
        st.tokens_in = 0;
        st.tokens_out = 0;
        st.draw_q.push(DrawEv::Clear(crate::drawline::Clear::All));
        st.card = None;
        st.sub = None;
        st.flash = None;
        st.title = title_of(text.trim_start_matches('?'));
        st.step = "starting".into();
        st.status = "starting".into();
    }
    STOP.store(false, Ordering::SeqCst);
    refresh();
    std::thread::spawn(move || task_thread(text));
}

/// A typed request that needs a model: the mode it runs in ("?" first is
/// Guide; "again" repeats the last request in its mode) and the request.
/// None when it runs on this PC with no model (an instant command, a taught
/// routine, a job the local memory replays).
fn gemini_request(st: &State, text: &str) -> Option<(Mode, String)> {
    let (mode, request) = match text.strip_prefix('?') {
        Some(rest) => (Mode::Guide, rest.trim().to_string()),
        None => (st.mode, text.trim().to_string()),
    };
    let (mode, request) = if instant::parse(&request) == Some(InstantCmd::Again) {
        st.last.clone()?
    } else {
        (mode, request)
    };
    (!crate::task::runs_locally(&request, mode)).then_some((mode, request))
}

/// "Ask Updraft..." in the empty edit control, drawn after it paints itself.
/// The caret glow: a 6x20 DIP accent blur behind the caret, 25% -> 12% ->
/// 25% over 1.1 s (an alpha-blended DIB under the placeholder).
unsafe fn paint_caret_glow(hdc: HDC, rc: &RECT, t: f64) {
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    };
    let s = BOX_SCALE.get().max(1.0) as f64;
    let a = anim::caret_glow(t) as f64;
    let (gw, gh, blur) = (6.0 * s, 20.0 * s, 4.0 * s);
    let (w, h) = ((gw + 2.0 * blur).ceil() as i32, (gh + 2.0 * blur).ceil() as i32);
    let c = anim::blue::MID;
    let (r, g, b) = (((c >> 16) & 0xFF) as f64, ((c >> 8) & 0xFF) as f64, (c & 0xFF) as f64);
    // SAFETY: a DIB we create, fill and free here; the target DC is the edit's.
    unsafe {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mem = CreateCompatibleDC(Some(hdc));
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem);
            return;
        };
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for yy in 0..h {
            for xx in 0..w {
                // Distance outside the core rect, softened over `blur`.
                let dx = ((xx as f64 + 0.5 - w as f64 / 2.0).abs() - gw / 2.0).max(0.0);
                let dy = ((yy as f64 + 0.5 - h as f64 / 2.0).abs() - gh / 2.0).max(0.0);
                let d = (dx * dx + dy * dy).sqrt() / blur;
                let k = (1.0 - d).clamp(0.0, 1.0);
                let al = a * k * k * (3.0 - 2.0 * k);
                let p = |v: f64| (v * al).round() as u32;
                px[(yy * w + xx) as usize] = ((al * 255.0).round() as u32) << 24 | p(r) << 16 | p(g) << 8 | p(b);
            }
        }
        let old = SelectObject(mem, bmp.into());
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let x0 = rc.left + 2 - (blur.round() as i32) - (gw / 2.0).round() as i32 + 1;
        let y0 = (rc.top + rc.bottom) / 2 - h / 2;
        let _ = AlphaBlend(hdc, x0, y0, w, h, mem, 0, 0, w, h, blend);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    }
}

unsafe fn paint_placeholder(h: HWND) {
    // SAFETY: our own edit control's DC, released here; the font is ours.
    unsafe {
        if GetWindowTextLengthW(h) > 0 {
            return;
        }
        let hdc = GetDC(Some(h));
        if let Some(t0) = CARET_GLOW.get()
            && GetFocus() == h
        {
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            paint_caret_glow(hdc, &rc, t0.elapsed().as_secs_f64());
        }
        let old = SelectObject(hdc, HGDIOBJ(EDIT_FONT.load(Ordering::SeqCst) as *mut c_void));
        SetTextColor(hdc, INK3);
        SetBkMode(hdc, TRANSPARENT);
        let mut rc = RECT::default();
        let _ = GetClientRect(h, &mut rc);
        rc.left += 2;
        let mut text: Vec<u16> = "Ask Updraft\u{2026}".encode_utf16().collect();
        DrawTextW(hdc, &mut text, &mut rc, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(hdc, old);
        ReleaseDC(Some(h), hdc);
    }
}

unsafe extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: subclass procedure; everything else goes to the original.
    unsafe {
        let old: WNDPROC = std::mem::transmute::<isize, WNDPROC>(EDIT_PROC.load(Ordering::SeqCst));
        match msg {
            WM_KEYDOWN if wp.0 as u16 == VK_RETURN.0 => {
                submit();
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                hide_box(true);
                return LRESULT(0);
            }
            WM_CHAR if wp.0 == 13 || wp.0 == 27 => return LRESULT(0), // no beep
            // The first key ends the caret glow.
            WM_KEYDOWN if CARET_GLOW.get().is_some() => {
                CARET_GLOW.set(None);
                let _ = KillTimer(Some(hwnd(&MAIN)), TIMER_CARET);
                let _ = InvalidateRect(Some(h), None, true);
            }
            WM_PAINT => {
                let r = CallWindowProcW(old, h, msg, wp, lp);
                paint_placeholder(h);
                return r;
            }
            _ => {}
        }
        CallWindowProcW(old, h, msg, wp, lp)
    }
}

unsafe extern "system" fn box_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: standard window procedure.
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(h, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                let s = BOX_SCALE.get().max(1.0);
                overlay::paint_box(hdc, rc.right, rc.bottom, 96.0 * s, &box_status());
                let _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wp.0 as *mut c_void);
                SetTextColor(hdc, INK);
                SetBkColor(hdc, BOX_BG);
                LRESULT(DARK_BRUSH.load(Ordering::SeqCst))
            }
            // EN_CHANGE: repaint the whole edit so the placeholder comes and goes cleanly.
            WM_COMMAND if (wp.0 >> 16) & 0xFFFF == 0x0300 => {
                let _ = InvalidateRect(Some(hwnd(&EDIT)), None, true);
                LRESULT(0)
            }
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                hide_box(false);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

// ------------------------------------------------------------------ confirm pill

fn answer(yes: bool) {
    if let Some(p) = state().pill.take() {
        let _ = p.tx.send(yes);
    }
    refresh();
}

/// WM_MOUSELEAVE (after TrackMouseEvent).
const MOUSE_LEFT: u32 = 0x02A3;

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

/// The pill is a layered window that takes clicks (never focus): Yes and No
/// light up on hover, press on mouse-down, and answer on mouse-up over the
/// same button. Only a real click or Ctrl+Shift+Y says Yes.
unsafe extern "system" fn pill_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: standard window procedure on our own window.
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                let b = overlay::pill_button_at(x, y);
                if overlay::set_pill_mouse(b, overlay::pill_pressed()) {
                    kick();
                }
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
                LRESULT(0)
            }
            MOUSE_LEFT => {
                if overlay::set_pill_mouse(None, overlay::pill_pressed()) {
                    kick();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                let b = overlay::pill_button_at(x, y);
                if b.is_some() {
                    SetCapture(h);
                }
                if overlay::set_pill_mouse(b, b) {
                    kick();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                let pressed = overlay::pill_pressed();
                let _ = ReleaseCapture();
                let b = overlay::pill_button_at(x, y);
                overlay::set_pill_mouse(b, None);
                kick();
                if pressed.is_some() && pressed == b {
                    answer(b == Some(render::Btn::Yes));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

// ------------------------------------------------------------------ the stop button

/// Stop whatever runs: the same as Esc twice (the task, a Live session).
fn stop_all(why: &str) {
    crate::voice::hush();
    STOP.store(true, Ordering::SeqCst);
    end_live(why);
    refresh();
}

/// The task pill's window: only its stop button answers (hover, press, and
/// a click on mouse-up over it). It never takes focus.
unsafe extern "system" fn bar_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: standard window procedure on our own window.
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                if overlay::set_stop_mouse(overlay::stop_at(x, y), overlay::stop_pressed()) {
                    kick();
                }
                if overlay::set_pause_hover(overlay::pause_at(x, y)) {
                    kick();
                }
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
                LRESULT(0)
            }
            MOUSE_LEFT => {
                if overlay::set_stop_mouse(false, overlay::stop_pressed()) {
                    kick();
                }
                if overlay::set_pause_hover(false) {
                    kick();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                let on = overlay::stop_at(x, y);
                if on {
                    SetCapture(h);
                }
                if overlay::set_stop_mouse(on, on) {
                    kick();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                let was = overlay::stop_pressed();
                let _ = ReleaseCapture();
                let on = overlay::stop_at(x, y);
                overlay::set_stop_mouse(on, false);
                kick();
                if was && on && !DEMO.load(Ordering::SeqCst) {
                    if teach_win::watching() {
                        // While watching, the stop button means "done".
                        teach_win::finish();
                    } else {
                        stop_all("stopped with the stop button");
                    }
                }
                // The Pause / Resume chip while watching.
                if !on && overlay::pause_at(x, y) && !DEMO.load(Ordering::SeqCst) {
                    teach_win::toggle_pause();
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

// ------------------------------------------------------------------ tray and main

const M_DRIVE: usize = 10;
const M_GUIDE: usize = 11;
const M_DRY: usize = 12;
const M_LIVE: usize = 13;
const M_LIVE_DRIVE: usize = 14;
const M_LIVE_GUIDE: usize = 15;
const M_LIVE_DRY: usize = 16;
const M_BACKGROUND: usize = 17;
const M_GLOW: usize = 18;
const M_FX: usize = 19;
const M_SPEAK: usize = 51;
const M_VOICE_CLAUDE: usize = 52;
const M_VOICE_GEMINI: usize = 53;

/// Remember a tray choice in config.toml.
fn save_setting(key: &str, value: &str) {
    if let Err(e) = crate::config::save_setting(key, value) {
        let mut st = state();
        st.status = format!("not saved: {e}");
    }
}
const M_MEMORY: usize = 60;
const M_DELEGATE: usize = 63;
const M_OFFICE_VIDEO: usize = 64;
const M_MEMORY_OPEN: usize = 61;
const M_MEMORY_FORGET: usize = 62;
const M_HAIKU: usize = 20;
const M_SONNET: usize = 21;
const M_LOGS: usize = 30;
const M_CONFIG: usize = 31;
const M_STOP: usize = 40;
const M_QUIT: usize = 41;
const M_WATCH: usize = 70;
const M_WATCH_PAUSE: usize = 71;
const M_WATCH_DONE: usize = 72;
const M_WATCH_CANCEL: usize = 73;
const M_KEY: usize = 80;
const M_KEY_REMOVE: usize = 81;
const M_UPDATE: usize = 82;

fn tray_menu(h: HWND) {
    let (mode, live_mode, model, running, live, background, glow) = {
        let st = state();
        (
            st.mode,
            st.live_mode,
            st.model.clone(),
            st.running,
            st.live.is_some(),
            st.cfg.use_my_mouse,
            st.edge_glow,
        )
    };
    let (speak, voice_choice, memory_on, delegate_on) = {
        let st = state();
        (st.cfg.speak_replies, st.cfg.voice.clone(), st.cfg.memory, st.cfg.live_delegate)
    };
    let voice_now = voice_engine(&voice_choice);
    let has_key = creds::read(KEY_TARGET).ok().flatten().is_some();
    let fx_full = state().cfg.ui_effects != "calm";
    let office_video = state().cfg.live_office_video;
    // SAFETY: a menu made, shown and destroyed here.
    let id = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let check = |on: bool| if on { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(
            menu,
            check(background),
            M_BACKGROUND,
            if background {
                w!("Allow using my mouse when needed  (ON: may borrow your cursor)")
            } else {
                w!("Allow using my mouse when needed  (off: Updraft's own pointer only)")
            },
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Typed tasks (Ctrl+Space):"));
        let _ = AppendMenuW(menu, check(mode == Mode::Drive), M_DRIVE, w!("    Drive (acts)"));
        let _ = AppendMenuW(menu, check(mode == Mode::Guide), M_GUIDE, w!("    Guide (only points)"));
        let _ = AppendMenuW(menu, check(mode == Mode::DryRun), M_DRY, w!("    Dry-run (plans only)"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, check(live), M_LIVE, w!("Live mode (Ctrl+Shift+Space)"));
        let _ = AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            if live {
                w!("Live acts as (from the next start):")
            } else {
                w!("Live acts as:")
            },
        );
        let _ = AppendMenuW(menu, check(live_mode == Mode::Drive), M_LIVE_DRIVE, w!("    Drive (acts)"));
        let _ = AppendMenuW(menu, check(live_mode == Mode::Guide), M_LIVE_GUIDE, w!("    Guide (only points)"));
        let _ = AppendMenuW(menu, check(live_mode == Mode::DryRun), M_LIVE_DRY, w!("    Dry-run (nothing is done)"));
        if cfg!(feature = "claude") {
            let _ = AppendMenuW(
                menu,
                check(delegate_on),
                M_DELEGATE,
                if live {
                    w!("Voice hands long jobs to Claude (from the next start)")
                } else {
                    w!("Voice hands long jobs to Claude")
                },
            );
        }
        let _ = AppendMenuW(
            menu,
            check(office_video),
            M_OFFICE_VIDEO,
            w!("Live video sees Outlook and Excel (from the next start)"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, check(glow), M_GLOW, w!("Glow on the screen edges while working"));
        let _ = AppendMenuW(menu, check(fx_full), M_FX, w!("Futuristic effects"));
        let _ = AppendMenuW(menu, check(speak), M_SPEAK, w!("Speak replies"));
        if cfg!(feature = "claude") {
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Ctrl+Shift+Space talks to:"));
            let _ = AppendMenuW(menu, check(voice_now == "claude"), M_VOICE_CLAUDE, w!("    Voice: Claude (local; ends when you pause)"));
            let _ = AppendMenuW(menu, check(voice_now == "gemini"), M_VOICE_GEMINI, w!("    Voice: Gemini Live"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, check(model == "haiku"), M_HAIKU, w!("One-step jobs: Haiku (fast)"));
            let _ = AppendMenuW(menu, check(model == "sonnet"), M_SONNET, w!("One-step jobs: Sonnet"));
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("    Multi-step jobs: brain_model (Sonnet)"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, M_KEY, w!("Gemini API key..."));
        let _ = AppendMenuW(menu, if has_key { MF_STRING } else { MF_STRING | MF_GRAYED }, M_KEY_REMOVE, w!("    Remove API key"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let today: Vec<u16> = crate::usage::line(crate::usage::read())
            .encode_utf16()
            .chain([0])
            .collect();
        // Today's usage counts Claude CLI turns only: shown with that brain.
        if cfg!(feature = "claude") {
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(today.as_ptr()));
        }
        let _ = AppendMenuW(
            menu,
            check(memory_on),
            M_MEMORY,
            if memory_on {
                w!("Memory: on (learns on this PC; replays jobs that worked twice)")
            } else {
                w!("Memory: off")
            },
        );
        if teach_win::watching() {
            let paused = crate::teach::session::view().is_some_and(|v| v.user_paused);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Watching you (nothing leaves this PC):"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                M_WATCH_PAUSE,
                if paused { w!("    Resume watching") } else { w!("    Pause watching  (Ctrl+Alt+Space)") },
            );
            let _ = AppendMenuW(menu, MF_STRING, M_WATCH_DONE, w!("    Done: review what I saw"));
            let _ = AppendMenuW(menu, MF_STRING, M_WATCH_CANCEL, w!("    Cancel (keep nothing)"));
        } else {
            let _ = AppendMenuW(
                menu,
                if running || live { MF_STRING | MF_GRAYED } else { MF_STRING },
                M_WATCH,
                w!("Watch me\u{2026}  (show a job once; Updraft learns it)"),
            );
        }
        let _ = AppendMenuW(menu, MF_STRING, M_MEMORY_OPEN, w!("    What I remember..."));
        let _ = AppendMenuW(menu, MF_STRING, M_MEMORY_FORGET, w!("    Forget everything"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, M_LOGS, w!("Open log folder"));
        let _ = AppendMenuW(menu, MF_STRING, M_CONFIG, w!("Open config"));
        let _ = AppendMenuW(menu, MF_STRING, M_UPDATE, w!("Check for updates"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let stop = if running || live {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let _ = AppendMenuW(menu, stop, M_STOP, w!("Stop"));
        let _ = AppendMenuW(menu, MF_STRING, M_QUIT, w!("Quit"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // The menu needs our window in front; the user's window is given
        // back right after, so Updraft's own window never stays the target.
        // The user's window (not the taskbar or tray flyout that took the click).
        let before = winsys::user_window().filter(|f| !f.is_desktop()).map(|f| f.hwnd);
        let _ = SetForegroundWindow(h);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, None, h, None).0 as usize;
        let _ = DestroyMenu(menu);
        if let Some(b) = before
            && GetForegroundWindow() == h
        {
            winsys::give_back(b);
        }
        id
    };
    match id {
        M_DRIVE => state().mode = Mode::Drive,
        M_GUIDE => state().mode = Mode::Guide,
        M_DRY => state().mode = Mode::DryRun,
        M_LIVE => toggle_live(),
        M_LIVE_DRIVE => state().live_mode = Mode::Drive,
        M_LIVE_GUIDE => state().live_mode = Mode::Guide,
        M_LIVE_DRY => state().live_mode = Mode::DryRun,
        M_BACKGROUND => {
            let on = {
                let mut st = state();
                st.cfg.use_my_mouse = !st.cfg.use_my_mouse;
                st.cfg.use_my_mouse
            };
            save_setting("use_my_mouse", if on { "true" } else { "false" });
        }
        M_GLOW => {
            let mut st = state();
            st.edge_glow = !st.edge_glow;
        }
        M_FX => {
            let v = {
                let mut st = state();
                st.cfg.ui_effects = if st.cfg.ui_effects == "calm" { "full".into() } else { "calm".into() };
                st.cfg.ui_effects.clone()
            };
            save_setting("ui_effects", &format!("\"{v}\""));
        }
        M_SPEAK => {
            let mut st = state();
            st.cfg.speak_replies = !st.cfg.speak_replies;
            if !st.cfg.speak_replies {
                crate::voice::hush();
            }
        }
        M_VOICE_CLAUDE | M_VOICE_GEMINI => {
            let v = if id == M_VOICE_GEMINI { "gemini" } else { "claude" };
            state().cfg.voice = v.into();
            save_setting("voice", &format!("\"{v}\""));
        }
        M_WATCH => teach_win::start("tray"),
        M_WATCH_PAUSE => teach_win::toggle_pause(),
        M_WATCH_DONE => teach_win::finish(),
        M_WATCH_CANCEL => teach_win::cancel("tray"),
        M_HAIKU => state().model = "haiku".into(),
        M_SONNET => state().model = "sonnet".into(),
        M_MEMORY => {
            let on = {
                let mut st = state();
                st.cfg.memory = !st.cfg.memory;
                st.cfg.memory
            };
            crate::memory::set_enabled(on);
            save_setting("memory", if on { "true" } else { "false" });
        }
        M_OFFICE_VIDEO => {
            let on = {
                let mut st = state();
                st.cfg.live_office_video = !st.cfg.live_office_video;
                st.cfg.live_office_video
            };
            save_setting("live_office_video", if on { "true" } else { "false" });
        }
        M_DELEGATE => {
            let on = {
                let mut st = state();
                st.cfg.live_delegate = !st.cfg.live_delegate;
                st.cfg.live_delegate
            };
            save_setting("live_delegate", if on { "true" } else { "false" });
        }
        M_MEMORY_OPEN => {
            let d = crate::memory::dir();
            let _ = std::fs::create_dir_all(&d);
            let _ = winsys::shell_open(&d.to_string_lossy());
        }
        M_MEMORY_FORGET => {
            // The pill waits for an answer: never on the message loop's thread.
            let _ = std::thread::Builder::new()
                .name("updraft-forget".into())
                .spawn(forget_memory);
        }
        M_LOGS => {
            let _ = std::fs::create_dir_all(runs_dir());
            let _ = winsys::shell_open(&runs_dir().to_string_lossy());
        }
        M_CONFIG => {
            let _ = winsys::shell_open(&config_path().to_string_lossy());
        }
        M_KEY => {
            let _ = key_dialog(false);
        }
        M_KEY_REMOVE => remove_key(),
        M_UPDATE => check_updates(),
        M_STOP => stop_all("stopped from the tray"),
        M_QUIT => {
            STOP.store(true, Ordering::SeqCst);
            end_live("Updraft quit");
            state().spare.clear();
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
        }
        _ => {}
    }
    refresh();
}

/// The key dialog ("Gemini API key..."). A saved key ends a running session
/// and drops the idle warm one, so the next start uses it.
fn key_dialog(first_run: bool) -> keydlg::KeyResult {
    let r = keydlg::ask(Some(hwnd(&MAIN)), first_run);
    if r == keydlg::KeyResult::Saved {
        end_live("the API key changed");
        live_session::drop_warm();
        let mut st = state();
        st.warning = None;
        say(&mut st, "Gemini API key saved on this PC. Ctrl+Space types, Ctrl+Shift+Space talks.".into(), Tone::Done);
        drop(st);
        refresh();
    }
    r
}

/// "Remove API key": asks first, then deletes it from Credential Manager.
fn remove_key() {
    // SAFETY: a modal box owned by our main window.
    let answer = unsafe {
        MessageBoxW(
            Some(hwnd(&MAIN)),
            w!("Remove the Gemini API key from this PC? Updraft cannot work until you add a key again."),
            w!("Updraft"),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    if answer != IDYES {
        return;
    }
    end_live("the API key was removed");
    live_session::drop_warm();
    let msg = match creds::delete(KEY_TARGET) {
        Ok(()) => "Gemini API key removed from this PC.".to_string(),
        Err(_) => "No Gemini API key was stored.".to_string(),
    };
    let mut st = state();
    say(&mut st, msg, Tone::Working);
    drop(st);
    refresh();
}

/// "Check for updates": GitHub's latest release, on a thread of its own
/// (only when the user clicks: Updraft never checks by itself).
fn check_updates() {
    let shown = |msg: String, tone: Tone| {
        let mut st = state();
        say(&mut st, msg, tone);
        drop(st);
        refresh();
    };
    if crate::update::REPO.starts_with("OWNER/") {
        return shown("Updates are not published yet.".into(), Tone::Working);
    }
    shown("Checking for updates\u{2026}".into(), Tone::Working);
    let _ = std::thread::Builder::new().name("updraft-update".into()).spawn(move || {
        let current = env!("CARGO_PKG_VERSION");
        match crate::update::check_latest(current) {
            Ok(Some(rel)) => {
                shown(format!("Updraft {} is available (you have {current}).", rel.version), Tone::Done);
                let text: Vec<u16> = format!(
                    "Updraft {} is available (you have {current}).\n\nOpen the download page in your browser?",
                    rel.version
                )
                .encode_utf16()
                .chain([0])
                .collect();
                // SAFETY: a modal box with no owner on this thread; the text lives for the call.
                let answer = unsafe {
                    MessageBoxW(
                        None,
                        PCWSTR(text.as_ptr()),
                        w!("Updraft update"),
                        MB_YESNO | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
                    )
                };
                if answer == IDYES {
                    crate::update::open_releases_page(&rel.url);
                }
            }
            Ok(None) => shown(format!("Updraft {current} is the newest version."), Tone::Done),
            Err(e) => shown(format!("Could not check for updates: {e}"), Tone::Error),
        }
    });
}

fn on_refresh() {
    let pill_on = state().pill.is_some();
    // SAFETY: our own windows.
    unsafe {
        // The pill's key exists only while the pill shows (main thread owns it).
        if pill_on != PILL_KEY.load(Ordering::SeqCst) {
            if pill_on {
                let ok = RegisterHotKey(
                    Some(hwnd(&MAIN)),
                    HOTKEY_PILL,
                    MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    VK_Y.0 as u32,
                );
                PILL_KEY.store(ok.is_ok(), Ordering::SeqCst);
            } else {
                let _ = UnregisterHotKey(Some(hwnd(&MAIN)), HOTKEY_PILL);
                PILL_KEY.store(false, Ordering::SeqCst);
            }
        }
        if IsWindowVisible(hwnd(&BOX)).as_bool() {
            let _ = InvalidateRect(Some(hwnd(&BOX)), None, false);
        }
    }
    schedule(overlay::frame());
}

fn on_timer() {
    overlay::refresh_motion();
    teach_win::tick();
    let changed = {
        let mut st = state();
        let now = Instant::now();
        let mut changed = false;
        if st.card.as_ref().is_some_and(|(_, u)| now >= *u) {
            st.card = None;
            changed = true;
        }
        if st.ring.as_ref().is_some_and(|(_, _, u)| now >= *u) {
            st.ring = None;
            changed = true;
        }
        if st.cursor.is_some_and(|c| now >= c.until) {
            if st.running {
                // A task or Live session is on: the pointer stays (where it
                // last went), so the user always sees Updraft's own pointer.
                if let Some(c) = st.cursor.as_mut() {
                    c.until = now + CURSOR_STAYS;
                }
            } else {
                st.cursor = None;
                changed = true;
            }
        }
        if st.running && st.cursor.is_none() {
            park_cursor(&mut st);
            changed = true;
        }
        changed
    };
    if changed {
        refresh();
    }
}

unsafe extern "system" fn main_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY if wp.0 as i32 == HOTKEY_ID => hotkey_down(),
        WM_HOTKEY if wp.0 as i32 == HOTKEY_LIVE => voice_key(),
        WM_HOTKEY if wp.0 as i32 == HOTKEY_PILL => answer(true),
        WM_HOTKEY if wp.0 as i32 == teach_win::HOTKEY_TEACH => teach_win::toggle_pause(),
        WM_TEACH => teach_win::on_post(),
        WM_TRAY => match (lp.0 & 0xFFFF) as u32 {
            WM_LBUTTONUP => toggle_box(),
            WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(h),
            _ => {}
        },
        WM_REFRESH => on_refresh(),
        WM_SHOW_BOX => show_box(),
        WM_KEY_DIALOG => {
            if key_dialog(true) != keydlg::KeyResult::Saved {
                let mut st = state();
                st.warning = Some(("Add your Gemini API key: right-click the tray icon".into(), None));
                drop(st);
                refresh();
            }
        }
        WM_GLIDE => schedule(overlay::frame()),
        // SAFETY: ends this thread's message loop.
        WM_DEMO_END => unsafe { PostQuitMessage(0) },
        WM_TIMER if wp.0 == TIMER_ID => on_timer(),
        WM_TIMER if wp.0 == TIMER_ANIM => schedule(overlay::frame()),
        WM_TIMER if wp.0 == TIMER_BOX => box_tick(),
        WM_TIMER if wp.0 == TIMER_CARET => caret_tick(),
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

// ------------------------------------------------------------------ task thread

struct UiSurface {
    monitor: Option<Monitor>,
    arbiter: InputArbiter,
    /// After a "Yes" click the hand leaving the button is not a takeover;
    /// until then only Esc twice stops.
    grace: Option<Instant>,
    /// Own-pointer mode: the last Esc (monitor time, seconds).
    last_esc: Option<f64>,
}

/// Where Updraft's pointer waits while nothing is targeted: just right of
/// the orb (top centre of the primary monitor's work area), physical pixels.
fn park_point() -> (f64, f64) {
    let m = overlay::primary();
    let s = m.scale as f64;
    let mw = (m.work.right - m.work.left) as f64 / s;
    let (ox, oy) = render::place::orb(mw as f32);
    (
        m.work.left as f64 + (ox as f64 + render::ORB_R as f64 + 34.0) * s,
        m.work.top as f64 + (oy as f64 + 6.0) * s,
    )
}

/// Show Updraft's pointer parked by the orb (a task or Live just started).
fn park_cursor(st: &mut State) {
    let p = park_point();
    let now = Instant::now();
    st.cursor = Some(CursorNote {
        from: p,
        to: p,
        seq: CURSOR_SEQ.fetch_add(1, Ordering::SeqCst) + 1,
        until: now + CURSOR_STAYS,
    });
    kick();
}

static CARD_WATCH: AtomicBool = AtomicBool::new(false);
static CARD_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// While answer cards show (60 s at most): Esc hides them. A key-state poll,
/// not a second input hook (the task's monitor owns the hook's events).
fn watch_cards_esc() {
    let until = Instant::now() + Duration::from_secs(u64::from(crate::cards::TTL) + 2);
    *CARD_UNTIL.lock().unwrap_or_else(|p| p.into_inner()) = Some(until);
    if CARD_WATCH.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("updraft-cards-esc".into()).spawn(|| {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
        // SAFETY: a key-state query; the first call clears the "pressed since" bit.
        let _ = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) };
        while CARD_UNTIL.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|e| Instant::now() < e) {
            std::thread::sleep(Duration::from_millis(60));
            // SAFETY: as above.
            let k = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } as u16;
            if k & 0x8001 != 0 {
                state().draw_q.push(DrawEv::Clear(crate::drawline::Clear::Kind(crate::drawline::Kind::Card)));
                kick();
                break;
            }
        }
        CARD_WATCH.store(false, Ordering::SeqCst);
    });
}

/// A Runner note on the overlay (v1 tasks and Live alike).
fn apply_note(n: Note) {
    {
        let mut st = state();
        let now = Instant::now();
        match n {
            Note::Status(s) => st.status = s,
            Note::Observed { turn, .. } => st.turns = turn,
            Note::Line(l) => {
                // Live's own lines show through Doing; a delegated job's like a typed task's.
                if st.live.as_ref().is_none_or(|f| f.job.running()) {
                    st.doing = l.clone();
                    st.step = anim::label_text(&l, st.mode == Mode::DryRun);
                }
                st.status = format!("> {l}")
            }
            Note::Step(s) => st.step = s,
            Note::Title(t) => st.title = t,
            Note::Warning(w) => {
                // An app's own save prompt waits for the user: keep saying so longer.
                let secs = if w.contains("your choice") { 20 } else { 6 };
                st.warning = Some((w, Some(now + Duration::from_secs(secs))))
            }
            Note::Thinking(t) => st.thinking = t,
            Note::Ring { x, y } => {
                st.ring = Some((x, y, now + Duration::from_millis(700)));
                st.work_at = Some((x, y));
                // The AI cursor glides from where it is (or from the user's
                // mouse the first time) to the target; the overlay animates it.
                let from = st.cursor.map(|c| c.to).unwrap_or_else(|| {
                    let mut p = POINT::default();
                    // SAFETY: plain query into a local.
                    if unsafe { GetCursorPos(&mut p) }.is_ok() {
                        (p.x as f64, p.y as f64)
                    } else {
                        (x - 120.0, y - 80.0)
                    }
                });
                st.cursor = Some(CursorNote {
                    from,
                    to: (x, y),
                    seq: CURSOR_SEQ.fetch_add(1, Ordering::SeqCst) + 1,
                    until: now + CURSOR_STAYS,
                });
                kick();
            }
            Note::Draw(d) => {
                if let Some(a) = d.shape.anchor() {
                    st.work_at = Some(a.centre());
                }
                if d.shape.kind() == crate::drawline::Kind::Card {
                    watch_cards_esc();
                }
                st.draw_q.push(DrawEv::Add(d));
                kick();
            }
            Note::Clear(c) => {
                st.draw_q.push(DrawEv::Clear(c));
                kick();
            }
            Note::Say(s) => {
                if st.cfg.speak_replies && st.live.is_none() {
                    crate::voice::speak(&s);
                }
                say(&mut st, s, Tone::Working)
            }
            Note::Done(s) => {
                if st.cfg.speak_replies && st.live.is_none() {
                    crate::voice::speak(&s);
                }
                say(&mut st, s, Tone::Done);
                st.flash = Some((Tone::Done, now));
            }
            Note::Usage { usage, .. } => {
                st.tokens_in += usage.input_total();
                st.tokens_out += usage.output;
                if usage.input_total() + usage.output > 0 {
                    crate::usage::add(usage.input_total(), usage.output);
                }
            }
            Note::Acting(a) => {
                st.acting = a;
                if a && let Some(c) = st.cursor.as_mut() {
                    c.until = now + CURSOR_STAYS;
                    let to = c.to;
                    st.ripple = Some((to, now));
                    kick();
                }
            }
            Note::Verdict { action, reason, line } if action == "deny" => {
                st.status = format!("refused {line}: {reason}");
                st.ptr_flash = Some((Tone::Error, now));
            }
            Note::Ran { outcome, .. }
                if ["refused", "failed", "rejected", "not run: the user said no", "expected"]
                    .iter()
                    .any(|p| outcome.starts_with(p)) =>
            {
                st.ptr_flash = Some((Tone::Error, now));
            }
            _ => return,
        }
    }
    refresh();
}

impl Surface for UiSurface {
    fn note(&mut self, n: Note) {
        apply_note(n);
    }

    fn confirm(&mut self, line: &str, reason: &str, secs: u64) -> bool {
        let (tx, rx) = channel();
        let deadline = Instant::now() + Duration::from_secs(secs);
        state().pill = Some(Pill {
            line: line.to_string(),
            reason: reason.to_string(),
            deadline,
            total: Duration::from_secs(secs),
            tx,
        });
        refresh();
        let mut yes = false;
        loop {
            if let Ok(a) = rx.recv_timeout(Duration::from_millis(100)) {
                yes = a;
                break;
            }
            // Input while the pill waits is the answer, not a takeover; Esc means no.
            if let Some(m) = &self.monitor
                && m.drain()
                    .iter()
                    .any(|e| e.tag != EVENT_TAG && matches!(e.kind, UserEventKind::KeyDown { escape: true }))
            {
                break;
            }
            if STOP.load(Ordering::SeqCst) || Instant::now() >= deadline {
                break;
            }
        }
        state().pill = None;
        refresh();
        if let Some(m) = &self.monitor {
            std::thread::sleep(Duration::from_millis(150));
            let _ = m.drain();
        }
        self.grace = Some(Instant::now() + Duration::from_millis(1500));
        yes
    }

    fn paused(&mut self) -> bool {
        PAUSED.load(Ordering::SeqCst)
    }

    fn correction(&mut self) -> Option<String> {
        let mut q = CORRECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        (!q.is_empty()).then(|| q.remove(0))
    }

    fn stop(&mut self) -> Option<String> {
        if STOP.swap(false, Ordering::SeqCst) {
            return Some("stopped by you".into());
        }
        // Typing a correction in the box (and the moment after) is not a takeover.
        let typing = PAUSED.load(Ordering::SeqCst)
            || RESUMED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|t| t.elapsed() < Duration::from_millis(700));
        let in_grace = typing || self.grace.is_some_and(|g| Instant::now() < g);
        let m = self.monitor.as_ref()?;
        if OWN_POINTER.load(Ordering::SeqCst) {
            // The user keeps working: only Esc twice, quickly, stops.
            for e in m.drain() {
                if e.tag == EVENT_TAG || !matches!(e.kind, UserEventKind::KeyDown { escape: true }) {
                    continue;
                }
                if self.last_esc.is_some_and(|t| e.t - t >= 0.0 && e.t - t <= OWN_ESC_S) {
                    return Some("Esc pressed twice".into());
                }
                self.last_esc = Some(e.t);
            }
            return None;
        }
        for e in m.drain() {
            match self.arbiter.observe(e, true) {
                Decision::KillAll => return Some("Esc pressed twice".into()),
                Decision::Interrupt if in_grace => {}
                Decision::Interrupt => {
                    return Some("You took over (your mouse or keyboard). Type \"again\" to run it again.".into());
                }
                Decision::Ignore => {}
            }
        }
        None
    }
}

fn finish(outcome: &Outcome) {
    let mut st = state();
    // Drive marks go 2 s after the task, Guide's after 60 s (they are the steps).
    let guide = if st.live.is_some() { st.live_running_mode } else { st.mode } == Mode::Guide;
    st.draw_q.push(DrawEv::Expire(if guide { 60.0 } else { 2.0 }));
    st.running = false;
    st.acting = false;
    st.thinking = false;
    st.ring = None;
    st.status = outcome.text();
    st.step.clear();
    // The pointer and the orb flash green when done, red when it failed or was refused.
    let tone = match outcome {
        Outcome::Done(_) => Tone::Done,
        Outcome::Stopped(_) => Tone::Working,
        _ => Tone::Error,
    };
    if tone != Tone::Working {
        st.flash = Some((tone, Instant::now()));
    }
    // A done line already said its summary.
    if !matches!(outcome, Outcome::Done(_)) || (st.sub.is_none() && st.card.is_none()) {
        say(&mut st, outcome.text(), tone);
    }
    drop(st);
    refresh();
}

/// "Forget everything": Updraft's own confirm pill, then only the memory
/// folder's files are deleted (the run logs and settings stay).
fn forget_memory() {
    let busy = {
        let st = state();
        st.pill.is_some() || st.running
    };
    if busy {
        let mut st = state();
        say(&mut st, "Finish or stop the current task first, then choose Forget everything.".into(), Tone::Error);
        drop(st);
        refresh();
        return;
    }
    let (tx, rx) = channel();
    let secs = 15;
    state().pill = Some(Pill {
        line: "Forget everything Updraft remembers".into(),
        reason: "deletes me.md, lessons.md and routines.json in the memory folder; this cannot be undone".into(),
        deadline: Instant::now() + Duration::from_secs(secs),
        total: Duration::from_secs(secs),
        tx,
    });
    refresh();
    let yes = rx.recv_timeout(Duration::from_secs(secs)).unwrap_or(false);
    state().pill = None;
    let msg = if yes {
        match crate::memory::forget_all() {
            Ok(n) => format!("Memory cleared ({n} files deleted)."),
            Err(e) => format!("Could not clear the memory: {e}"),
        }
    } else {
        "Nothing was deleted.".into()
    };
    let mut st = state();
    say(&mut st, msg, if yes { Tone::Done } else { Tone::Working });
    drop(st);
    refresh();
}

fn task_thread(text: String) {
    let (cfg, mode0, model) = {
        let st = state();
        (st.cfg.clone(), st.mode, st.model.clone())
    };
    let (mut mode, mut request) = match text.strip_prefix('?') {
        Some(rest) => (Mode::Guide, rest.trim().to_string()),
        None => (mode0, text.clone()),
    };
    // "again": the last request or instant command, in the mode it ran in.
    if instant::parse(&request) == Some(InstantCmd::Again) {
        let last = state().last.clone(); // the guard is dropped here; finish() locks again
        match last {
            Some((m, l)) => {
                mode = m;
                request = l;
            }
            None => {
                finish(&Outcome::Failed("nothing to repeat yet".into()));
                return;
            }
        }
    } else {
        state().last = Some((mode, request.clone()));
    }
    // Let the window that was in front take focus back.
    std::thread::sleep(Duration::from_millis(200));
    let log = Log::new(Some(runs_dir()));
    log.record(
        "task",
        serde_json::json!({"text": request, "mode": mode.as_str(), "model": model}),
    );
    let mut surface = UiSurface {
        monitor: Monitor::start().ok(),
        arbiter: InputArbiter::new(),
        last_esc: None,
        grace: None,
    };
    let mut cfg = cfg;
    cfg.model = model;
    let start_sensitive = winsys::user_window()
        .is_some_and(|f| crate::memory::sensitive(&cfg.block_list, &f.exe, &f.title));
    let outcome = run_task(&cfg, &mut surface, &log, mode, &request);
    log.record("end", serde_json::json!({"outcome": outcome.text()}));
    if instant::parse(&request).is_none() {
        let engine = if cfg!(feature = "claude") { format!("Claude {}", cfg.model) } else { "Updraft (no model)".into() };
        crate::memory::after_run(&log, &request, &engine, mode == Mode::Drive, Some(&outcome), start_sensitive);
    }
    drop(surface);
    finish(&outcome);
}

fn run_task(cfg: &Config, surface: &mut UiSurface, log: &Log, mode: Mode, request: &str) -> Outcome {
    let cwd = data_dir().join("brain-cwd");
    let mut claude = |model: &str| {
        let exe = find_claude(&cfg.claude_path)?;
        let mut st = state();
        let c = st.spare.take(&exe, model, SYSTEM_PROMPT, &cwd);
        // The next spare starts at once (on the strong brain, the usual
        // pick); its start-up runs while this task works.
        st.spare.refill(&exe, &cfg.brain_model, SYSTEM_PROMPT, &cwd);
        c
    };
    crate::task::run_request(cfg, surface, log, mode, request, None, &mut claude)
}

// ------------------------------------------------------------------ live mode

/// End the Live session, if one runs (Esc twice does the same from its own watcher).
fn end_live(why: &str) {
    if let Some(f) = state().live.clone() {
        f.end(why);
    }
}

fn toggle_live() {
    if state().live.is_some() {
        end_live("Live turned off");
        refresh();
        return;
    }
    start_live(None);
}

/// Start a Gemini Live session: by voice (None: the microphone is on), or
/// for a typed request (no microphone; it ends by itself when the job is
/// done and nothing more is typed). Needs the key and the one-time notice.
fn start_live(typed: Option<(String, Mode)>) {
    let (busy, accepted) = {
        let st = state();
        (st.running, st.cfg.live_disclosure_accepted)
    };
    let say = |msg: String| {
        say(&mut state(), msg, Tone::Working);
        refresh();
    };
    if busy {
        return say("A task is running; Live starts when it ends (Esc twice stops it).".into());
    }
    // No key: ask for it (the key dialog), else say how to add one. Never a silent demo.
    match creds::read(KEY_TARGET) {
        Ok(Some(_)) => {}
        Ok(None) if cfg!(feature = "claude") => return say(creds::no_key_message()),
        Ok(None) => {
            if key_dialog(true) != keydlg::KeyResult::Saved {
                return say(creds::no_key_message());
            }
        }
        Err(e) => return say(e),
    }
    if !accepted {
        let msg: Vec<u16> = live_session::DISCLOSURE.encode_utf16().chain([0]).collect();
        // SAFETY: a modal box owned by our main window; the text lives for the call.
        let answer = unsafe {
            MessageBoxW(
                Some(hwnd(&MAIN)),
                PCWSTR(msg.as_ptr()),
                w!("Updraft Live: what is sent to Google"),
                MB_YESNO | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
        if answer != IDYES {
            return say("Live not started: the notice was not accepted. Nothing was sent.".into());
        }
        if let Err(e) = crate::config::accept_live_disclosure() {
            say(format!("Live starts, but the choice could not be saved: {e}"));
        }
        state().cfg.live_disclosure_accepted = true;
    }
    let flags = Arc::new(Flags::default());
    let mic = typed.is_none();
    let mode = match &typed {
        Some((text, mode)) => {
            flags.push_typed(text);
            flags
                .idle_end_secs
                .store(crate::live::agent::TYPED_IDLE_SECS, Ordering::SeqCst);
            *mode
        }
        None => state().live_mode,
    };
    {
        let mut st = state();
        st.running = true;
        st.live = Some(flags.clone());
        // Live starts (Ctrl+Shift+Space or the tray): the orb is born.
        st.summon_n += 1;
        st.summon_at = Some(Instant::now());
        if st.cursor.is_none() {
            park_cursor(&mut st);
        }
        st.live_line = "connecting\u{2026}".into();
        st.draw_q.push(DrawEv::Clear(crate::drawline::Clear::All));
        st.card = None;
        st.sub = None;
        st.warning = None;
        st.flash = None;
        if let Some((text, mode)) = &typed {
            heard(&mut st, text.clone());
            st.title = title_of(text);
            st.last = Some((*mode, text.clone()));
        }
    }
    STOP.store(false, Ordering::SeqCst);
    refresh();
    std::thread::spawn(move || live_thread(flags, mode, mic));
}

fn live_thread(flags: Arc<Flags>, mode: Mode, mic: bool) {
    let (mut cfg, model) = {
        let mut st = state();
        st.live_running_mode = mode;
        (st.cfg.clone(), st.model.clone())
    };
    // Delegated tasks use the model picked in the tray, as the box does.
    cfg.model = model;
    let opts = LiveOpts {
        fake: false,
        mode,
        expect: None,
        audio_file: None,
        test: false,
        keep_warm: true,
        mic,
    };
    let result = live_session::run(&cfg, &opts, Arc::new(UiShow), flags);
    let mut st = state();
    st.live = None;
    st.live_line.clear();
    st.doing.clear();
    st.running = false;
    st.acting = false;
    st.thinking = false;
    st.ring = None;
    let (msg, tone) = match result {
        Ok(s) => (
            format!(
                "Live ended: {} ({} s, {} actions)",
                s.ended, s.seconds, s.stats.tool_calls
            ),
            Tone::Working,
        ),
        Err(e) => (e, Tone::Error),
    };
    st.status = msg.clone();
    if tone == Tone::Error {
        st.flash = Some((Tone::Error, Instant::now()));
    }
    // Out of Gemini quota: say so plainly (there is no other model to fall back on).
    let quota = is_quota(&msg);
    if quota {
        mark_quota_spent();
        st.warning = Some((QUOTA_WARNING.into(), Some(Instant::now() + Duration::from_secs(30))));
    }
    say(&mut st, msg, tone);
    drop(st);
    refresh();
    if quota && cfg!(feature = "claude") {
        // SAFETY: posting to our own main window.
        unsafe {
            let _ = PostMessageW(Some(hwnd(&MAIN)), WM_SHOW_BOX, WPARAM(0), LPARAM(0));
        }
    }
}

/// The warning pill when Gemini has no quota left.
const QUOTA_WARNING: &str = if cfg!(feature = "claude") {
    "Gemini quota used up \u{2013} type a task (Ctrl+Space) or talk to Claude (Ctrl+Shift+Space)"
} else {
    "Gemini limit reached for now \u{2013} wait a minute and try again"
};

fn is_quota(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("out of quota") || m.contains("resource_exhausted") || m.contains("no quota")
}

/// A Live status line that deserves the warning pill.
fn live_warning(status: &str) -> Option<String> {
    let s = status.to_lowercase();
    if s.contains("reconnect") || s.contains("slow") || s.contains("connection lost") {
        Some("Slow connection".into())
    } else if s.contains("hidden") || s.contains("private") {
        Some("A private window is on screen: Live sees nothing".into())
    } else {
        None
    }
}

/// What a Live session shows: the badge line, cards, the pill.
struct UiShow;

impl Show for UiShow {
    fn live(&self, n: UiNote) {
        {
            let mut st = state();
            let now = Instant::now();
            match n {
                UiNote::User { text, .. } => heard(&mut st, text),
                UiNote::Agent { text, .. } => say(&mut st, text, Tone::Working),
                UiNote::Say(s) => say(&mut st, s, Tone::Working),
                UiNote::Doing(s) => st.doing = s,
                UiNote::Interrupted => {
                    st.sub = None;
                    st.spoke = None;
                }
                UiNote::Status(s) => {
                    if live_warning(&s).is_some() {
                        st.warning = live_warning(&s).map(|w| (w, Some(now + Duration::from_secs(10))));
                    }
                    st.live_line = s;
                }
                UiNote::Error(e) => {
                    if is_quota(&e) {
                        mark_quota_spent();
                        st.warning = Some((QUOTA_WARNING.into(), Some(now + Duration::from_secs(30))));
                    }
                    say(&mut st, e, Tone::Error);
                    st.flash = Some((Tone::Error, now));
                }
            }
        }
        refresh();
    }

    fn task(&self, n: Note) {
        apply_note(n);
    }

    /// Yes only by a click or Ctrl+Shift+Y; Esc (one press, seen by the
    /// session's watcher), Stop, the end of Live or the timeout are No.
    fn confirm(&self, line: &str, reason: &str, secs: u64, flags: &Flags) -> bool {
        let (tx, rx) = channel();
        let deadline = Instant::now() + Duration::from_secs(secs);
        state().pill = Some(Pill {
            line: line.to_string(),
            reason: reason.to_string(),
            deadline,
            total: Duration::from_secs(secs),
            tx,
        });
        refresh();
        let mut yes = false;
        loop {
            if let Ok(a) = rx.recv_timeout(Duration::from_millis(100)) {
                yes = a;
                break;
            }
            if flags.ended()
                || flags.cancel.load(Ordering::SeqCst)
                || STOP.load(Ordering::SeqCst)
                || Instant::now() >= deadline
            {
                break;
            }
        }
        state().pill = None;
        refresh();
        yes
    }

    fn clear_marks(&self) {
        state().draw_q.push(DrawEv::Clear(crate::drawline::Clear::All));
        kick();
    }
}

// ------------------------------------------------------------------ setup

unsafe fn class(name: PCWSTR, proc: WNDPROC, inst: HINSTANCE, brush: Option<HBRUSH>) {
    // SAFETY: registering a class of this module.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush.unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

fn new_state(cfg: Config, status: String) -> State {
    State {
        edge_glow: cfg.edge_glow,
        mode: cfg.mode,
        live_mode: cfg.live_mode,
        live_running_mode: cfg.live_mode,
        model: cfg.model.clone(),
        cfg,
        running: false,
        status,
        card: None,
        card_tone: Tone::Working,
        ring: None,
        cursor: None,
        draw_q: Vec::new(),
        acting: false,
        pill: None,
        prev_fg: 0,
        last: None,
        turns: 0,
        tokens_in: 0,
        tokens_out: 0,
        spare: Spare::default(),
        live: None,
        title: String::new(),
        step: String::new(),
        thinking: false,
        warning: None,
        sub: None,
        spoke: None,
        work_at: None,
        teach_key: false,
        box_open: false,
        hearing: false,
        summon_n: 0,
        summon_at: None,
        doing: String::new(),
        ripple: None,
        live_line: String::new(),
        flash: None,
        ptr_flash: None,
    }
}

/// A hidden overlay layer (shown by the overlay when it has something to
/// draw): click-through, or of `clicks` class when it has buttons (its
/// transparent pixels still let clicks through).
unsafe fn layer(inst: HINSTANCE, name: PCWSTR, clicks: Option<PCWSTR>) -> HWND {
    let mut ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    if clicks.is_none() {
        ex |= WS_EX_TRANSPARENT;
    }
    let class = clicks.unwrap_or(w!("UpdraftLayer"));
    // SAFETY: a popup of our own class.
    unsafe {
        CreateWindowExW(ex, class, name, WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None).unwrap_or_default()
    }
}

/// Every window but the tray: main (messages, timers), the overlay layers,
/// the pill and the command box. Returns the main window.
unsafe fn create_windows(main_class: PCWSTR, ring_ms: u64) -> Result<HWND, String> {
    // SAFETY: Win32 setup on the UI thread; every handle is ours.
    unsafe {
        let inst = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default();
        let bg = CreateSolidBrush(BOX_BG);
        DARK_BRUSH.store(bg.0 as isize, Ordering::SeqCst);
        class(main_class, Some(main_proc), inst, None);
        class(w!("UpdraftLayer"), Some(layer_proc), inst, None);
        class(w!("UpdraftBox"), Some(box_proc), inst, Some(bg));
        class(w!("UpdraftPill"), Some(pill_proc), inst, None);
        class(w!("UpdraftBar"), Some(bar_proc), inst, None);

        let main = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            main_class,
            w!("Updraft"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst),
            None,
        )
        .map_err(|e| format!("window: {e}"))?;
        MAIN.store(main.0 as isize, Ordering::SeqCst);

        // Creation order is z-order among the topmost layers: glow lowest, cursor highest.
        let glow = layer(inst, w!("Updraft glow"), None);
        let spot = layer(inst, w!("Updraft spotlight"), None);
        let marks = layer(inst, w!("Updraft marks"), None);
        let card = layer(inst, w!("Updraft card"), None);
        let subs = layer(inst, w!("Updraft subtitles"), None);
        let bar = layer(inst, w!("Updraft task"), Some(w!("UpdraftBar")));
        let orb = layer(inst, w!("Updraft orb"), None);
        let sprite = layer(inst, w!("Updraft pointer"), None);
        let toast = layer(inst, w!("Updraft job toasts"), None);
        let rail = layer(inst, w!("Updraft teach steps"), None);
        let pill = layer(inst, w!("Updraft confirm"), Some(w!("UpdraftPill")));
        PILL.store(pill.0 as isize, Ordering::SeqCst);

        let bx = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("UpdraftBox"),
            w!("Updraft"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst),
            None,
        )
        .unwrap_or_default();
        BOX.store(bx.0 as isize, Ordering::SeqCst);
        // Windows 11: rounded corners, dark frame, a quiet border. Older
        // Windows ignores these. (No Mica/Acrylic: the classic EDIT child
        // paints with GDI, which turns see-through on a backdrop; the box
        // keeps its solid dark surface instead.)
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            bx,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const c_void,
            std::mem::size_of_val(&round) as u32,
        );
        let dark = windows::core::BOOL(1);
        let _ = DwmSetWindowAttribute(
            bx,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            std::mem::size_of_val(&dark) as u32,
        );
        let border = bgr(theme::BOX_LINE);
        let _ = DwmSetWindowAttribute(
            bx,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const c_void,
            std::mem::size_of_val(&border) as u32,
        );
        const ES_AUTOHSCROLL: u32 = 0x0080;
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL),
            0,
            0,
            10,
            10,
            Some(bx),
            None,
            Some(inst),
            None,
        )
        .unwrap_or_default();
        EDIT.store(edit.0 as isize, Ordering::SeqCst);
        let edit_fn: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = edit_proc;
        let old = SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_fn as usize as isize);
        EDIT_PROC.store(old, Ordering::SeqCst);

        // Updraft's own windows never show in a screenshot (checked; a layer
        // that cannot be hidden is never shown).
        if !overlay::exclude_from_capture(bx) {
            eprintln!("the command box could not be hidden from capture");
        }
        if !overlay::init(
            overlay::Windows {
                sprite,
                glow,
                orb,
                bar,
                subs,
                card,
                marks,
                spot,
                toast,
                pill,
                rail,
            },
            ring_ms,
        ) {
            return Err("the overlay could not start (Direct2D)".into());
        }
        layout_box(overlay::primary().scale);
        Ok(main)
    }
}

pub fn run(cfg: Config) -> i32 {
    // SAFETY: Win32 setup on the main thread; every handle is ours.
    unsafe {
        let _mutex = match CreateMutexW(None, true, w!("Local\\Updraft.SingleInstance")) {
            Ok(m) if GetLastError() != ERROR_ALREADY_EXISTS => m,
            _ => {
                // Already running: ask that copy to open its box, so double-clicking
                // the exe again visibly does something.
                use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, FindWindowW};
                if let Ok(main) = FindWindowW(w!("UpdraftMain"), None) {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let _ = PostMessageW(Some(main), WM_SHOW_BOX, WPARAM(0), LPARAM(0));
                }
                return 0;
            }
        };
        if let Err(e) = freefall_windows::win::init() {
            eprintln!("{e}");
            return 1;
        }
        // No silent demo mode: a missing CLI is said in the box.
        let claude = find_claude(&cfg.claude_path);
        let status = match &claude {
            Err(e) if cfg!(feature = "claude") => e.clone(),
            _ => "Ctrl+Space types, Ctrl+Shift+Space talks. Esc twice stops.".to_string(),
        };
        let ring_ms = cfg.ring_ms;
        let _ = STATE.set(Mutex::new(new_state(cfg, status)));
        // Start the warm spare now (spawning sends nothing, so it costs no tokens).
        if let Ok(exe) = &claude {
            let cfg = state().cfg.clone();
            state()
                .spare
                .refill(exe, &cfg.brain_model, SYSTEM_PROMPT, &data_dir().join("brain-cwd"));
        }
        let main = match create_windows(w!("UpdraftMain"), ring_ms) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };

        if RegisterHotKey(Some(main), HOTKEY_ID, MOD_CONTROL | MOD_NOREPEAT, VK_SPACE.0 as u32).is_err() {
            state().status = "Ctrl+Space is taken by another app; click the tray icon".into();
        }
        // The voice key: Ctrl+Shift+Space starts the voice picked in the tray
        // (the tray's Live item does the same for Gemini if it is taken).
        let _ = RegisterHotKey(
            Some(main),
            HOTKEY_LIVE,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            VK_SPACE.0 as u32,
        );
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: main,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: tray_icon(),
            ..Default::default()
        };
        for (i, c) in "Updraft: Ctrl+Space types, Ctrl+Shift+Space talks".encode_utf16().enumerate() {
            nid.szTip[i] = c;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        SetTimer(Some(main), TIMER_ID, 250, None);
        // First start with no Gemini key: ask for it at once (the key dialog);
        // otherwise show the box once, so launching the exe is visibly answered
        // (otherwise only a tray icon appears, often hidden in the overflow).
        if !cfg!(feature = "claude") && matches!(creds::read(KEY_TARGET), Ok(None)) {
            let _ = PostMessageW(Some(main), WM_KEY_DIALOG, WPARAM(0), LPARAM(0));
        } else {
            let _ = PostMessageW(Some(main), WM_SHOW_BOX, WPARAM(0), LPARAM(0));
        }
        // The orb is born at start.
        summon();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        end_live("Updraft quit");
        state().spare.clear();
        overlay::shutdown();
        0
    }
}

/// `--ui-demo`: the overlay, pill and box only. No single-instance lock (the
/// tray copy may be running), no Claude, no hotkeys, no tray icon, no input
/// hooks, no capture and no network. `script` runs on its own thread and
/// drives `State` as a task would; the demo ends when it returns.
pub fn run_demo(script: fn()) -> i32 {
    DEMO.store(true, Ordering::SeqCst);
    run_overlay(Config::default(), "Demo: nothing runs, nothing is sent.", Box::new(script))
}

/// `--act-test`: lines run in Drive with Updraft's own pointer (never the
/// user's mouse), on the overlay, with no network and no Claude. After each
/// line: the outcome, whether the pointer window shows and where, and the
/// user's cursor before and after (it must not move). Written to
/// `act-test.txt` in the data folder.
pub fn run_act_test(mut cfg: Config, lines: Vec<String>) -> i32 {
    cfg.use_my_mouse = false;
    let run_cfg = cfg.clone();
    run_overlay(
        cfg,
        "act test",
        Box::new(move || {
            use std::io::Write;
            let out_path = data_dir().join("act-test.txt");
            let mut out = std::fs::File::create(&out_path).ok();
            let mut w = |s: String| {
                if let Some(f) = out.as_mut() {
                    let _ = writeln!(f, "{s}");
                }
            };
            std::thread::sleep(Duration::from_millis(800));
            {
                let mut st = state();
                st.running = true;
                st.mode = Mode::Drive;
                park_cursor(&mut st);
            }
            refresh();
            std::thread::sleep(Duration::from_millis(1200));
            w(format!("start: pointer {}", pointer_state()));
            let log = Log::new(Some(runs_dir()));
            let mut surface = UiSurface {
                monitor: None,
                arbiter: InputArbiter::new(),
                last_esc: None,
                grace: None,
            };
            match Runner::new(&run_cfg, &mut surface, &log, Mode::Drive) {
                Err(e) => w(format!("runner: {e}")),
                Ok(mut runner) => {
                    for l in &lines {
                        let before = winsys::cursor_pos();
                        let input0 = last_input_tick();
                        let outcome = if crate::system::parse(l).is_some() {
                            runner.live_line(l).outcome
                        } else {
                            match runner.live_view(1280, None) {
                                Err(o) => format!("no view: {}", o.text()),
                                Ok(()) => {
                                    let win = runner
                                        .live_window()
                                        .map(|f| format!("{} {:?} desktop={}", f.exe_name(), f.title, f.is_desktop()))
                                        .unwrap_or_default();
                                    // `press-name "X"`: click the table row named X (#N).
                                    let line = match l.strip_prefix("press-name ") {
                                        Some(name) => {
                                            let name = name.trim().trim_matches('"').to_lowercase();
                                            let n = runner
                                                .live_table()
                                                .iter()
                                                .find(|e| crate::observe::name_of(e).to_lowercase() == name)
                                                .and_then(|e| e.n);
                                            match n {
                                                Some(n) => format!("click #{n}"),
                                                None => format!(
                                                    "say \"not in the table ({} rows)\"",
                                                    runner.live_table().len()
                                                ),
                                            }
                                        }
                                        None => l.clone(),
                                    };
                                    format!("[{win}; {} rows] {line} -> {}", runner.live_table().len(), runner.live_line(&line).outcome)
                                }
                            }
                        };
                        std::thread::sleep(Duration::from_millis(900));
                        let ptr = pointer_state();
                        let after = winsys::cursor_pos();
                        let input1 = last_input_tick();
                        w(format!(
                            "{l}\t{outcome}\tpointer {ptr}\tuser cursor {before:?} -> {after:?}{}\tlast input tick {}",
                            if before == after { " (unchanged)" } else { " (MOVED)" },
                            if input0 == input1 { "unchanged (no real input)".to_string() } else { format!("CHANGED {input0} -> {input1}") }
                        ));
                        std::thread::sleep(Duration::from_millis(1500));
                    }
                    runner.release();
                }
            }
            {
                let mut st = state();
                st.running = false;
            }
        }),
    )
}

/// GetLastInputInfo: changes on any real (or injected) mouse or key input.
fn last_input_tick() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: a sized out struct.
    let _ = unsafe { GetLastInputInfo(&mut li) };
    li.dwTime
}

/// The pointer window: shown or not, where, and hidden from capture.
fn pointer_state() -> String {
    let st = state();
    let target = st.cursor.map(|c| c.to);
    drop(st);
    // SAFETY: plain queries of our own window.
    unsafe {
        let Ok(h) = FindWindowW(PCWSTR::null(), w!("Updraft pointer")) else {
            return "window missing".into();
        };
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let mut aff = 0u32;
        let _ = GetWindowDisplayAffinity(h, &mut aff);
        format!(
            "visible={} rect=({},{})-({},{}) capture-excluded={} target={:?}",
            IsWindowVisible(h).as_bool(),
            r.left,
            r.top,
            r.right,
            r.bottom,
            aff == WDA_EXCLUDEFROMCAPTURE.0,
            target.map(|(x, y)| (x.round(), y.round()))
        )
    }
}

fn run_overlay(cfg: Config, status: &str, script: Box<dyn FnOnce() + Send>) -> i32 {
    // SAFETY: Win32 setup on the main thread; every handle is ours.
    unsafe {
        if let Err(e) = freefall_windows::win::init() {
            eprintln!("{e}");
            return 1;
        }
        let ring_ms = cfg.ring_ms;
        let _ = STATE.set(Mutex::new(new_state(cfg, status.into())));
        let main = match create_windows(w!("UpdraftDemoMain"), ring_ms) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        SetTimer(Some(main), TIMER_ID, 250, None);
        let main_raw = main.0 as isize;
        std::thread::spawn(move || {
            script();
            // SAFETY: posting to our own main window.
            let _ = PostMessageW(
                Some(HWND(main_raw as *mut c_void)),
                WM_DEMO_END,
                WPARAM(0),
                LPARAM(0),
            );
        });
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        overlay::shutdown();
        0
    }
}

/// The tray icon: Updraft's own icon (resource 1, linked from
/// assets/updraft.res) at the small-icon size, else the stock app icon.
fn tray_icon() -> HICON {
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        match LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) {
            Ok(h) if !h.is_invalid() => HICON(h.0),
            _ => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    #[test]
    fn a_quota_close_blocks_only_its_own_model_today() {
        let old = "gemini-live-1";
        assert_eq!(crate::live::DEFAULT_MODEL, "gemini-4-live");
        assert!(quota_marks(&format!("2026-12-21 {old}"), "2026-12-21", old));
        assert!(quota_marks("2026-12-21", "2026-12-21", old), "old marker = the old default model");
        assert!(!quota_marks("2026-12-21", "2026-12-21", "gemini-4-live"));
        assert!(!quota_marks(&format!("2026-12-21 {old}"), "2026-12-21", "gemini-4-live"));
        assert!(quota_marks("2026-12-21 gemini-4-live", "2026-12-21", "gemini-4-live"));
        assert!(!quota_marks("2026-12-20 gemini-4-live", "2026-12-21", "gemini-4-live"));
        assert!(!quota_marks("", "2026-12-21", old));
        // The plain quota close is caught too, and never offers a model this build lacks.
        let m = crate::live::gemini::plain_close(1011, "You exceeded your current quota").unwrap();
        assert!(is_quota(&m));
        if !cfg!(feature = "claude") {
            assert!(!QUOTA_WARNING.contains("Claude") && !m.contains("Claude"));
            assert!(!QUOTA_WARNING.to_lowercase().contains("unlimited"));
        }
    }

    #[test]
    fn a_gemini_quota_error_shows_the_quota_warning() {
        // The real 429 text from live::gemini, and Gemini's own status word.
        assert!(is_quota(
            "Gemini Live refused the connection (HTTP 429) Gemini says too many requests or no quota left."
        ));
        assert!(is_quota("{\"status\": \"RESOURCE_EXHAUSTED\"}"));
        assert!(!is_quota("Gemini Live refused the connection (HTTP 404)"));
        assert_eq!(live_warning("reconnecting (2 of 5)").as_deref(), Some("Slow connection"));
        assert_eq!(live_warning("listening"), None);
    }

    #[test]
    fn edit_colours_are_bgr() {
        assert_eq!(bgr(0x112233), COLORREF(0x0033_2211));
        assert_eq!(BOX_BG, COLORREF(0x001F_1917));
    }

    #[test]
    fn the_cursor_stays_six_seconds_and_the_glide_beats_the_click() {
        assert_eq!(CURSOR_STAYS, Duration::from_secs(6));
        let ring_ms = Config::default().ring_ms;
        let g = anim::Glide::new((0.0, 0.0), (1500.0, 800.0), 0.0, ring_ms, false);
        let p = g.pos(ring_ms as f64 / 1000.0);
        assert!((p.0 - 1500.0).abs() < 1.0 && (p.1 - 800.0).abs() < 1.0, "{p:?}");
    }
}
