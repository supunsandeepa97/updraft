//! Watch and teach (M3 of `docs/DRAW-UI-SPEC.md`, 21 Dec 2026): the user
//! does a job once while Updraft watches, then names it on a review card;
//! it becomes a taught routine in `memory\routines.json`.
//!
//! This module is pure: the recorder that turns resolved input events into
//! steps (clicks, double-clicks, right-clicks, scrolls, typing runs, keys
//! and shortcuts), the private-window pause, the review card's edits and
//! the routine it saves. `hook` (the low-level hooks, only while
//! recording), `resolve` (the UI Automation worker) and `session` (the
//! controller) are the Windows side.
//!
//! Privacy: only the app's exe and an element's identity (role, automation
//! id, the name only for label-like roles, the memory's own selector rule)
//! are kept. Typed text lives in memory for the review card only and is
//! saved only when the user ticks "Keep text" for that step; a password
//! field's text is never buffered at all. Nothing is kept from a private
//! window (the block-list, the memory's sensitive list, a browser on a bank
//! or payment page), not even a count.

#[cfg(windows)]
pub mod hook;
#[cfg(windows)]
pub mod resolve;
#[cfg(windows)]
pub mod session;

use crate::memory::{self, Routine, Sel, Step};

/// A job longer than this is refused: "too long to learn in one go".
pub const MAX_STEPS: usize = 30;
/// A typing run ends after this long without a key.
pub const TYPE_IDLE_S: f64 = 2.0;
/// A button-down and -up this close (pixels) and this quick make a click.
pub const CLICK_SLOP_PX: f64 = 6.0;
pub const CLICK_MAX_S: f64 = 0.5;
/// Esc twice this quickly cancels the recording.
pub const ESC_TWICE_S: f64 = 0.6;
/// Wheel notches on the same element this close together are one step.
pub const SCROLL_JOIN_S: f64 = 1.0;

/// Browsers: a page in one is private when its title has a bank or
/// payment word (decision 6). The address is not read.
pub const BROWSERS: &[&str] = &["chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc", "iexplore"];
pub const PAYMENT_WORDS: &[&str] = &[
    "bank", "banking", "payment", "payments", "pay ", "checkout", "paypal", "stripe", "card", "wallet", "transfer",
    "billing", "invoice", "sampath", "commercial bank", "hnb", "boc", "peoples bank", "nations trust", "seylan",
];

/// Why a window is private for recording: the block-list, the memory's
/// sensitive list, or a browser whose title says bank or payment. Returns
/// the app's friendly name for the paused chip.
pub fn private_reason(block_list: &[String], exe: &str, title: &str) -> Option<String> {
    let stem = memory::exe_stem(exe);
    let browser_pay = BROWSERS.contains(&stem.as_str()) && {
        let t = format!(" {} ", title.to_lowercase());
        PAYMENT_WORDS.iter().any(|w| t.contains(w))
    };
    (memory::sensitive(block_list, exe, title) || browser_pay).then(|| {
        let f = memory::friendly_app(exe);
        if f.is_empty() { "This window".to_string() } else { f }
    })
}

/// The element an event landed on (resolved by the UIA worker).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Elem {
    /// The app's exe name ("CalculatorApp.exe").
    pub exe: String,
    /// `freefall_windows::uia::role` ("button", "field", "menuitem"...).
    pub role: String,
    pub id: String,
    /// The element's name, in memory only: shown or kept only when the
    /// memory's selector rule keeps it (label-like roles).
    pub name: String,
    pub password: bool,
    /// One of Updraft's own windows: never recorded.
    pub own: bool,
    /// The window is private: the app's name for the paused chip.
    pub private: Option<String>,
}

impl Elem {
    /// The portable selector (automation id + role, the name only for
    /// label-like roles); None when the element cannot be found again.
    pub fn selector(&self) -> Option<Sel> {
        memory::selector(&self.role, &self.id, &self.name).and_then(|v| Sel::from_json(&v))
    }

    /// The name shown on the rail and the card: only when the selector keeps it.
    pub fn label(&self) -> String {
        self.selector().map(|s| s.name).unwrap_or_default()
    }

