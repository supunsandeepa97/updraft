//! The overlay: small per-pixel-alpha layered windows (topmost, never
//! activated, excluded from capture), each drawn with Direct2D and presented
//! with `UpdateLayeredWindow`:
//!
//! - **orb**: the animated orb at the top centre of the monitor Updraft works
//!   on (idle, listening, thinking, working, speaking, waiting, error, done);
//! - **bar**: the task pill under it (title or "Listening", what it does now,
//!   a stop button) and the warning pill; it takes clicks for the stop button
//!   only (transparent pixels pass clicks through);
//! - **subs**: subtitles (say/done text, Live transcripts) under the pills;
//! - **sprite**: the AI pointer, its label, target ring and click ripple;
//! - **glow**: the optional edge glow (off by default), drawn once; its
//!   breathing and fades only change the window's constant alpha;
//! - **card**: the answer card for long answers, bottom-centre;
//! - **marks**: the Guide marks;
//! - **pill**: the confirm pill (Yes and No are buttons).
//!
//! `frame()` runs on the UI thread on every refresh and animation tick. It
//! reads `State` once, drops the lock, advances the motion, redraws only the
//! layers that changed and says how soon it needs the next tick (60 fps while
//! something moves, 30 fps for the orb and other loops, otherwise no timer).

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowDisplayAffinity, SW_HIDE, SW_SHOWNOACTIVATE, SetWindowDisplayAffinity, ShowWindow, WDA_EXCLUDEFROMCAPTURE,
};

use super::anim::{self, Fade, Glide, OrbState, Tone};
use super::render::{
    self, BarView, BoxView, Btn, CursorView, OrbView, PillView, RectF, Screen, SubView, place, theme,
};
use crate::config::Mode;

/// How soon the overlay wants its next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Fast,
    Slow,
    /// Marks on screen, nothing moving: a cheap 100 ms check that their
    /// windows have not moved.
    Watch,
    Idle,
}

impl Pace {
    fn max(self, o: Pace) -> Pace {
        match (self, o) {
            (Pace::Fast, _) | (_, Pace::Fast) => Pace::Fast,
            (Pace::Slow, _) | (_, Pace::Slow) => Pace::Slow,
            (Pace::Watch, _) | (_, Pace::Watch) => Pace::Watch,
            _ => Pace::Idle,
        }
    }
    pub fn ms(self) -> Option<u32> {
        match self {
            Pace::Fast => Some(16),
            Pace::Slow => Some(33),
            Pace::Watch => Some(100),
            Pace::Idle => None,
        }
    }
}

/// A monitor: its full and work rectangles (pixels) and its scale (DPI / 96).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mon {
    pub full: RECT,
    pub work: RECT,
    pub scale: f32,
}

impl Mon {
    pub fn dpi(&self) -> f32 {
        96.0 * self.scale
    }
}

fn mon_info(m: windows::Win32::Graphics::Gdi::HMONITOR) -> Mon {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dx, mut dy) = (96u32, 96u32);
    // SAFETY: plain queries into locals.
    unsafe {
        let _ = GetMonitorInfoW(m, &mut mi);
        if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
            dx = 96;
        }
    }
    Mon {
        full: mi.rcMonitor,
        work: mi.rcWork,
        scale: dx.max(48) as f32 / 96.0,
    }
}

/// The monitor holding a screen point (nearest if none).
pub fn mon_at(x: f64, y: f64) -> Mon {
    // SAFETY: a plain query.
    mon_info(unsafe {
        MonitorFromPoint(
            POINT {
                x: x as i32,
                y: y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    })
}

pub fn primary() -> Mon {
    // SAFETY: a plain query.
    mon_info(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) })
}

/// Hide `h` from every screen capture; false if Windows did not take it.
pub fn exclude_from_capture(h: HWND) -> bool {
    let mut got = 0u32;
    // SAFETY: our own window.
    unsafe {
        let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
        GetWindowDisplayAffinity(h, &mut got).is_ok() && got == WDA_EXCLUDEFROMCAPTURE.0
    }
}

/// One layered window.
struct Layer {
    hwnd: HWND,
    shown: bool,
    /// Capture exclusion confirmed; a window without it is never shown.
    safe: bool,
    /// Screen rectangle in pixels (x, y, w, h).
    rect: (i32, i32, i32, i32),
}

impl Layer {
    fn new(hwnd: HWND) -> Layer {
        Layer {
            hwnd,
            shown: false,
            safe: !hwnd.is_invalid() && exclude_from_capture(hwnd),
            rect: (0, 0, 0, 0),
        }
    }

    fn show(&mut self) {
        if !self.shown && self.safe {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.shown = true;
        }
    }