    fn same(&self, o: &Elem) -> bool {
        self.exe == o.exe && self.role == o.role && self.id == o.id && self.name == o.name
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// An input event after the UIA worker resolved its element. Times in seconds.
#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    Down { x: f64, y: f64, button: Button, t: f64, el: Option<Elem> },
    Up { x: f64, y: f64, button: Button, t: f64 },
    Wheel { delta: i32, t: f64, el: Option<Elem> },
    /// A key went down; `el` is the focused element, `ch` the printable
    /// character it types (None for a non-text key).
    Key { vk: u32, ch: Option<char>, t: f64, el: Option<Elem> },
    KeyUp { vk: u32, t: f64 },
    /// The window in front changed: private or not, Updraft's own or not.
    Front { t: f64, private: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Click,
    Double,
    Right,
    Scroll { down: bool, notches: u32 },
    /// A typing run: the count of characters; `secret` for a password field.
    Type { chars: u32, secret: bool },
    /// A named key or a shortcut: "enter", "tab", "ctrl+s".
    Key(String),
    /// A press and release far apart: not replayable.
    Drag,
}

/// One captured step.
#[derive(Clone, Debug, PartialEq)]
pub struct TStep {
    pub action: Action,
    pub el: Option<Elem>,
    pub exe: String,
    /// What was typed (memory only, never for a password field; wiped when
    /// the card closes; saved only when `keep`).
    pub text: String,
    /// "Keep text" ticked on the review card (decision 5).
    pub keep: bool,
    pub t: f64,
}

/// Overwrite a string's bytes with zeros, then empty it.
pub fn wipe(s: &mut String) {
    let n = s.len();
    s.clear();
    s.extend(std::iter::repeat_n('\0', n));
    s.clear();
}

impl TStep {
    /// The kind for the run log (counts and kinds only).
    pub fn kind(&self) -> &'static str {
        match &self.action {
            Action::Click => "click",
            Action::Double => "double",
            Action::Right => "right",
            Action::Scroll { .. } => "scroll",
            Action::Type { secret: true, .. } => "type-secret",
            Action::Type { .. } => "type",
            Action::Key(k) if k.contains('+') => "shortcut",
            Action::Key(_) => "key",
            Action::Drag => "drag",
        }
    }

    fn sel(&self) -> Option<Sel> {
        self.el.as_ref().and_then(Elem::selector)
    }

    /// Whether the text can be kept: a type step, not a password field,
    /// text that the line format can carry.
    pub fn can_keep(&self) -> bool {
        matches!(self.action, Action::Type { secret: false, .. })
            && !self.text.is_empty()
            && !self.text.contains(['"', '\u{201C}', '\u{201D}', '\n'])
            && !memory::has_secret(&self.text)
    }

    /// The step as a portable memory line; None when it cannot replay
    /// (no selector, a drag).
    pub fn to_step(&self) -> Option<Step> {
        let exe = Some(self.exe.clone()).filter(|e| !e.is_empty());
        let with_sel = |line: String| {
            self.sel().map(|s| Step {
                line,
                sel: Some(s),
                exe: exe.clone(),
                ..Default::default()
            })
        };
        match &self.action {
            Action::Click => with_sel("click #?".into()),
            // Pointer actions on an element replay at its centre (`@?`).
            Action::Double => with_sel("double @?".into()),
            Action::Right => with_sel("click @? right".into()),
            Action::Scroll { down, notches } => {
                let dy = 120 * *notches as i64 * if *down { 1 } else { -1 };
                with_sel(format!("scroll @? 0 {dy}"))
            }
            Action::Type { chars, secret } => {
                let line = if *secret {
                    "type #? <secret>".to_string()
                } else if self.keep && self.can_keep() {
                    format!("type #? \"{}\"", self.text)
                } else {
                    "type #? {ask}".to_string()
                };
                with_sel(line).map(|mut s| {
                    s.chars = Some(*chars);
                    s.kept_by_user = self.keep && !*secret && self.can_keep();
                    s
                })
            }
            Action::Key(k) => Some(Step {
                line: format!("press {k}"),
                sel: None,
                exe,
                ..Default::default()
            }),
            Action::Drag => None,
        }
    }

    pub fn replayable(&self) -> bool {
        self.to_step().is_some()
    }

    /// The chip's first line: `Click "Reports"`, `Type in a field`.
    pub fn title(&self) -> String {
        let label = self.el.as_ref().map(Elem::label).unwrap_or_default();
        let on = |verb: &str| {
            if label.is_empty() {
                let role = self.el.as_ref().map(|e| e.role.as_str()).filter(|r| !r.is_empty()).unwrap_or("item");
                format!("{verb} a {role}")
            } else {
                format!("{verb} \u{201C}{label}\u{201D}")
            }
        };
        match &self.action {
            Action::Click => on("Click"),
            Action::Double => on("Double-click"),
            Action::Right => on("Right-click"),
            Action::Scroll { down, notches } => {
                format!("Scroll {} {notches}", if *down { "down" } else { "up" })
            }
            Action::Type { .. } => {
                if label.is_empty() {
                    "Type in a field".into()
                } else {
                    format!("Type in \u{201C}{label}\u{201D}")
                }
            }
            Action::Key(k) => format!("Press {}", key_words(k)),
            Action::Drag => on("Drag"),
        }
    }

    /// The chip's second line: `Calculator · button`, `14 characters · text not kept`.
    pub fn sub(&self) -> String {
        let app = memory::friendly_app(&self.exe);
        match &self.action {
            Action::Type { chars, secret: true } => format!("{chars} characters \u{00B7} password, never kept"),
            Action::Type { chars, .. } if self.keep => format!("{chars} characters \u{00B7} text kept"),
            Action::Type { chars, .. } => format!("{chars} characters \u{00B7} text not kept"),
            Action::Drag => "a drag: Updraft cannot repeat it".into(),
            _ if !self.replayable() => format!("{app} \u{00B7} cannot be found again"),
            Action::Key(_) => app,
            _ => {
                let role = self.el.as_ref().map(|e| e.role.clone()).unwrap_or_default();
                if role.is_empty() { app } else { format!("{app} \u{00B7} {role}") }
            }
        }
    }
}

/// "ctrl+s" -> "Ctrl+S", "enter" -> "Enter".
fn key_words(k: &str) -> String {
    k.split('+')
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// What the rail lists: steps, and pauses where nothing was recorded.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Step(TStep),
    Paused { app: String, from: f64, to: Option<f64> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Mods {
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
}

/// A named non-text key: Enter, Tab, Esc, F-keys, arrows...
pub fn named_key(vk: u32) -> Option<&'static str> {
    Some(match vk {
        0x0D => "enter",
        0x09 => "tab",
        0x1B => "escape",
        0x08 => "backspace",
        0x2E => "del",
        0x21 => "pageup",
        0x22 => "pagedown",
        0x23 => "end",
        0x24 => "home",
        0x25 => "left",
        0x26 => "up",
        0x27 => "right",
        0x28 => "down",
        0x70 => "f1",
        0x71 => "f2",
        0x72 => "f3",
        0x73 => "f4",
        0x74 => "f5",
        0x75 => "f6",
        0x76 => "f7",
        0x77 => "f8",
        0x78 => "f9",
        0x79 => "f10",
        0x7A => "f11",
        0x7B => "f12",
        _ => return None,
    })
}

/// The key name in a shortcut ("s", "1", "f5", "space").
fn shortcut_key(vk: u32) -> Option<String> {
    match vk {
        0x41..=0x5A | 0x30..=0x39 => Some(((vk as u8) as char).to_ascii_lowercase().to_string()),
        0x20 => Some("space".into()),
        _ => named_key(vk).map(str::to_string),
    }
}

pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5 | 0x14)
}

/// Turns resolved events into steps. Pure.
#[derive(Clone, Debug)]
pub struct Recorder {
    pub items: Vec<Item>,
    pending: Option<(f64, f64, Button, f64, Option<Elem>)>,
    /// The last item is a typing run still open.
    typing: bool,
    last_key_t: f64,
    mods: Mods,
    last_esc: Option<f64>,
    /// The user paused (Ctrl+Alt+Space or the tray): nothing is recorded.
    pub user_paused: bool,
    /// A private window is in front: nothing is recorded.
    pub private: Option<String>,
    /// Esc twice: the recording is cancelled and discarded.
    pub cancelled: bool,
    /// More than `MAX_STEPS` steps: refused.
    pub too_long: bool,
    pub slop: f64,
    pub dbl_s: f64,
    /// Bumped on every new or changed item (the rail animates the newest).
    pub seq: u64,
}

impl Default for Recorder {
    fn default() -> Self {
        Recorder::new(CLICK_SLOP_PX, 0.5)
    }
}

impl Recorder {
    pub fn new(slop: f64, dbl_s: f64) -> Recorder {
        Recorder {
            items: Vec::new(),
            pending: None,
            typing: false,
            last_key_t: 0.0,
            mods: Mods::default(),
            last_esc: None,
            user_paused: false,
            private: None,
            cancelled: false,
            too_long: false,
            slop,
            dbl_s,
            seq: 0,
        }
    }

    pub fn steps(&self) -> impl Iterator<Item = &TStep> {
        self.items.iter().filter_map(|i| match i {
            Item::Step(s) => Some(s),
            _ => None,
        })
    }

    pub fn step_count(&self) -> usize {
        self.steps().count()
    }

    fn last_step_mut(&mut self) -> Option<&mut TStep> {
        match self.items.last_mut() {
            Some(Item::Step(s)) => Some(s),
            _ => None,
        }
    }

    fn push(&mut self, s: TStep) {
        self.typing = false;
        if self.step_count() >= MAX_STEPS {
            self.too_long = true;
            return;
        }
        self.items.push(Item::Step(s));
        self.seq += 1;
    }

    fn step(action: Action, el: Option<Elem>, t: f64) -> TStep {
        TStep {
            exe: el.as_ref().map(|e| e.exe.clone()).unwrap_or_default(),
            action,
            el,
            text: String::new(),
            keep: false,
            t,
        }
    }

    /// Enter or leave the private pause (the chip shows how long).
    fn set_private(&mut self, private: Option<String>, t: f64) {
        match (&self.private, private) {
            (None, Some(app)) => {
                self.typing = false;
                self.pending = None;
                self.items.push(Item::Paused { app: app.clone(), from: t, to: None });
                self.private = Some(app);
                self.seq += 1;
            }
            (Some(_), None) => {
                if let Some(Item::Paused { to, .. }) =
                    self.items.iter_mut().rev().find(|i| matches!(i, Item::Paused { to: None, .. }))
                {
                    *to = Some(t);
                }
                self.private = None;
                self.seq += 1;
            }
            _ => {}
        }
    }

    pub fn set_user_paused(&mut self, on: bool) {
        self.user_paused = on;
        self.typing = false;
        self.pending = None;
    }