    fn hide(&mut self) {
        if self.shown {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }
}

fn alpha(level: f64) -> u8 {
    (level.clamp(0.0, 1.0) * 255.0).round() as u8
}

// ------------------------------------------------------------------ what State says

/// One read of `State`, taken under its lock and used without it.
struct Snap {
    cursor: Option<super::CursorNote>,
    ring: Option<(f64, f64, Instant)>,
    ripple: Option<((f64, f64), Instant)>,
    doing: String,
    dry_run: bool,
    waiting: bool,
    thinking: bool,
    acting: bool,
    flash: Option<(Tone, Instant)>,
    /// A refused or failed line: the pointer's ring turns red briefly.
    ptr_flash: Option<(Tone, Instant)>,
    /// Config `pointer_color = "warm"` (Freefall's coral; blue otherwise).
    warm: bool,
    glow: bool,
    /// The orb's state, None when it is hidden; the mic level (0..1).
    orb: Option<OrbState>,
    level: f64,
    bar: Option<BarView>,
    sub: Option<SubView>,
    card: Option<(String, Tone)>,
    /// Draw-toolkit events since the last frame.
    draws: Vec<super::DrawEv>,
    /// Delegated-job updates for the toasts: tone, job title, text.
    toasts: Vec<(super::toast::Tone, String, String)>,
    pill: Option<(String, String, Instant, Duration)>,
    /// A point on the monitor the agent works on.
    work_at: Option<(f64, f64)>,
    /// Watch and teach: the recording (rail chips, paused or private).
    teach: Option<crate::teach::session::View>,
    /// Ctrl+Alt+Space was registered (else the rail says "use the tray").
    teach_key: bool,
    /// Summons so far (start, Ctrl+Shift+Space, voice start): a new one is a birth.
    summon: u64,
    /// A job Gemini handed to Claude runs (its start is the hand-off trail).
    delegating: bool,
    /// Config `ui_effects = "calm"`: the futuristic effects are short fades.
    calm: bool,
}

/// How long the orb stays after a task ends (with its done/error colour).
const ORB_AFTER: Duration = Duration::from_millis(2600);

fn snap(now: Instant) -> Snap {
    let mut st = super::state();
    let live = st.live.as_ref();
    let busy = live.is_some_and(|f| f.busy.load(Ordering::SeqCst));
    // A job Gemini handed to Claude: the pill shows its title, the orb and
    // pointer follow Claude.
    let job = live.filter(|f| f.job.running());
    let job_acting = job.is_some_and(|f| f.job.acting.load(Ordering::SeqCst));
    let job_thinking = job.is_some_and(|f| f.job.thinking.load(Ordering::SeqCst));
    let delegating = job.is_some();
    let mode = if live.is_some() { st.live_running_mode } else { st.mode };
    let recent = |t: Option<Instant>, d: Duration| t.is_some_and(|t| now.saturating_duration_since(t) < d);
    let flash = st.flash.filter(|(_, at)| now.saturating_duration_since(*at) < ORB_AFTER);
    let spoke = recent(st.spoke, Duration::from_millis(1400));
    let sub = st
        .sub
        .as_ref()
        .filter(|(_, _, until)| now < *until)
        .map(|(t, user, _)| SubView {
            text: t.clone(),
            user: *user,
        });
    let state = if st.hearing {
        Some(OrbState::Listening)
    } else if st.pill.is_some() {
        Some(OrbState::Waiting)
    } else if let Some((Tone::Error, _)) = flash {
        Some(OrbState::Error)
    } else if job.is_some() {
        // Claude acting wins over Gemini speaking.
        Some(if job_acting || busy {
            OrbState::Working
        } else if job_thinking || st.thinking {
            OrbState::Thinking
        } else if spoke {
            OrbState::Speaking
        } else {
            OrbState::Working
        })
    } else if live.is_some() {
        Some(if st.thinking {
            OrbState::Thinking
        } else if busy || st.acting {
            OrbState::Working
        } else if spoke {
            OrbState::Speaking
        } else {
            OrbState::Listening
        })
    } else if st.running {
        Some(if st.thinking {
            OrbState::Thinking
        } else if spoke && !st.acting {
            OrbState::Speaking
        } else {
            OrbState::Working
        })
    } else if let Some((Tone::Done, _)) = flash {
        Some(OrbState::Done)
    } else if st.box_open || sub.is_some() || flash.is_some() || recent(st.summon_at, SUMMON_HOLD) {
        Some(OrbState::Idle)
    } else {
        None
    };
    let teach = crate::teach::session::view();
    // Recording: the orb shows (Idle with its recording dot) unless something else runs.
    let state = state.or_else(|| teach.as_ref().map(|_| OrbState::Idle));
    let level = if st.hearing {
        f32::from_bits(super::VOICE_LEVEL.load(Ordering::Relaxed)) as f64
    } else {
        live.map_or(0.0, |f| f32::from_bits(f.mic_level.load(Ordering::Relaxed)) as f64)
    };
    // The warning pill: what was set, else what the mode means.
    let warning = st
        .warning
        .as_ref()
        .filter(|(_, until)| until.is_none_or(|u| now < u))
        .map(|(w, _)| w.clone())
        .or_else(|| {
            let active = st.running || live.is_some();
            match (active, mode) {
                _ if st.pill.is_some() => Some("Waiting for you".to_string()),
                (true, Mode::DryRun) => Some("Dry-run: nothing is done".to_string()),
                (true, Mode::Guide) => Some("Guide: only pointing, nothing is clicked".to_string()),
                _ => None,
            }
        });
    let bar = if st.running || live.is_some() || st.pill.is_some() || st.hearing {
        let (title, step) = if st.hearing {
            let step = if st.running {
                "a correction; pause or press Ctrl+Shift+Space to send"
            } else {
                "pause, or press Ctrl+Shift+Space again, to send"
            };
            ("Listening".to_string(), step.to_string())
        } else if live.is_some() && !delegating {
            let word = state.map_or("Listening", OrbState::word).to_string();
            let step = if busy || st.acting { st.doing.clone() } else { st.live_line.clone() };
            (word, step)
        } else if let Some(f) = job {
            let who = if cfg!(feature = "claude") { "Claude" } else { "Job" };
            let step = if st.step.is_empty() { format!("{who} is on it") } else { st.step.clone() };
            (format!("{who}: {}", f.job.title()), step)
        } else {
            let title = if st.title.is_empty() { "Working".to_string() } else { st.title.clone() };
            (title, st.step.clone())
        };
        Some(BarView {
            title,
            step,
            stop: st.running || live.is_some(),
            stop_hover: false,
            stop_pressed: false,
            warning,
            rec: None,
        })
    } else {
        warning.map(|w| BarView {
            title: String::new(),
            step: String::new(),
            stop: false,
            stop_hover: false,
            stop_pressed: false,
            warning: Some(w),
            rec: None,
        })
    };
    // Watching: the task pill says so, with the dot, Pause and stop (= done).
    let bar = match (&teach, bar) {
        (Some(t), b) if !st.running && st.pill.is_none() && !st.hearing => {
            let (title, step) = if let Some(app) = &t.private {
                ("Paused".to_string(), format!("{app} is private: nothing is recorded"))
            } else if t.user_paused {
                ("Paused".to_string(), if st.teach_key { "Ctrl+Alt+Space resumes".to_string() } else { "Resume from the tray".to_string() })
            } else {
                ("Watching".to_string(), "Do the job once, then say \u{201C}done\u{201D}".to_string())
            };
            Some(BarView {
                title,
                step,
                stop: true,
                stop_hover: false,
                stop_pressed: false,
                warning: b.and_then(|b| b.warning),
                rec: Some(render::RecChip {
                    paused: t.user_paused || t.private.is_some(),
                    hover: false,
                }),
            })
        }
        (_, b) => b,
    };
    let toasts: Vec<(super::toast::Tone, String, String)> = live.map_or_else(Vec::new, |f| {
            use crate::live::job::Kind;
            use super::toast::Tone;
            let title = f.job.title();
            f.job
                .take_toasts()
                .into_iter()
                .map(|u| {
                    let tone = match u.kind {
                        Kind::Step => Tone::Working,
                        Kind::Confirm => Tone::NeedsYou,
                        Kind::Fail => Tone::Failed,
                        Kind::Done => Tone::Done,
                    };
                    (tone, title.clone(), u.text)
                })
                .collect()
        });
    Snap {
        cursor: st.cursor,
        ring: st.ring,
        ripple: st.ripple,
        doing: st.doing.clone(),
        dry_run: mode == Mode::DryRun,
        waiting: st.pill.is_some(),
        thinking: st.thinking || job_thinking,
        acting: st.acting || busy || job_acting,
        flash: st.flash,
        ptr_flash: st.ptr_flash,
        warm: {
            let w = st.cfg.pointer_color == "warm";
            anim::set_warm(w);
            w
        },
        glow: st.edge_glow && (st.acting || (st.running && live.is_none()) || busy || delegating),
        orb: state,
        level,
        bar,
        sub,
        card: st
            .card
            .as_ref()
            .filter(|(_, until)| now < *until)
            .map(|(m, _)| (m.clone(), st.card_tone)),
        draws: std::mem::take(&mut st.draw_q),
        toasts,
        pill: st
            .pill
            .as_ref()
            .map(|p| (p.line.clone(), p.reason.clone(), p.deadline, p.total)),
        work_at: st.work_at,
        teach_key: st.teach_key,
        teach,
        summon: st.summon_n,
        delegating,
        calm: st.cfg.ui_effects == "calm",
    }
}

/// A summon shows the orb at least this long (its birth, then a beat).
const SUMMON_HOLD: Duration = Duration::from_millis(1300);

// ------------------------------------------------------------------ the overlay

/// A window rectangle in screen pixels: left, top, width, height.
type PxRect = (i32, i32, i32, i32);
/// The spotlight layer's key: its rect, the hole and the dim.
type SpotKey = (PxRect, (i32, i32, i32, i32), u16);

pub struct Windows {
    pub sprite: HWND,
    pub glow: HWND,
    pub orb: HWND,
    pub bar: HWND,
    pub subs: HWND,
    pub card: HWND,
    pub marks: HWND,
    pub spot: HWND,
    pub toast: HWND,
    pub pill: HWND,
    pub rail: HWND,
}

struct Overlay {
    screen: Screen,
    t0: Instant,
    reduce: bool,
    ring_ms: u64,
    sprite: Layer,
    glow: Layer,
    orb: Layer,
    bar: Layer,
    subs: Layer,
    card: Layer,
    marks: Layer,
    spot: Layer,
    toast: Layer,
    pill: Layer,
    rail: Layer,
    // Watch and teach's rail: the last seq drawn, when the newest chip came, its count.
    rail_seq: u64,
    rail_new_at: f64,
    rail_n: usize,
    rail_drawn: bool,
    rail_tick: f64,
    /// The Pause chip in the bar window's own pixels.
    pause_hit: Option<RectF>,
    pub pause_hover: bool,
    // The pointer.
    glide: Option<Glide>,
    cursor_seq: u64,
    cursor_fade: Fade,
    label: String,
    label_fade: Fade,
    ripple_seen: Option<Instant>,
    squish_at: Option<f64>,
    sprite_key: String,
    // The glow.
    glow_fade: Fade,
    glow_mon: Option<Mon>,
    // The orb: its state, since when, the smoothed mic level, the monitor.
    orb_fade: Fade,
    orb_state: OrbState,
    orb_since: f64,
    orb_level: f64,
    orb_key: Option<(OrbState, u8, (i32, i32))>,
    /// The state the colours crossfade from.
    orb_prev: Option<OrbState>,
    orb_t: f64,
    stack_mon: Option<Mon>,
    // The bar.
    bar_fade: Fade,
    bar_view: Option<BarView>,
    bar_key: Option<(BarView, u8, PxRect)>,
    /// The task pill's width spring: from, to, since.
    bar_w: Option<(f32, f32, f64)>,
    /// The step text being replaced and since when.
    bar_old: Option<(String, f64)>,
    /// The bar's height in DIPs (0 when hidden), for what sits under it.
    bar_h: f32,
    /// The stop button in the bar window's own pixels.
    stop_hit: Option<RectF>,
    pub stop_hover: bool,
    pub stop_pressed: bool,
    // The subtitles.
    sub_fade: Fade,
    sub_view: Option<SubView>,
    sub_key: Option<(SubView, u8, (i32, i32))>,
    sub_since: f64,
    // The job toasts.
    toasts: super::toast::Toasts,
    toast_drawn: bool,
    // The card.
    card_fade: Fade,
    card_view: Option<(String, Tone)>,
    card_key: Option<(String, u8, i32)>,
    // The draw toolkit's marks, the spotlight dim, following their windows.
    draw: super::draw::Marks,
    marks_dirty: bool,
    marks_drawn: bool,
    spot_key: Option<SpotKey>,
    resolver: Option<super::follow::Resolver>,
    resolved_at: std::collections::HashMap<isize, f64>,
    // The pill.
    pill_fade: Fade,
    pill_view: Option<PillView>,
    pill_at: f64,
    pill_key: Option<(PillView, u8, (i32, i32))>,
    /// The pill panel in the pill window's own pixels, and its scale.
    pill_hit: (RectF, f32),
    pub hover: Option<Btn>,
    pub pressed: Option<Btn>,
    // Futuristic motion: the effects' clock, the last summon seen, whether a
    // delegated job ran last frame, when the task pill appeared.
    fx: super::fx::Fx,
    summon_seen: u64,
    was_delegating: bool,
    bar_born: f64,
}

thread_local! {
    static OV: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// Set up the renderer and the layers (UI thread). False if Direct2D is unavailable.
pub fn init(w: Windows, ring_ms: u64) -> bool {
    let screen = match Screen::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("overlay: Direct2D: {e}");
            return false;
        }
    };
    let ov = Overlay {
        screen,
        t0: Instant::now(),
        reduce: reduce_motion(),
        ring_ms,
        sprite: Layer::new(w.sprite),
        glow: Layer::new(w.glow),
        orb: Layer::new(w.orb),
        bar: Layer::new(w.bar),
        subs: Layer::new(w.subs),
        card: Layer::new(w.card),
        marks: Layer::new(w.marks),
        spot: Layer::new(w.spot),
        toast: Layer::new(w.toast),
        pill: Layer::new(w.pill),
        rail: Layer::new(w.rail),
        rail_seq: 0,
        rail_new_at: -10.0,
        rail_n: 0,
        rail_drawn: false,
        rail_tick: 0.0,
        pause_hit: None,
        pause_hover: false,
        glide: None,
        cursor_seq: 0,
        cursor_fade: Fade::new(0.15, 0.25),
        label: String::new(),
        label_fade: Fade::new(anim::LABEL_FADE_S, anim::LABEL_FADE_S),
        ripple_seen: None,
        squish_at: None,
        sprite_key: String::new(),
        glow_fade: Fade::new(0.25, 0.30),
        glow_mon: None,
        orb_fade: Fade::new(0.22, 0.35),
        orb_state: OrbState::Idle,
        orb_since: 0.0,
        orb_level: 0.0,
        orb_key: None,
        orb_prev: None,
        orb_t: 0.0,
        stack_mon: None,
        bar_fade: Fade::new(0.20, 0.18),
        bar_view: None,
        bar_key: None,
        bar_w: None,
        bar_old: None,
        bar_h: 0.0,
        stop_hit: None,
        stop_hover: false,
        stop_pressed: false,
        sub_fade: Fade::new(0.18, 0.40),
        sub_view: None,
        sub_key: None,
        sub_since: 0.0,
        toasts: super::toast::Toasts::default(),
        toast_drawn: false,
        card_fade: Fade::new(0.20, 0.16),
        card_view: None,
        card_key: None,
        draw: super::draw::Marks::default(),
        marks_dirty: false,
        marks_drawn: false,
        spot_key: None,
        resolver: None,
        resolved_at: std::collections::HashMap::new(),
        pill_fade: Fade::new(0.16, 0.12),
        pill_view: None,
        pill_at: 0.0,
        pill_key: None,
        pill_hit: (RectF::default(), 1.0),
        hover: None,
        pressed: None,
        fx: super::fx::Fx::default(),
        summon_seen: 0,
        was_delegating: false,
        bar_born: f64::NEG_INFINITY,
    };
    for (name, l) in [
        ("sprite", &ov.sprite),
        ("glow", &ov.glow),
        ("orb", &ov.orb),
        ("bar", &ov.bar),
        ("subtitles", &ov.subs),
        ("card", &ov.card),
        ("marks", &ov.marks),
        ("spotlight", &ov.spot),
        ("toasts", &ov.toast),
        ("pill", &ov.pill),
        ("rail", &ov.rail),
    ] {
        if !l.safe {
            eprintln!("overlay: the {name} window could not be hidden from capture; it stays hidden");
        }
    }
    OV.with(|o| *o.borrow_mut() = Some(ov));
    true
}

/// Windows' "Show animations in Windows" (Settings > Accessibility > Visual effects).
pub fn reduce_motion() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: a read into a local BOOL.
    let ok = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut std::ffi::c_void),
            Default::default(),
        )
        .is_ok()
    };
    ok && !on.as_bool()
}

/// Re-read the motion setting (the 250 ms timer calls this).
pub fn refresh_motion() {
    let r = reduce_motion();
    OV.with(|o| {
        if let Some(ov) = o.borrow_mut().as_mut() {
            ov.reduce = r;
        }
    });
}

/// Advance and draw; returns when the next frame is wanted.
pub fn frame() -> Pace {
    let now_i = Instant::now();
    let s = snap(now_i);
    OV.with(|o| match o.borrow_mut().as_mut() {
        Some(ov) => ov.frame(&s, now_i),
        None => Pace::Idle,
    })
}

/// Which pill button is under a point in the pill window's pixels.
pub fn pill_button_at(x: i32, y: i32) -> Option<Btn> {
    OV.with(|o| {
        let o = o.borrow();
        let ov = o.as_ref()?;
        let (panel, s) = ov.pill_hit;
        let (lx, ly) = (x as f32 / s - panel.x, y as f32 / s - panel.y);
        let (yes, no) = render::pill_buttons();
        if yes.inflate(2.0).contains(lx, ly) {
            Some(Btn::Yes)
        } else if no.inflate(2.0).contains(lx, ly) {
            Some(Btn::No)
        } else {
            None
        }
    })
}

/// Hover and press state for the pill's buttons (redrawn on the next frame).
pub fn set_pill_mouse(hover: Option<Btn>, pressed: Option<Btn>) -> bool {
    OV.with(|o| {
        let mut o = o.borrow_mut();
        let Some(ov) = o.as_mut() else { return false };
        let changed = ov.hover != hover || ov.pressed != pressed;
        ov.hover = hover;
        ov.pressed = pressed;
        changed
    })
}

pub fn pill_pressed() -> Option<Btn> {
    OV.with(|o| o.borrow().as_ref().and_then(|ov| ov.pressed))
}

/// Whether a point in the bar window's pixels is on the stop button.
pub fn stop_at(x: i32, y: i32) -> bool {
    OV.with(|o| {
        o.borrow()
            .as_ref()
            .and_then(|ov| ov.stop_hit)
            .is_some_and(|r| r.inflate(2.0).contains(x as f32, y as f32))
    })
}

/// Hover and press state of the stop button (redrawn on the next frame).
pub fn set_stop_mouse(hover: bool, pressed: bool) -> bool {
    OV.with(|o| {
        let mut o = o.borrow_mut();
        let Some(ov) = o.as_mut() else { return false };
        let changed = ov.stop_hover != hover || ov.stop_pressed != pressed;
        ov.stop_hover = hover;
        ov.stop_pressed = pressed;
        changed
    })
}

/// Whether a point in the bar window's pixels is on the Pause chip (recording).
pub fn pause_at(x: i32, y: i32) -> bool {
    OV.with(|o| {
        o.borrow()
            .as_ref()
            .and_then(|ov| ov.pause_hit)
            .is_some_and(|r| r.inflate(2.0).contains(x as f32, y as f32))
    })
}

pub fn set_pause_hover(on: bool) -> bool {
    OV.with(|o| {
        let mut o = o.borrow_mut();
        let Some(ov) = o.as_mut() else { return false };
        let changed = ov.pause_hover != on;
        ov.pause_hover = on;
        changed
    })
}