    /// Feed one resolved event.
    pub fn feed(&mut self, ev: Ev) {
        // Modifier state is tracked always (it is not recorded).
        match &ev {
            Ev::Key { vk, .. } | Ev::KeyUp { vk, .. } if is_modifier(*vk) => {
                let down = matches!(ev, Ev::Key { .. });
                match vk {
                    0x10 | 0xA0 | 0xA1 => self.mods.shift = down,
                    0x11 | 0xA2 | 0xA3 => self.mods.ctrl = down,
                    0x12 | 0xA4 | 0xA5 => self.mods.alt = down,
                    0x5B | 0x5C => self.mods.win = down,
                    _ => {}
                }
                return;
            }
            Ev::KeyUp { .. } => return,
            _ => {}
        }
        // Esc twice cancels, wherever it was pressed.
        if let Ev::Key { vk: 0x1B, t, el, .. } = &ev {
            if self.last_esc.is_some_and(|l| t - l >= 0.0 && t - l <= ESC_TWICE_S) {
                self.cancelled = true;
                if matches!(self.items.last(), Some(Item::Step(TStep { action: Action::Key(k), .. })) if k == "escape") {
                    self.items.pop();
                }
                return;
            }
            self.last_esc = Some(*t);
            if el.as_ref().is_some_and(|e| e.own || e.private.is_some()) || self.user_paused || self.private.is_some() {
                return;
            }
        }
        if let Ev::Front { t, private } = &ev {
            self.set_private(private.clone(), *t);
            return;
        }
        if self.cancelled || self.user_paused {
            return;
        }
        // The window the event landed on: own windows are ignored, private ones pause.
        let el = match &ev {
            Ev::Down { el, .. } | Ev::Wheel { el, .. } | Ev::Key { el, .. } => el.clone(),
            _ => None,
        };
        if let Some(e) = &el {
            if e.own {
                self.typing = false;
                if matches!(ev, Ev::Down { .. }) {
                    self.pending = None;
                }
                return;
            }
            let t = match &ev {
                Ev::Down { t, .. } | Ev::Wheel { t, .. } | Ev::Key { t, .. } => *t,
                _ => 0.0,
            };
            if e.private.is_some() {
                self.set_private(e.private.clone(), t);
                return;
            }
            if self.private.is_some() {
                self.set_private(None, t);
            }
        } else if self.private.is_some() {
            return;
        }
        match ev {
            Ev::Down { x, y, button, t, el } => {
                self.typing = false;
                self.pending = Some((x, y, button, t, el));
            }
            Ev::Up { x, y, button, t } => {
                let Some((x0, y0, b0, t0, el)) = self.pending.take() else { return };
                if b0 != button {
                    return;
                }
                let near = ((x - x0).powi(2) + (y - y0).powi(2)).sqrt() <= self.slop;
                if !near || t - t0 > CLICK_MAX_S {
                    if near {
                        // A long press: still a click.
                        self.click(button, el, t);
                    } else {
                        self.push(Self::step(Action::Drag, el, t));
                    }
                    return;
                }
                self.click(button, el, t);
            }
            Ev::Wheel { delta, t, el } => {
                self.typing = false;
                let down = delta < 0;
                if let Some(s) = self.last_step_mut()
                    && let Action::Scroll { down: d, notches } = &mut s.action
                    && *d == down
                    && t - s.t <= SCROLL_JOIN_S
                    && match (&s.el, &el) {
                        (Some(a), Some(b)) => a.same(b),
                        (None, None) => true,
                        _ => false,
                    }
                {
                    *notches += (delta.unsigned_abs() / 120).max(1);
                    s.t = t;
                    self.seq += 1;
                    return;
                }
                let notches = (delta.unsigned_abs() / 120).max(1);
                self.push(Self::step(Action::Scroll { down, notches }, el, t));
            }
            Ev::Key { vk, ch, t, el } => self.key(vk, ch, t, el),
            Ev::KeyUp { .. } | Ev::Front { .. } => {}
        }
    }

    fn click(&mut self, button: Button, el: Option<Elem>, t: f64) {
        match button {
            Button::Middle => {}
            Button::Right => self.push(Self::step(Action::Right, el, t)),
            Button::Left => {
                let dbl = self.dbl_s;
                if let Some(s) = self.last_step_mut()
                    && s.action == Action::Click
                    && t - s.t <= dbl
                    && match (&s.el, &el) {
                        (Some(a), Some(b)) => a.same(b),
                        _ => false,
                    }
                {
                    s.action = Action::Double;
                    s.t = t;
                    self.seq += 1;
                    return;
                }
                self.push(Self::step(Action::Click, el, t));
            }
        }
    }

    fn key(&mut self, vk: u32, ch: Option<char>, t: f64, el: Option<Elem>) {
        let m = self.mods;
        if m.ctrl || m.alt || m.win {
            // Updraft's own keys are not steps: Ctrl+Space (box), Ctrl+Alt+Space
            // (pause), Ctrl+Shift+Space (voice), Ctrl+Shift+Y (yes).
            let own = (vk == 0x20 && m.ctrl) || (vk == 0x59 && m.ctrl && m.shift);
            if own {
                return;
            }
            let Some(k) = shortcut_key(vk) else { return };
            let mut name = String::new();
            for (on, w) in [(m.ctrl, "ctrl"), (m.alt, "alt"), (m.shift, "shift"), (m.win, "win")] {
                if on {
                    name += w;
                    name.push('+');
                }
            }
            name += &k;
            self.push(Self::step(Action::Key(name), el, t));
            return;
        }
        let same_el = |s: &TStep| match (&s.el, &el) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if vk == 0x08 {
            let typing = self.typing;
            if typing
                && let Some(s) = self.last_step_mut()
                && same_el(s)
                && let Action::Type { chars, .. } = &mut s.action
            {
                *chars = chars.saturating_sub(1);
                s.text.pop();
                s.t = t;
                self.last_key_t = t;
                self.seq += 1;
                return;
            }
        }
        if let Some(k) = named_key(vk) {
            self.push(Self::step(Action::Key(k.to_string()), el, t));
            return;
        }
        let Some(c) = ch.filter(|c| !c.is_control()) else { return };
        let secret = el.as_ref().is_some_and(|e| e.password);
        let open = self.typing && t - self.last_key_t <= TYPE_IDLE_S;
        self.last_key_t = t;
        if open
            && let Some(s) = self.last_step_mut()
            && same_el(s)
            && let Action::Type { chars, secret: was } = &mut s.action
            && *was == secret
        {
            *chars += 1;
            if !secret {
                s.text.push(c);
            }
            s.t = t;
            self.seq += 1;
            return;
        }
        let mut s = Self::step(Action::Type { chars: 1, secret }, el, t);
        if !secret {
            s.text.push(c);
        }
        self.push(s);
        self.typing = true;
    }