/// Draw on a window's paint DC with the overlay's renderer (the review card).
pub fn paint_with(hdc: HDC, w: i32, h: i32, dpi: f32, draw: impl FnOnce(&render::Pen) -> windows::core::Result<()>) {
    OV.with(|o| {
        if let Some(ov) = o.borrow().as_ref() {
            let _ = ov.screen.paint_dc(hdc, w, h, dpi, draw);
        }
    })
}

pub fn stop_pressed() -> bool {
    OV.with(|o| o.borrow().as_ref().is_some_and(|ov| ov.stop_pressed))
}

/// The monitor of the window in front.
fn front_mon() -> Mon {
    // SAFETY: plain queries.
    mon_info(unsafe {
        windows::Win32::Graphics::Gdi::MonitorFromWindow(
            windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow(),
            MONITOR_DEFAULTTONEAREST,
        )
    })
}

/// Paint the command box on its paint DC.
pub fn paint_box(hdc: HDC, w: i32, h: i32, dpi: f32, status: &str) {
    OV.with(|o| {
        if let Some(ov) = o.borrow().as_ref() {
            let v = BoxView {
                status: status.to_string(),
                typed: None,
            };
            let s = dpi / 96.0;
            let _ = ov
                .screen
                .paint_dc(hdc, w, h, dpi, |p| render::draw_box(p, &v, w as f32 / s, h as f32 / s));
        }
    })
}

/// The font family the overlay uses (for the box's edit control).
pub fn family() -> String {
    OV.with(|o| {
        o.borrow()
            .as_ref()
            .map(|ov| ov.screen.g.family())
            .unwrap_or_else(|| "Segoe UI".into())
    })
}

/// Drop the window handles' drawings before the windows go.
pub fn shutdown() {
    OV.with(|o| *o.borrow_mut() = None);
}

impl Overlay {
    fn secs(&self, t: Instant) -> f64 {
        t.saturating_duration_since(self.t0).as_secs_f64()
    }

    fn frame(&mut self, s: &Snap, now_i: Instant) -> Pace {
        let now = self.secs(now_i);
        // The monitor the agent works on: where its pointer goes, else where
        // it last acted, else the window in front.
        let mon = match (&self.glide, s.work_at) {
            (Some(g), _) if self.cursor_fade.visible(now) => mon_at(g.target.0, g.target.1),
            (_, Some(p)) => mon_at(p.0, p.1),
            _ => front_mon(),
        };
        self.stack_mon = Some(mon);
        // Futuristic effects: calm by config or under Windows' reduce-motion.
        self.fx.calm = s.calm || self.reduce;
        let mut pace = Pace::Idle;
        pace = pace.max(self.frame_glow(s, now));
        pace = pace.max(self.frame_sprite(s, now, now_i));
        pace = pace.max(self.frame_bar(s, now, mon));
        pace = pace.max(self.frame_pill(s, now, now_i, mon));
        pace = pace.max(self.frame_subs(s, now, mon));
        pace = pace.max(self.frame_orb(s, now, mon));
        pace = pace.max(self.frame_card(s, now));
        pace = pace.max(self.frame_marks(s, now));
        pace = pace.max(self.frame_toasts(s, now, mon));
        pace = pace.max(self.frame_rail(s, now, mon));
        // A running effect keeps the 16 ms timer; ended ones are forgotten,
        // so with none left the timer stops.
        if self.fx.active(now) {
            pace = pace.max(Pace::Fast);
        }
        self.fx.settle(now);
        pace
    }

    /// A panel `w` x `h` DIPs at (x, y) of `mon`'s work area, padded for its
    /// shadow, in screen pixels.
    fn panel_rect(mon: &Mon, x: f32, y: f32, w: f32, h: f32, pad: f32) -> PxRect {
        let sc = mon.scale;
        (
            mon.work.left + ((x - pad) * sc).round() as i32,
            mon.work.top + ((y - pad) * sc).round() as i32,
            ((w + 2.0 * pad) * sc).ceil() as i32,
            ((h + 2.0 * pad) * sc).ceil() as i32,
        )
    }

    fn mon_w(mon: &Mon) -> f32 {
        (mon.work.right - mon.work.left) as f32 / mon.scale
    }

    // -------------------------------------------------------------- orb

    fn frame_orb(&mut self, s: &Snap, now: f64, mon: Mon) -> Pace {
        let reduce = self.reduce;
        let calm = self.fx.calm;
        // A new summon: the birth (over the orb if it already shows).
        if s.summon != self.summon_seen {
            self.summon_seen = s.summon;
            if s.orb.is_some() {
                let shown = self.orb_fade.visible(now) && self.fx.dismiss_at.is_none();
                self.fx.summon(now, !shown);
            }
        }
        // Going away: collapse to a point (calm: the fade).
        let was = self.orb_fade.visible(now);
        if s.orb.is_none() && was && self.orb_fade.on() && !calm {
            self.fx.dismiss(now);
        }
        if s.orb.is_some() && self.fx.dismiss_at.is_some() {
            self.fx.cancel_dismiss();
        }
        let collapsing = self.fx.dismiss_at.is_some() && !self.fx.dismissed(now);
        if self.fx.dismissed(now) {
            // The collapse has ended: the orb is gone at once.
            self.fx.cancel_dismiss();
            self.orb_fade.set(false, now, true);
        } else {
            self.orb_fade.set(s.orb.is_some(), now, reduce);
        }
        if s.orb == Some(OrbState::Listening) {
            // A voice peak above the smoothed level: a holo ripple.
            self.fx.voice(s.level, self.orb_level, now);
        }
        if let Some(st) = s.orb
            && st != self.orb_state
        {
            // Hidden orbs start in their colour; visible ones crossfade.
            self.orb_prev = self.orb_fade.visible(now).then_some(self.orb_state);
            self.orb_state = st;
            self.orb_since = now;
        }
        // The mic level: 80 ms attack, 240 ms release.
        self.orb_level = anim::smooth_level(self.orb_level, s.level, (now - self.orb_t).min(0.1));
        self.orb_t = now;
        let birth = self.fx.birth(now);
        // The birth and the collapse draw their own opacity at full window alpha.
        let level = if collapsing || birth.is_some() { 1.0 } else { self.orb_fade.level(now) };
        if level <= 0.0 {
            self.orb.hide();
            self.orb_key = None;
            return Pace::Idle;
        }
        let state = self.orb_state;
        let pose = anim::orb_pose(state, now, self.orb_since, self.orb_level, reduce);
        let (cx, cy) = place::orb(Self::mon_w(&mon));
        let half = render::ORB_BOX / 2.0;
        let rect = Self::panel_rect(&mon, cx - half, cy - half, render::ORB_BOX, render::ORB_BOX, 0.0);
        let a = alpha(level);
        let fade_d = if reduce { anim::Motion::REDUCED } else { anim::Motion::ORB_COLOUR };
        let k = anim::progress(now - self.orb_since, fade_d);
        let crossfading = self.orb_prev.is_some() && k < 1.0;
        if !crossfading {
            self.orb_prev = None;
        }
        let fx_on = self.fx.orb_active(now);
        let moving = anim::orb_moves(state, reduce)
            || self.orb_fade.animating(now)
            || crossfading
            || fx_on
            || (s.teach.is_some() && !reduce);
        let key = (state, a, (rect.0, rect.1));
        if moving || self.orb_key.as_ref() != Some(&key) {
            self.orb_key = Some(key);
            let v = OrbView { state, pose };
            let m = render::OrbMotion {
                from: self.orb_prev.map(|f| (f, k as f32)),
                ring: (state == OrbState::Listening).then_some((self.orb_level as f32, now as f32)),
                reduce,
                // The recording dot pulses over 1.4 s (still under reduce-motion).
                rec: s.teach.as_ref().map(|_| if reduce { 0.0 } else { ((now / 1.4) % 1.0) as f32 }),
                birth,
                dismiss: self.fx.dismiss_frame(now),
                orbit: (state == OrbState::Listening && !collapsing).then(|| super::fx::orbit(now, calm) as f32),
                ripples: self.fx.ripples(now),
            };
            if self
                .screen
                .present(self.orb.hwnd, rect, mon.dpi(), a, |p| render::draw_orb_m(p, half, half, &v, &m))
                .is_ok()
            {
                self.orb.rect = rect;
                self.orb.show();
            }
        }
        if self.orb_fade.animating(now) || crossfading || fx_on {
            Pace::Fast
        } else if moving {
            Pace::Slow
        } else {
            Pace::Idle
        }
    }

    // -------------------------------------------------------------- bar

    fn frame_bar(&mut self, s: &Snap, now: f64, mon: Mon) -> Pace {
        let reduce = self.reduce;
        self.bar_fade.set(s.bar.is_some(), now, reduce);
        // Gemini hands a job to Claude: the trail from the orb to the pill.
        if s.delegating && !self.was_delegating {
            self.fx.handoff(now);
        }
        self.was_delegating = s.delegating;
        if let Some(v) = &s.bar {
            if self.bar_view.is_none() && !v.title.is_empty() {
                self.bar_born = now;
            }
            if let Some(old) = &self.bar_view
                && old.title == v.title
                && old.step != v.step
                && !old.step.is_empty()
            {
                self.bar_old = Some((old.step.clone(), now));
            }
            self.bar_view = Some(v.clone());
        }
        let level = self.bar_fade.level(now);
        let Some(mut v) = self.bar_view.clone().filter(|_| level > 0.0) else {
            self.bar.hide();
            self.bar_view = None;
            self.bar_key = None;
            self.bar_w = None;
            self.bar_old = None;
            self.bar_h = 0.0;
            self.stop_hit = None;
            self.pause_hit = None;
            return Pace::Idle;
        };
        v.stop_hover = self.stop_hover && v.stop;
        v.stop_pressed = self.stop_pressed && v.stop;
        if let Some(rc) = v.rec.as_mut() {
            rc.hover = self.pause_hover;
        }
        let Ok((w, h)) = render::bar_size(&self.screen.g, &v) else {
            return Pace::Idle;
        };
        // Only a warning: no task pill above it.
        let only_warn = v.title.is_empty() && !v.stop;
        self.bar_h = h;
        // Motion: the width springs, the step text slides, a shimmer sweeps
        // while working, a hairline shows "step i of n".
        let mut m = render::BarMotion::default();
        let mut moving = false;
        if !only_warn {
            let to = render::task_w(&self.screen.g, &v).unwrap_or(w);
            let cur = match self.bar_w {
                Some((from, end, at)) if !reduce => {
                    let k = anim::spring(now - at, anim::Motion::PILL_WIDTH, 0.85) as f32;
                    from + (end - from) * k
                }
                _ => to,
            };
            match self.bar_w {
                Some((_, end, _)) if (end - to).abs() > 0.5 => self.bar_w = Some((cur, to, now)),
                None => self.bar_w = Some((to, to, now)),
                _ => {}
            }
            if let Some((from, end, at)) = self.bar_w
                && !reduce
                && !anim::spring_done(now - at, anim::Motion::PILL_WIDTH, 0.85)
                && (from - end).abs() > 0.5
            {
                m.w = Some(cur);
                moving = true;
            }
            if let Some((old, at)) = &self.bar_old {
                let total = anim::Motion::STEP_NEW_DELAY + anim::Motion::STEP_NEW;
                let k = if reduce { 1.0 } else { anim::progress(now - at, total) };
                if k < 1.0 {
                    m.old_step = Some((old.clone(), k as f32));
                    moving = true;
                } else {
                    self.bar_old = None;
                }
            }
            if s.acting && v.stop {
                m.shimmer = anim::pill_shimmer(now, reduce).map(|x| x as f32);
                moving |= !reduce;
            }
            m.progress = anim::step_count(&v.step).map(|(a, b)| a as f32 / b.max(1) as f32);
            // Futuristic: the glass sheen on appear, the hand-off trail.
            m.sheen = super::fx::sheen(now - self.bar_born, self.fx.calm).map(|k| k as f32);
            m.handoff = self.fx.handoff_frame(now);
            moving |= m.sheen.is_some() || m.handoff.is_some();
        }
        let w = w.max(m.w.unwrap_or(0.0));
        let mw = Self::mon_w(&mon);
        let slide = -6.0 * (1.0 - level as f32);
        let pad = theme::PAD;
        let rect = Self::panel_rect(&mon, (mw - w) / 2.0, place::bar_top() + slide, w, h, pad);
        let a = alpha(level);
        let key = (v.clone(), a, rect);
        if moving || self.bar_key.as_ref() != Some(&key) {
            self.bar_key = Some(key);
            let ok = self
                .screen
                .present(self.bar.hwnd, rect, mon.dpi(), a, |p| {
                    if only_warn {
                        render::draw_warning(p, v.warning.as_deref().unwrap_or(""), pad, pad, w)
                    } else {
                        render::draw_bar_m(p, &v, pad, pad, &m)
                    }
                })
                .is_ok();
            if ok {
                self.bar.rect = rect;
                self.stop_hit = render::stop_button(&self.screen.g, &v)
                    .ok()
                    .flatten()
                    .map(|r| RectF::new((r.x + pad) * mon.scale, (r.y + pad) * mon.scale, r.w * mon.scale, r.h * mon.scale));
                self.pause_hit = render::pause_button(&self.screen.g, &v)
                    .ok()
                    .flatten()
                    .map(|r| RectF::new((r.x + pad) * mon.scale, (r.y + pad) * mon.scale, r.w * mon.scale, r.h * mon.scale));
                self.bar.show();
            }
        }
        if self.bar_fade.animating(now) || moving { Pace::Fast } else { Pace::Idle }
    }

    // -------------------------------------------------------------- subtitles

    fn frame_subs(&mut self, s: &Snap, now: f64, mon: Mon) -> Pace {
        let reduce = self.reduce;
        if let Some(v) = &s.sub {
            if self.sub_view.as_ref().is_none_or(|o| o.text != v.text) {
                self.sub_since = now;
            }
            self.sub_view = Some(v.clone());
        }
        self.sub_fade.set(s.sub.is_some(), now, reduce);
        let level = self.sub_fade.level(now);
        let Some(v) = self.sub_view.clone().filter(|_| level > 0.0) else {
            self.subs.hide();
            self.sub_view = None;
            self.sub_key = None;
            return Pace::Idle;
        };
        let Ok((w, h)) = render::sub_size(&self.screen.g, &v) else {
            return Pace::Idle;
        };
        let mw = Self::mon_w(&mon);
        let top = place::sub_top(self.bar_h, self.pill_view.is_some());
        let pad = 6.0;
        let rect = Self::panel_rect(&mon, (mw - w) / 2.0, top, w, h, pad);
        let a = alpha(level);
        let key = (v.clone(), a, (rect.0, rect.1));
        // Words fade in one by one (reduce-motion: all at once).
        let wt = now - self.sub_since;
        let words = v.text.split_whitespace().count() as f64;
        let fading = !reduce && wt < anim::Motion::WORD_IN + words * anim::Motion::WORD_STAGGER;
        if fading || self.sub_key.as_ref() != Some(&key) {
            self.sub_key = Some(key);
            let words_t = (!reduce).then_some(wt);
            if self
                .screen
                .present(self.subs.hwnd, rect, mon.dpi(), a, |p| render::draw_sub_m(p, &v, pad, pad, words_t))
                .is_ok()
            {
                self.subs.rect = rect;
                self.subs.show();
            }
        }
        if self.sub_fade.animating(now) || fading { Pace::Fast } else { Pace::Idle }
    }

    // -------------------------------------------------------------- pointer