    /// Zero every typed buffer (the card closed, or the recording was dropped).
    pub fn wipe(&mut self) {
        for i in self.items.iter_mut() {
            if let Item::Step(s) = i {
                wipe(&mut s.text);
            }
        }
    }
}

/// The check the card suggests: the label of the last acted element still
/// shows when the job ends. It names only the element's own label (already
/// in its selector), never screen text: a presence check, not a result.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckSugg {
    /// The step it follows (0-based).
    pub after: usize,
    pub label: String,
    pub sel: Sel,
    pub exe: String,
}

/// The review card's model.
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub name: String,
    pub steps: Vec<TStep>,
    pub check: Option<CheckSugg>,
    /// The check row is ticked.
    pub check_on: bool,
    /// Seconds paused on private windows (nothing recorded there).
    pub paused_secs: f64,
}

impl Review {
    pub fn new(rec: &Recorder) -> Review {
        let steps: Vec<TStep> = rec.steps().cloned().collect();
        let paused_secs = rec
            .items
            .iter()
            .map(|i| match i {
                Item::Paused { from, to: Some(to), .. } => to - from,
                _ => 0.0,
            })
            .sum();
        let mut r = Review {
            name: String::new(),
            steps,
            check: None,
            check_on: true,
            paused_secs,
        };
        r.infer_check();
        r.name = r.suggest_name();
        r
    }

    /// The app most steps ran in.
    pub fn app(&self) -> String {
        let mut best: Option<(&str, usize)> = None;
        for s in &self.steps {
            if s.exe.is_empty() {
                continue;
            }
            let n = self.steps.iter().filter(|x| x.exe == s.exe).count();
            if best.is_none_or(|(_, b)| n > b) {
                best = Some((&s.exe, n));
            }
        }
        best.map(|(e, _)| e.to_string()).unwrap_or_default()
    }

    /// "Click "Equals" in Calculator".
    pub fn suggest_name(&self) -> String {
        let app = memory::friendly_app(&self.app());
        match self.steps.last() {
            Some(s) if !app.is_empty() => format!("{} in {app}", s.title().replace(['\u{201C}', '\u{201D}'], "")),
            Some(s) => s.title().replace(['\u{201C}', '\u{201D}'], ""),
            None => String::new(),
        }
    }

    /// The newest step whose element has a label: its label still showing
    /// is the check. None: no check (the routine only guides).
    pub fn infer_check(&mut self) {
        let after = self.steps.len().saturating_sub(1);
        let found = self.steps.iter().rev().find_map(|s| {
            let sel = s.sel()?;
            (!sel.name.is_empty() && s.replayable()).then(|| CheckSugg {
                after,
                label: sel.name.clone(),
                exe: s.exe.clone(),
                sel,
            })
        });
        self.check = found;
    }

    pub fn delete(&mut self, i: usize) {
        if i < self.steps.len() {
            let mut s = self.steps.remove(i);
            wipe(&mut s.text);
            self.infer_check();
        }
    }

    pub fn move_up(&mut self, i: usize) {
        if i > 0 && i < self.steps.len() {
            self.steps.swap(i - 1, i);
            self.infer_check();
        }
    }

    pub fn move_down(&mut self, i: usize) {
        if i + 1 < self.steps.len() {
            self.steps.swap(i, i + 1);
            self.infer_check();
        }
    }

    /// Tick or untick "Keep text"; false when that step's text cannot be kept.
    pub fn toggle_keep(&mut self, i: usize) -> bool {
        match self.steps.get_mut(i) {
            Some(s) if s.can_keep() => {
                s.keep = !s.keep;
                true
            }
            _ => false,
        }
    }

    pub fn has_check(&self) -> bool {
        self.check_on && self.check.is_some()
    }

    /// The routine to save. A routine with a check replays (after its Guide
    /// run and the user's yes); one without a check only ever guides.
    pub fn to_routine(&self, date: &str) -> Result<Routine, String> {
        let name: String = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return Err("give it a name".into());
        }
        if memory::has_secret(&name) {
            return Err("the name has a secret word; choose another".into());
        }
        let pat = memory::pattern(&name);
        if pat.is_empty() {
            return Err("give it a name with a word in it".into());
        }
        let mut steps: Vec<Step> = self.steps.iter().filter_map(TStep::to_step).collect();
        if steps.is_empty() {
            return Err("no step can be repeated".into());
        }
        let checked = self.has_check();
        if let (true, Some(c)) = (checked, &self.check) {
            steps.push(Step {
                line: format!("expect #? \"{}\"", c.label),
                sel: Some(c.sel.clone()),
                exe: Some(c.exe.clone()).filter(|e| !e.is_empty()),
                check: true,
                ..Default::default()
            });
        }
        Ok(Routine {
            pattern: pat,
            request: name.clone(),
            app: self.app(),
            steps,
            // The user's review is the second clean run (spec C.3); still
            // Guide first (decision 4).
            ok: if checked { memory::REPLAY_AFTER } else { 0 },
            fail: 0,
            fails_in_row: 0,
            last: date.to_string(),
            created: date.to_string(),
            taught: true,
            name,
            guided: false,
        })
    }

    pub fn wipe(&mut self) {
        for s in self.steps.iter_mut() {
            wipe(&mut s.text);
        }
    }
}

/// A rail chip as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    /// The step number (None for a pause).
    pub n: Option<usize>,
    pub title: String,
    pub sub: String,
    pub paused: bool,
    /// A typing step: "Keep text" is offered on the card.
    pub typing: bool,
}