    fn frame_sprite(&mut self, s: &Snap, now: f64, now_i: Instant) -> Pace {
        let reduce = self.reduce;
        // New target: start or retarget the glide.
        if let Some(c) = &s.cursor
            && c.seq != self.cursor_seq
        {
            self.cursor_seq = c.seq;
            match (&mut self.glide, self.cursor_fade.visible(now)) {
                (Some(g), true) => g.retarget(c.to, now, reduce),
                _ => self.glide = Some(Glide::new(c.from, c.to, now, self.ring_ms, reduce)),
            }
        }
        self.cursor_fade.set(s.cursor.is_some(), now, reduce);
        // A click: snap onto the target, squish, ripple.
        if let Some((_, at)) = s.ripple
            && self.ripple_seen != Some(at)
        {
            self.ripple_seen = Some(at);
            if let Some(g) = &mut self.glide {
                g.snap(now);
            }
            self.squish_at = Some(self.secs(at));
        }
        let Some(g) = self.glide else {
            self.sprite.hide();
            return Pace::Idle;
        };
        let fade = self.cursor_fade.level(now);
        let ripple_t = s.ripple.map(|(_, at)| now - self.secs(at));
        let rippling = ripple_t.is_some_and(|t| anim::ripple(t).is_some());
        if fade <= 0.0 && !rippling {
            self.sprite.hide();
            self.glide = if s.cursor.is_some() { self.glide } else { None };
            return Pace::Idle;
        }
        let (tip, _) = g.state(now);
        let moving = g.moving(now);
        let mon = mon_at(tip.0, tip.1);
        let sc = mon.scale as f64;
        // The label: only while it is about to act (the pause before the
        // action, the action itself, or a question on the pill).
        let about_to_act = s.waiting
            || s.acting
            || s.ring.is_some_and(|(_, _, until)| until > now_i);
        let text = anim::label_cut(&anim::label_text(&s.doing, s.dry_run));
        if text != self.label {
            self.label = text.clone();
        }
        self.label_fade.set(about_to_act && fade > 0.0, now, reduce);
        let label_k = self.label_fade.level(now) as f32;
        // Colour: waiting amber (pause), a refused line red ("!"), done a check
        // and a green burst, else the blue drop.
        let latest = match (s.ptr_flash, s.flash) {
            (Some(a), Some(b)) => Some(if a.1 >= b.1 { a } else { b }),
            (a, b) => a.or(b),
        };
        let flash = latest.map(|(t, at)| (t, self.secs(at)));
        let tone = anim::tone(s.waiting, flash, now);
        let flashing = flash.is_some_and(|(_, at)| now - at < anim::FLASH_S);
        let squish = self.squish_at.map_or(1.0, |at| anim::squish(now - at, reduce)) as f32;
        let squishing = self.squish_at.is_some_and(|at| now - at < 0.25) && !reduce;
        // Thinking: a light band sweeps across the drop (a still band with reduced motion).
        let shimmer = (s.thinking && tone == Tone::Working).then(|| anim::shimmer(now, reduce) as f32);
        // Error: one shake. Done: a green burst ring.
        let since = flash.map(|(_, at)| now - at);
        let shake = match (tone, since) {
            (Tone::Error, Some(t)) => anim::shake(t, reduce),
            _ => 0.0,
        } as f32;
        let burst = match (tone, since) {
            (Tone::Done, Some(t)) => anim::burst(t, reduce).map(|(k, o)| (k as f32, o as f32)),
            _ => None,
        };
        // Listening (Live): rings that follow the voice.
        let listening = s.orb == Some(OrbState::Listening);
        let rings = listening.then_some(self.orb_level as f32);
        // In flight: the lean, and the dotted trail just behind the corner.
        let (_, vel) = g.state(now);
        let (tilt, fly) = if reduce || !moving { (0.0, 1.0) } else { anim::fly_pose(vel, g.leg_progress(now)) };
        let trail_px = g.trail(now, sc);
        let ripple = ripple_t.and_then(anim::ripple).zip(s.ripple.map(|(p, _)| p));
        // Everything in monitor DIPs first, then the layer's pixel rect.
        let tip_d = (tip.0 / sc, tip.1 / sc);
        let (lw, lh) = render::label_size(&self.screen.g, &text).unwrap_or((120.0, theme::LABEL_H));
        let mb = (
            mon.full.left as f64 / sc,
            mon.full.top as f64 / sc,
            mon.full.right as f64 / sc,
            mon.full.bottom as f64 / sc,
        );
        let ((lx, ly), _) = anim::label_place(tip_d, (lw as f64, lh as f64), mb);
        let mut view = CursorView::new((tip_d.0 as f32, tip_d.1 as f32), tone, s.warm);
        view.alpha = fade as f32;
        view.squish = squish;
        view.shimmer = shimmer;
        view.shake = shake;
        view.burst = burst;
        view.rings = rings;
        view.rings_still = reduce;
        view.tilt = tilt as f32;
        view.fly = fly as f32;
        let n = trail_px.len();
        view.trail = trail_px
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| {
                let (d, a) = anim::trail_dot(i, n);
                ((x / sc) as f32, (y / sc) as f32, d as f32, a as f32)
            })
            .collect();
        view.label = (label_k > 0.0).then(|| (text.clone(), (lx as f32, ly as f32), label_k));
        view.ripple = ripple.map(|((k, o), (x, y))| ((x / sc) as f32, (y / sc) as f32, k as f32, o as f32));
        let bd = render::cursor_bounds(&view, (lw, lh));
        let b = Bounds::new(
            bd.x as f64 * sc,
            bd.y as f64 * sc,
            (bd.x + bd.w) as f64 * sc,
            (bd.y + bd.h) as f64 * sc,
        );
        let rect = b.rect();
        // Into the layer's DIPs, with the tip on the pixel grid (crisp edges).
        let (ox, oy) = (rect.0 as f64, rect.1 as f64);
        let shift = |x: f32, y: f32| (x - (ox / sc) as f32, y - (oy / sc) as f32);
        let tx = anim::snap_tip(tip.0 - ox, sc) / sc;
        let ty = anim::snap_tip(tip.1 - oy, sc) / sc;
        view.tip = (tx as f32, ty as f32);
        if let Some((t, (x, y), k)) = view.label.take() {
            view.label = Some((t, shift(x, y), k));
        }
        if let Some((x, y, k, o)) = view.ripple {
            let (a, b2) = shift(x, y);
            view.ripple = Some((a, b2, k, o));
        }
        for d in view.trail.iter_mut() {
            (d.0, d.1) = shift(d.0, d.1);
        }
        let spinning = (shimmer.is_some() || listening) && !reduce;
        let animating = moving
            || rippling
            || squishing
            || flashing
            || self.cursor_fade.animating(now)
            || self.label_fade.animating(now);
        let key = format!(
            "{rect:?}|{text}|{label_k:.2}|{tone:?}|{fade:.3}|{}|{:.2}",
            shimmer.is_some(),
            rings.unwrap_or(-1.0)
        );
        if animating || spinning || key != self.sprite_key {
            self.sprite_key = key;
            let hwnd = self.sprite.hwnd;
            if self
                .screen
                .present(hwnd, rect, mon.dpi(), 255, |p| render::draw_cursor(p, &view))
                .is_ok()
            {
                self.sprite.rect = rect;
                self.sprite.show();
            }
        }
        if animating {
            Pace::Fast
        } else if spinning {
            Pace::Slow
        } else {
            Pace::Idle
        }
    }

    // -------------------------------------------------------------- glow

    fn frame_glow(&mut self, s: &Snap, now: f64) -> Pace {
        let reduce = self.reduce;
        self.glow_fade.set(s.glow, now, reduce);
        if !self.glow_fade.visible(now) {
            self.glow.hide();
            self.glow_mon = None;
            return Pace::Idle;
        }
        // The monitor the agent works on: where the cursor is, else the primary.
        let mon = match &self.glide {
            Some(g) => {
                let p = g.target;
                mon_at(p.0, p.1)
            }
            None => self.glow_mon.unwrap_or_else(primary),
        };
        let level = self.glow_fade.level(now) * anim::glow_strength(now, reduce);
        let a = alpha(level);
        if self.glow_mon != Some(mon) {
            let r = mon.full;
            let rect = (r.left, r.top, r.right - r.left, r.bottom - r.top);
            let (w, h) = (rect.2 as f32 / mon.scale, rect.3 as f32 / mon.scale);
            // A full-monitor surface is drawn once; it is freed right after.
            let mut screen_canvas = std::mem::replace(&mut self.screen.canvas, render::Canvas::new());
            let ok = self
                .screen
                .present(self.glow.hwnd, rect, mon.dpi(), a, |p| render::draw_glow(p, w, h, 1.0))
                .is_ok();
            std::mem::swap(&mut self.screen.canvas, &mut screen_canvas);
            drop(screen_canvas);
            if !ok {
                return Pace::Idle;
            }
            self.glow_mon = Some(mon);
            self.glow.rect = rect;
            self.glow.show();
        } else {
            render::set_alpha(self.glow.hwnd, a);
        }
        if self.glow_fade.animating(now) {
            Pace::Fast
        } else if reduce {
            Pace::Idle
        } else {
            Pace::Slow
        }
    }

    // -------------------------------------------------------------- card

    fn frame_card(&mut self, s: &Snap, now: f64) -> Pace {
        let reduce = self.reduce;
        // A different message replaces the old one at once (no fade between).
        if let Some(c) = &s.card {
            self.card_view = Some(c.clone());
        }
        self.card_fade.set(s.card.is_some(), now, reduce);
        let level = self.card_fade.level(now);
        let Some((text, tone)) = self.card_view.clone().filter(|_| level > 0.0) else {
            self.card.hide();
            self.card_view = None;
            self.card_key = None;
            return Pace::Idle;
        };
        let mon = primary();
        let sc = mon.scale;
        let (mw, mh) = (
            (mon.work.right - mon.work.left) as f32 / sc,
            (mon.work.bottom - mon.work.top) as f32 / sc,
        );
        let max_h = place::card_max_h(mh);
        let Ok((w, h)) = render::card_size(&self.screen.g, &text, max_h) else {
            return Pace::Idle;
        };
        let (x, y) = place::card(mw, mh, w, h);
        let slide = 8.0 * (1.0 - level as f32);
        let pad = theme::PAD;
        let rect = (
            mon.work.left + ((x - pad) * sc).round() as i32,
            mon.work.top + ((y - pad + slide) * sc).round() as i32,
            ((w + 2.0 * pad) * sc).ceil() as i32,
            ((h + 2.0 * pad) * sc).ceil() as i32,
        );
        let a = alpha(level);
        let key = (format!("{text}|{tone:?}"), a, rect.1);
        if self.card_key.as_ref() != Some(&key) {
            self.card_key = Some(key);
            let accent = tone.gradient(anim::warm())[1];
            if self
                .screen
                .present(self.card.hwnd, rect, mon.dpi(), a, |p| {
                    render::draw_card(p, &text, pad, pad, max_h, accent)
                })
                .is_ok()
            {
                self.card.rect = rect;
                self.card.show();
            }
        }
        if self.card_fade.animating(now) { Pace::Fast } else { Pace::Idle }
    }

    // -------------------------------------------------------------- marks

    fn frame_marks(&mut self, s: &Snap, now: f64) -> Pace {
        use super::draw::due_reresolve;
        use super::follow::{self, Win};
        use crate::drawline::Shape;
        let reduce = self.reduce;
        for ev in &s.draws {
            match ev {
                super::DrawEv::Add(n) => {
                    let mon = n
                        .shape
                        .anchor()
                        .map(|a| {
                            let (cx, cy) = a.centre();
                            mon_at(cx, cy)
                        })
                        .unwrap_or_else(primary);
                    let f = mon.full;
                    let mpx = [f.left as f64, f.top as f64, (f.right - f.left) as f64, (f.bottom - f.top) as f64];
                    self.draw.add((**n).clone(), now, mpx);
                }
                super::DrawEv::Clear(c) => {
                    self.draw.clear(c, now);
                }
                super::DrawEv::Expire(secs) => self.draw.expire_within(*secs, now),
            }
            self.marks_dirty = true;
        }
        if self.draw.is_empty() {
            self.marks.hide();
            self.spot.hide();
            self.spot_key = None;
            self.resolved_at.clear();
            self.marks_drawn = false;
            return Pace::Idle;
        }
        // Follow: re-found elements, window moves, hides, cover.
        if let Some(r) = self.resolver.as_mut()
            && let Some(found) = r.take()
        {
            for (id, rect) in found {
                self.draw.resolved(id, rect, now);
            }
            self.marks_dirty = true;
        }
        for hwnd in self.draw.windows() {
            match follow::window(hwnd) {
                Win::Gone => {
                    self.draw.window_gone(hwnd, now);
                    self.marks_dirty = true;
                }
                Win::At(rect) => {
                    let hidden = self.draw.list.iter().any(|m| m.hidden.is_some());
                    if hidden {
                        self.draw.window_back(hwnd);
                    }
                    let (moved, resized) = self.draw.window_at(hwnd, rect);
                    if moved || resized || hidden {
                        self.marks_dirty = true;
                    }
                    let last = self.resolved_at.get(&hwnd).copied();
                    if due_reresolve(last, now, resized) {
                        let sels: Vec<_> = self
                            .draw
                            .to_resolve()
                            .into_iter()
                            .filter(|(_, h, _)| *h == hwnd)
                            .map(|(id, _, sel)| (id, sel))
                            .collect();
                        if !sels.is_empty() {
                            let r = self.resolver.get_or_insert_with(follow::Resolver::start);
                            if !r.busy {
                                r.ask(follow::Ask { hwnd, sels });
                                self.resolved_at.insert(hwnd, now);
                            }
                        } else {
                            self.resolved_at.insert(hwnd, now);
                        }
                    }
                }
            }
        }
        for m in self.draw.list.iter_mut() {
            let cover = match m.shape.anchor() {
                Some(a) if a.hwnd != 0 && m.exit.is_none() => {
                    let (cx, cy) = a.centre();
                    follow::covered(a.hwnd, cx, cy)
                }
                _ => false,
            };
            if cover != m.covered {
                m.covered = cover;
                self.marks_dirty = true;
            }
        }
        if self.draw.tick(now, reduce) {
            self.marks_dirty = true;
        }
        let animating = self.draw.animating(now, reduce);
        let mut pace = if animating { Pace::Fast } else { Pace::Watch };
        // The monitor: the newest mark's.
        let Some(anchor) = self.draw.list.iter().rev().find_map(|m| m.shape.anchor().cloned()) else {
            self.marks.hide();
            self.spot.hide();
            return Pace::Watch;
        };
        let (cx, cy) = anchor.centre();
        let mon = mon_at(cx, cy);
        let f = mon.full;
        let mpx = [f.left as f64, f.top as f64, (f.right - f.left) as f64, (f.bottom - f.top) as f64];
        let sc = mon.scale as f64;
        // The spotlight's dim: drawn once per hole, faded by window alpha.
        let spot = self.draw.spotlight().cloned();
        match spot {
            Some(m) if m.alpha(now, reduce) > 0.0 => {
                let dim = match &m.shape {
                    Shape::Spotlight { dim, .. } => *dim,
                    _ => 0.48,
                };
                let r = m.anchor_rect(now, reduce).unwrap_or(anchor.rect);
                let mut a = m.shape.anchor().cloned().unwrap_or(anchor.clone());
                a.rect = [(r[0] - mpx[0]) / sc, (r[1] - mpx[1]) / sc, r[2] / sc, r[3] / sc];
                let hole = super::draw::hole(super::draw::target_box(&a, a.rect, crate::drawline::Kind::Spotlight, 1.0));
                let rect = (f.left, f.top, f.right - f.left, f.bottom - f.top);
                let hk = (hole.x.round() as i32, hole.y.round() as i32, hole.w.round() as i32, hole.h.round() as i32);
                let key = (rect, hk, (dim * 1000.0) as u16);
                let enter = if reduce {
                    anim::progress(now - m.born, anim::Motion::REDUCED)
                } else {
                    anim::ease_out(anim::progress(now - m.born, anim::Motion::SPOT_DIM_IN))
                };
                let level = enter * m.alpha(now, reduce) / if m.covered { 0.25 } else { 1.0 };
                let al = alpha(level.min(1.0));
                if self.spot_key != Some(key) {
                    let (w, h) = (rect.2 as f32 / mon.scale, rect.3 as f32 / mon.scale);
                    let mut canvas = std::mem::replace(&mut self.screen.canvas, render::Canvas::new());
                    let ok = self
                        .screen
                        .present(self.spot.hwnd, rect, mon.dpi(), al, |p| {
                            render::marks::draw_spot(p, w, h, Some(hole), dim)
                        })
                        .is_ok();
                    std::mem::swap(&mut self.screen.canvas, &mut canvas);
                    drop(canvas);
                    if ok {
                        self.spot_key = Some(key);
                        self.spot.rect = rect;
                        self.spot.show();
                    }
                } else {
                    render::set_alpha(self.spot.hwnd, al);
                }
                if level < 1.0 && (m.exit.is_some() || now - m.born < 0.3) {
                    pace = Pace::Fast;
                }
            }
            _ => {
                self.spot.hide();
                self.spot_key = None;
            }
        }
        if self.marks_drawn && !self.marks_dirty && !animating {
            return pace;
        }
        let view = render::marks::MarksView {
            marks: self.draw.in_z_order(),
            now,
            reduce,
            mon: mpx,
            scale: sc,
            warm: s.warm,
        };
        let Ok(pieces) = render::marks::layout(&self.screen.g, &view) else {
            return pace;
        };
        let bounds = super::draw::R::new(0.0, 0.0, mpx[2] / sc, mpx[3] / sc);
        let Some(ext) = render::marks::extent(&pieces, 24.0, bounds) else {
            self.marks.hide();
            self.marks_drawn = true;
            self.marks_dirty = false;
            return pace;
        };
        let rect = (
            f.left + (ext.x * sc).floor() as i32,
            f.top + (ext.y * sc).floor() as i32,
            (ext.w * sc).ceil() as i32 + 1,
            (ext.h * sc).ceil() as i32 + 1,
        );
        let (ox, oy) = ((rect.0 - f.left) as f64 / sc, (rect.1 - f.top) as f64 / sc);
        if self
            .screen
            .present(self.marks.hwnd, rect, mon.dpi(), 255, |p| {
                render::marks::draw_pieces(p, &pieces, ox, oy, view.warm)
            })
            .is_ok()
        {
            self.marks.rect = rect;
            self.marks.show();
            self.marks_drawn = true;
            self.marks_dirty = false;
        }
        pace
    }

    // -------------------------------------------------------------- pill

    fn frame_pill(&mut self, s: &Snap, now: f64, now_i: Instant, mon: Mon) -> Pace {
        let reduce = self.reduce;
        if s.pill.is_some() && !self.pill_fade.on {
            self.pill_at = now;
            self.hover = None;
            self.pressed = None;
        }
        self.pill_fade.set(s.pill.is_some(), now, reduce);
        if let Some((line, reason, deadline, total)) = &s.pill {
            let left = deadline.saturating_duration_since(now_i);
            self.pill_view = Some(PillView {
                line: line.clone(),
                reason: reason.clone(),
                secs: left.as_secs() + 1,
                left: (left.as_secs_f64() / total.as_secs_f64().max(0.1)) as f32,
                hover: self.hover,
                pressed: self.pressed,
            });
        }
        let level = self.pill_fade.level(now);
        let Some(v) = self.pill_view.clone().filter(|_| level > 0.0) else {
            self.pill.hide();
            self.pill_view = None;
            self.pill_key = None;
            return Pace::Idle;
        };
        let sc = mon.scale;
        let (x, y) = place::pill(Self::mon_w(&mon), self.bar_h);
        let pad = theme::PAD;
        let rect = Self::panel_rect(&mon, x, y, theme::PILL_W, theme::PILL_H, pad);
        // In: fade and drop in 6 DIP.
        let rise = if reduce {
            0.0
        } else {
            10.0 * (1.0 - anim::spring(now - self.pill_at, 0.28, 0.72) as f32)
        };
        let rect = (rect.0, rect.1 - (rise * sc).round() as i32, rect.2, rect.3);
        let a = alpha(level);
        let key = (
            PillView {
                left: (v.left * 120.0).round(),
                ..v.clone()
            },
            a,
            (rect.0, rect.1),
        );
        if self.pill_key.as_ref() != Some(&key) {
            self.pill_key = Some(key);
            let ok = self
                .screen
                .present(self.pill.hwnd, rect, mon.dpi(), a, |p| render::draw_pill(p, &v, pad, pad))
                .is_ok();
            if ok {
                self.pill.rect = rect;
                self.pill_hit = (RectF::new(pad, pad, theme::PILL_W, theme::PILL_H), sc);
                self.pill.show();
            }
        }
        if self.pill_fade.animating(now) || (!reduce && now - self.pill_at < 0.45) {
            Pace::Fast
        } else if self.pill_fade.on {
            Pace::Slow
        } else {
            Pace::Idle
        }
    }
}

impl Overlay {
    // -------------------------------------------------------------- job toasts

    fn frame_toasts(&mut self, s: &Snap, now: f64, mon: Mon) -> Pace {
        use super::toast;
        let reduce = self.reduce;
        for (tone, title, text) in &s.toasts {
            self.toasts.add(*tone, title, text, now, anim::Motion::TOAST_STAY);
        }
        let changed = self.toasts.tick(now, reduce) || !s.toasts.is_empty();
        if self.toasts.is_empty() {
            if self.toast_drawn {
                self.toast.hide();
                self.toast_drawn = false;
            }
            return Pace::Idle;
        }
        let animating = self.toasts.animating(now, reduce);
        if changed || animating || !self.toast_drawn {
            let h = render::TOAST_H as f64;
            let mut poses = self.toasts.poses(now, h, reduce);
            if self.fx.calm {
                poses.iter_mut().for_each(|p| p.sheen = None);
            }
            let mw = Self::mon_w(&mon);
            let pad = theme::PAD;
            let (bw, bh) = (toast::W as f32 + 24.0, (toast::MAX as f64 * (h + toast::GAP)) as f32 + 8.0);
            let rect = Self::panel_rect(&mon, mw - bw - 12.0, 12.0, bw, bh, pad);
            let list = self.toasts.list.clone();
            let warm = s.warm;
            let ok = self
                .screen
                .present(self.toast.hwnd, rect, mon.dpi(), 255, |p| {
                    // Older cards first so the newest sits on top.
                    for (t, pose) in list.iter().zip(&poses).rev() {
                        render::draw_toast(p, t, pose, pad + 12.0, pad + 8.0, warm)?;
                    }
                    Ok(())
                })
                .is_ok();
            if ok {
                self.toast.rect = rect;
                self.toast.show();
                self.toast_drawn = true;
            }
        }
        if animating { Pace::Fast } else { Pace::Watch }
    }
}