/// The rail's chips (a pause shows how long, up to `now`).
pub fn chips(items: &[Item], now: f64) -> Vec<Chip> {
    let mut n = 0;
    items
        .iter()
        .map(|i| match i {
            Item::Step(s) => {
                n += 1;
                Chip {
                    n: Some(n),
                    title: s.title(),
                    sub: s.sub(),
                    paused: false,
                    typing: matches!(s.action, Action::Type { secret: false, .. }),
                }
            }
            Item::Paused { app, from, to } => {
                let secs = (to.unwrap_or(now) - from).max(0.0).round() as u64;
                Chip {
                    n: None,
                    title: format!("Paused {secs} s \u{00B7} {app} is private"),
                    sub: "nothing was recorded there".into(),
                    paused: true,
                    typing: false,
                }
            }
        })
        .collect()
}

/// Phrases that start a recording ("watch me", "learn this").
pub fn is_start_phrase(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '!', '?']).to_lowercase();
    let t = t.trim_start_matches("updraft").trim_start_matches([',', ' ']);
    [
        "watch me", "watch", "learn this", "watch me do this", "watch me do it", "i'll show you", "ill show you",
        "let me show you", "learn this job", "watch me do a job",
    ]
    .contains(&t)
}

/// "done" (and its kin) ends a recording.
pub fn is_done_phrase(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    ["done", "i'm done", "im done", "finished", "that's it", "thats it", "stop watching", "done watching"].contains(&t.as_str())
}

/// "keep that text": tick Keep text on the newest typing step.
pub fn is_keep_phrase(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    ["keep that text", "keep the text", "keep text"].contains(&t.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(role: &str, id: &str, name: &str) -> Option<Elem> {
        Some(Elem {
            exe: "CalculatorApp.exe".into(),
            role: role.into(),
            id: id.into(),
            name: name.into(),
            ..Default::default()
        })
    }

    fn click(r: &mut Recorder, e: Option<Elem>, t: f64) {
        r.feed(Ev::Down { x: 10.0, y: 10.0, button: Button::Left, t, el: e });
        r.feed(Ev::Up { x: 11.0, y: 10.0, button: Button::Left, t: t + 0.08 });
    }

    fn key(r: &mut Recorder, vk: u32, ch: Option<char>, t: f64, e: Option<Elem>) {
        // A character's key code is its upper-case letter or digit.
        let vk = match ch {
            Some(c) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u32,
            Some('-') => 0xBD,
            _ => vk,
        };
        r.feed(Ev::Key { vk, ch, t, el: e });
        r.feed(Ev::KeyUp { vk, t: t + 0.03 });
    }

    #[test]
    fn clicks_become_steps_and_two_quick_ones_a_double() {
        let mut r = Recorder::default();
        click(&mut r, el("button", "num1Button", "One"), 1.0);
        click(&mut r, el("button", "plusButton", "Plus"), 2.0);
        assert_eq!(r.step_count(), 2);
        // A second quick click on the same element: one double-click step.
        click(&mut r, el("row", "file3", "Salary.xlsx"), 3.0);
        click(&mut r, el("row", "file3", "Salary.xlsx"), 3.25);
        let s: Vec<&TStep> = r.steps().collect();
        assert_eq!(s.len(), 3);
        assert_eq!(s[2].action, Action::Double);
        // Slow second click: two clicks.
        click(&mut r, el("button", "num2Button", "Two"), 5.0);
        click(&mut r, el("button", "num2Button", "Two"), 6.0);
        assert_eq!(r.step_count(), 5);
        // A press and release far apart is a drag, not replayable.
        r.feed(Ev::Down { x: 0.0, y: 0.0, button: Button::Left, t: 9.0, el: el("button", "a", "A") });
        r.feed(Ev::Up { x: 80.0, y: 0.0, button: Button::Left, t: 9.2 });
        let last = r.steps().last().unwrap();
        assert_eq!(last.action, Action::Drag);
        assert!(!last.replayable());
        // Right-click.
        r.feed(Ev::Down { x: 0.0, y: 0.0, button: Button::Right, t: 10.0, el: el("button", "b", "B") });
        r.feed(Ev::Up { x: 0.0, y: 0.0, button: Button::Right, t: 10.1 });
        assert_eq!(r.steps().last().unwrap().action, Action::Right);
        assert_eq!(r.steps().last().unwrap().to_step().unwrap().line, "click @? right");
    }

    #[test]
    fn typing_coalesces_into_one_step_and_splits_on_focus_enter_and_idle() {
        let mut r = Recorder::default();
        let name = el("field", "txtFileName", "File name");
        for (i, c) in "Sales-Nov".chars().enumerate() {
            key(&mut r, c as u32, Some(c), 1.0 + i as f64 * 0.1, name.clone());
        }
        // Backspace inside the run takes a character off.
        key(&mut r, 0x08, None, 2.0, name.clone());
        assert_eq!(r.step_count(), 1);
        let s = r.steps().next().unwrap();
        assert_eq!(s.action, Action::Type { chars: 8, secret: false });
        assert_eq!(s.text, "Sales-No");
        // Enter is its own key step and ends the run.
        key(&mut r, 0x0D, None, 2.2, name.clone());
        key(&mut r, 'x' as u32, Some('x'), 2.3, name.clone());
        assert_eq!(r.step_count(), 3);
        // More than 2 s idle: a new run.
        key(&mut r, 'y' as u32, Some('y'), 5.0, name.clone());
        assert_eq!(r.step_count(), 4);
        // Another element: a new run.
        key(&mut r, 'z' as u32, Some('z'), 5.1, el("field", "other", ""));
        assert_eq!(r.step_count(), 5);
        // Shift is a modifier for typing, Ctrl makes a shortcut.
        r.feed(Ev::Key { vk: 0xA2, ch: None, t: 6.0, el: None });
        r.feed(Ev::Key { vk: 0x53, ch: Some('s'), t: 6.1, el: name.clone() });
        r.feed(Ev::KeyUp { vk: 0xA2, t: 6.2 });
        let last = r.steps().last().unwrap();
        assert_eq!(last.action, Action::Key("ctrl+s".into()));
        assert_eq!(last.to_step().unwrap().line, "press ctrl+s");
        // Updraft's own keys are not steps.
        r.feed(Ev::Key { vk: 0xA2, ch: None, t: 7.0, el: None });
        r.feed(Ev::Key { vk: 0xA4, ch: None, t: 7.0, el: None });
        r.feed(Ev::Key { vk: 0x20, ch: Some(' '), t: 7.1, el: None });
        assert_eq!(r.step_count(), 6);
    }

    #[test]
    fn password_fields_never_buffer_text_and_cannot_be_kept() {
        let mut r = Recorder::default();
        let mut pw = el("field", "pwd", "Password").unwrap();
        pw.password = true;
        for (i, c) in "hunter2".chars().enumerate() {
            key(&mut r, c as u32, Some(c), 1.0 + i as f64 * 0.1, Some(pw.clone()));
        }
        let s = r.steps().next().unwrap().clone();
        assert_eq!(s.action, Action::Type { chars: 7, secret: true });
        assert!(s.text.is_empty(), "nothing is buffered in a password field");
        assert!(!s.can_keep());
        let step = s.to_step().unwrap();
        assert_eq!(step.line, "type #? <secret>");
        assert!(!step.kept_by_user);
        let mut rev = Review::new(&r);
        assert!(!rev.toggle_keep(0));
        assert!(!rev.steps[0].keep);
    }

    #[test]
    fn private_windows_pause_and_nothing_is_kept_there() {
        let mut r = Recorder::default();
        click(&mut r, el("button", "num1Button", "One"), 1.0);
        r.feed(Ev::Front { t: 2.0, private: Some("Outlook".into()) });
        // Events on the private window: dropped, not even counted.
        let mut out = el("button", "send", "Send").unwrap();
        out.exe = "OUTLOOK.EXE".into();
        out.private = Some("Outlook".into());
        click(&mut r, Some(out.clone()), 3.0);
        key(&mut r, 'a' as u32, Some('a'), 3.5, Some(out));
        // An event without an element while private is dropped too.
        r.feed(Ev::Wheel { delta: -120, t: 4.0, el: None });
        assert_eq!(r.step_count(), 1);
        assert_eq!(r.private.as_deref(), Some("Outlook"));
        r.feed(Ev::Front { t: 42.0, private: None });
        click(&mut r, el("button", "plusButton", "Plus"), 43.0);
        assert_eq!(r.step_count(), 2);
        let c = chips(&r.items, 50.0);
        assert_eq!(c.len(), 3);
        assert!(c[1].paused);
        assert_eq!(c[1].title, "Paused 40 s \u{00B7} Outlook is private");
        assert_eq!(c[2].n, Some(2));
        // A browser on a payment page is private; a normal page is not.
        assert!(private_reason(&[], "C:/x/msedge.exe", "Checkout - Shop").is_some());
        assert!(private_reason(&[], "msedge.exe", "HNB Online").is_some());
        assert!(private_reason(&[], "msedge.exe", "Rust docs").is_none());
        assert_eq!(private_reason(&[], "EXCEL.EXE", "Book1").as_deref(), Some("Excel"));
        assert!(private_reason(&["notepad".into()], "notepad.exe", "x").is_some());
    }

    #[test]
    fn user_pause_esc_twice_own_windows_and_the_step_cap() {
        let mut r = Recorder::default();
        r.set_user_paused(true);
        click(&mut r, el("button", "num1Button", "One"), 1.0);
        assert_eq!(r.step_count(), 0);
        r.set_user_paused(false);
        let mut own = el("button", "x", "Save routine").unwrap();
        own.own = true;
        click(&mut r, Some(own), 2.0);
        assert_eq!(r.step_count(), 0);
        for i in 0..40 {
            click(&mut r, el("button", &format!("b{i}"), "B"), 10.0 + i as f64);
        }
        assert_eq!(r.step_count(), MAX_STEPS);
        assert!(r.too_long);
        key(&mut r, 0x1B, None, 100.0, None);
        assert!(!r.cancelled);
        key(&mut r, 0x1B, None, 100.3, None);
        assert!(r.cancelled);
    }

    #[test]
    fn scroll_notches_join_into_one_step() {
        let mut r = Recorder::default();
        let list = el("group", "list", "");
        r.feed(Ev::Wheel { delta: -120, t: 1.0, el: list.clone() });
        r.feed(Ev::Wheel { delta: -120, t: 1.2, el: list.clone() });
        r.feed(Ev::Wheel { delta: -240, t: 1.4, el: list.clone() });
        assert_eq!(r.step_count(), 1);
        assert_eq!(r.steps().next().unwrap().action, Action::Scroll { down: true, notches: 4 });
        r.feed(Ev::Wheel { delta: 120, t: 1.5, el: list });
        assert_eq!(r.step_count(), 2);
    }

    fn calc_review() -> Review {
        let mut r = Recorder::default();
        click(&mut r, el("button", "num1Button", "One"), 1.0);
        click(&mut r, el("button", "plusButton", "Plus"), 2.0);
        click(&mut r, el("button", "num2Button", "Two"), 3.0);
        click(&mut r, el("button", "equalButton", "Equals"), 4.0);
        Review::new(&r)
    }

    #[test]
    fn review_edits_delete_reorder_keep_and_the_check() {
        let mut rev = calc_review();
        assert_eq!(rev.name, "Click Equals in Calculator");
        assert_eq!(rev.check.as_ref().unwrap().label, "Equals");
        rev.move_up(3);
        assert_eq!(rev.steps[2].el.as_ref().unwrap().name, "Equals");
        rev.move_down(2);
        assert_eq!(rev.steps[3].el.as_ref().unwrap().name, "Equals");
        rev.delete(3);
        assert_eq!(rev.steps.len(), 3);
        assert_eq!(rev.check.as_ref().unwrap().label, "Two");
        // A typing step: Keep text toggles, and only then is the text saved.
        let mut r = Recorder::default();
        for (i, c) in "Nov".chars().enumerate() {
            key(&mut r, c as u32, Some(c), 1.0 + i as f64 * 0.1, el("edit", "txtMonth", "Month"));
        }
        let mut rv = Review::new(&r);
        rv.name = "type the month".into();
        let line = |rv: &Review| rv.to_routine("2026-12-21").unwrap().steps[0].line.clone();
        assert_eq!(line(&rv), "type #? {ask}");
        assert!(rv.toggle_keep(0));
        assert_eq!(line(&rv), "type #? \"Nov\"");
        assert!(rv.to_routine("2026-12-21").unwrap().steps[0].kept_by_user);
        assert!(rv.toggle_keep(0));
        assert_eq!(line(&rv), "type #? {ask}");
        rv.wipe();
        assert!(rv.steps[0].text.is_empty());
        // No name: refused.
        rv.name = "  ".into();
        assert!(rv.to_routine("2026-12-21").is_err());
    }

    #[test]
    fn saved_routines_round_trip_through_routines_json_and_play_guide_first() {
        let mut rev = calc_review();
        rev.name = "add one and two".into();
        let r = rev.to_routine("2026-12-21").unwrap();
        assert!(r.taught);
        assert_eq!(r.steps.len(), 5);
        assert_eq!(r.steps[0].line, "click #?");
        assert_eq!(r.steps[4].line, "expect #? \"Equals\"");
        assert!(r.steps[4].check);
        assert!(r.checked());
        // Decision 4: the first run is Guide; Drive only after the user's yes.
        assert!(r.guide_first());
        assert!(!r.ready());
        let dir = std::env::temp_dir().join(format!("updraft-teach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut mem = memory::Memory::default();
        mem.add_taught(r.clone());
        mem.save(&dir).unwrap();
        let mut back = memory::Memory::load(&dir);
        assert_eq!(back.routines, vec![r.clone()]);
        assert_eq!(back.taught("Add one and two").map(|x| x.name.as_str()), Some("add one and two"));
        assert!(back.routine_for("add one and two").is_none(), "not ready before the Guide run");
        back.set_guided(&r.pattern, true, "2026-12-21");
        back.save(&dir).unwrap();
        let again = memory::Memory::load(&dir);
        let t = again.taught("add one and two").unwrap();
        assert!(t.guided && t.ready() && !t.guide_first());
        assert!(again.routine_for("add one and two").is_some());
        // The JSON carries the new fields; no typed text, no window titles.
        let text = std::fs::read_to_string(dir.join("routines.json")).unwrap();
        assert!(text.contains("\"taught\": true") && text.contains("\"guided\": true"));
        assert!(text.contains("\"check\": true"));
        let _ = std::fs::remove_dir_all(&dir);
        // Without a check it only ever guides.
        let mut rev = calc_review();
        rev.name = "x".into();
        rev.check_on = false;
        let r = rev.to_routine("2026-12-21").unwrap();
        assert!(!r.checked() && r.ok == 0);
        let mut r2 = r.clone();
        r2.guided = true;
        assert!(r2.guide_first() && !r2.ready());
        // Run by name.
        assert_eq!(memory::taught_name("Run add one and two.").as_deref(), Some("add one and two"));
        assert_eq!(memory::taught_name("run \u{201C}x\u{201D}").as_deref(), Some("x"));
        assert!(memory::taught_name("open calculator").is_none());
    }

    #[test]
    fn teach_selectors_are_found_again_through_memory_find() {
        use freefall_client_core::protocol::AxElement;
        let e = el("button", "num1Button", "One").unwrap();
        let sel = e.selector().unwrap();
        let a: AxElement = serde_json::from_value(
            serde_json::json!({"n": 7, "role": "button", "id": "num1Button", "title": "One", "x": 1, "y": 2, "w": 3, "h": 4}),
        )
        .unwrap();
        assert_eq!(memory::find(&[a], &sel), Some(7));
        // A field's name is content: not shown, not kept.
        let f = el("field", "", "Dear John").unwrap();
        assert!(f.selector().is_none());
        assert_eq!(f.label(), "");
    }

    #[test]
    fn phrases() {
        assert!(is_start_phrase("Watch me."));
        assert!(is_start_phrase("learn this"));
        assert!(!is_start_phrase("watch the video"));
        assert!(is_done_phrase("Done."));
        assert!(!is_done_phrase("done with the report"));
        assert!(is_keep_phrase("keep that text"));
    }
}