impl Overlay {
    /// Watch and teach's step rail: right edge of the monitor, newest chip
    /// slides in (220 ms) with an accent outline for 1.2 s.
    fn frame_rail(&mut self, s: &Snap, now: f64, mon: Mon) -> Pace {
        use super::teach_ui;
        let Some(t) = &s.teach else {
            if self.rail_drawn {
                self.rail.hide();
                self.rail_drawn = false;
            }
            self.rail_seq = 0;
            self.rail_n = 0;
            return Pace::Idle;
        };
        if t.chips.len() > self.rail_n {
            self.rail_new_at = now;
        }
        self.rail_n = t.chips.len();
        let reduce = self.reduce;
        let enter_d = if reduce { anim::Motion::REDUCED } else { 0.22 };
        let enter = anim::progress(now - self.rail_new_at, enter_d) as f32;
        let outline_left = 1.2 - (now - self.rail_new_at);
        let outline = if outline_left > 0.0 { (outline_left / 1.2).min(1.0) as f32 } else { 0.0 };
        let animating = enter < 1.0 || outline > 0.0;
        // A pause chip counts seconds: redraw about once a second.
        let paused = t.private.is_some();
        let due = paused && now - self.rail_tick >= 1.0;
        if t.seq != self.rail_seq || animating || due || !self.rail_drawn {
            self.rail_seq = t.seq;
            self.rail_tick = now;
            let h = teach_ui::rail_h(t.chips.len());
            let pad = theme::PAD;
            let mw = Self::mon_w(&mon);
            let rect = Self::panel_rect(&mon, mw - teach_ui::RAIL_W - 16.0, 96.0, teach_ui::RAIL_W, h, pad);
            let chips = t.chips.clone();
            let steps = t.steps;
            let key = s.teach_key;
            let ok = self
                .screen
                .present(self.rail.hwnd, rect, mon.dpi(), 255, |p| {
                    teach_ui::draw_rail(p, &chips, steps, pad, pad, enter, outline, key)
                })
                .is_ok();
            if ok {
                self.rail.rect = rect;
                self.rail.show();
                self.rail_drawn = true;
            }
        }
        if animating {
            Pace::Fast
        } else if paused {
            Pace::Watch
        } else {
            Pace::Idle
        }
    }
}

/// A growing pixel rectangle.
struct Bounds(f64, f64, f64, f64);

impl Bounds {
    fn new(l: f64, t: f64, r: f64, b: f64) -> Bounds {
        Bounds(l, t, r, b)
    }
    /// (x, y, w, h) in whole pixels.
    fn rect(&self) -> (i32, i32, i32, i32) {
        let (l, t) = (self.0.floor() as i32, self.1.floor() as i32);
        (l, t, (self.2.ceil() as i32 - l).max(1), (self.3.ceil() as i32 - t).max(1))
    }
}
