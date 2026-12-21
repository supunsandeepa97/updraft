//! Motion maths for the overlay: an ease-in-out glide (the AI
//! pointer's), tweens and easing, fades, the label's side flip, the
//! pointer's colour states and the orb's states and poses. Pure functions of time (seconds as `f64`), so the
//! live overlay, the scripted demo and the PNG renders all share them and
//! the tests need no window.

use std::f64::consts::PI;

/// The glide's length: calm on short hops, never longer than the pause
/// before the click (`ring_ms`), so the pointer has arrived when it acts.
pub fn glide_secs(dist: f64, ring_ms: u64) -> f64 {
    let max = (ring_ms as f64 / 1000.0 * 0.95).max(0.16);
    (0.16 + dist / 4200.0).clamp(0.16, 0.42).min(max)
}

/// A point that glides to its target with an ease-in-out curve (a cubic
/// Hermite: no overshoot, no bounce) and can be retargeted mid-flight from
/// where it is and how fast it moves; a 120 ms ease-out when motion is reduced.
#[derive(Clone, Copy, Debug)]
pub struct Glide {
    pub target: (f64, f64),
    from: (f64, f64),
    /// Velocity (px/s) when the leg started (0 from rest).
    v0: (f64, f64),
    start: f64,
    dur: f64,
    ring_ms: u64,
    reduce: bool,
}

/// The reduced-motion glide: 120 ms ease-out.
pub const REDUCED_GLIDE_S: f64 = 0.12;

impl Glide {
    pub fn new(from: (f64, f64), to: (f64, f64), now: f64, ring_ms: u64, reduce: bool) -> Glide {
        let mut g = Glide {
            target: to,
            from,
            v0: (0.0, 0.0),
            start: now,
            dur: 0.0,
            ring_ms,
            reduce,
        };
        g.dur = g.leg_secs();
        g
    }

    fn leg_secs(&self) -> f64 {
        if self.reduce {
            return REDUCED_GLIDE_S;
        }
        let d = ((self.target.0 - self.from.0).powi(2) + (self.target.1 - self.from.1).powi(2)).sqrt();
        glide_secs(d, self.ring_ms)
    }

    /// Position and velocity at `now`.
    pub fn state(&self, now: f64) -> ((f64, f64), (f64, f64)) {
        let t = now - self.start;
        let k = progress(t, self.dur);
        if k >= 1.0 {
            return (self.target, (0.0, 0.0));
        }
        if self.reduce {
            let e = ease_out_cubic(k);
            let p = (
                self.from.0 + (self.target.0 - self.from.0) * e,
                self.from.1 + (self.target.1 - self.from.1) * e,
            );
            return (p, (0.0, 0.0));
        }
        // Hermite basis: start point and speed, end point at rest.
        let (k2, k3) = (k * k, k * k * k);
        let h00 = 2.0 * k3 - 3.0 * k2 + 1.0;
        let h10 = k3 - 2.0 * k2 + k;
        let h01 = -2.0 * k3 + 3.0 * k2;
        let d00 = 6.0 * k2 - 6.0 * k;
        let d10 = 3.0 * k2 - 4.0 * k + 1.0;
        let d01 = -6.0 * k2 + 6.0 * k;
        let axis = |p0: f64, v0: f64, p1: f64| {
            let m = v0 * self.dur;
            (h00 * p0 + h10 * m + h01 * p1, (d00 * p0 + d10 * m + d01 * p1) / self.dur)
        };
        let (x, vx) = axis(self.from.0, self.v0.0, self.target.0);
        let (y, vy) = axis(self.from.1, self.v0.1, self.target.1);
        ((x, y), (vx, vy))
    }

    pub fn pos(&self, now: f64) -> (f64, f64) {
        self.state(now).0
    }

    /// A new target from wherever the point is now, keeping its speed.
    pub fn retarget(&mut self, to: (f64, f64), now: f64, reduce: bool) {
        let (p, v) = self.state(now);
        self.from = p;
        self.target = to;
        self.reduce = reduce;
        self.v0 = if reduce { (0.0, 0.0) } else { v };
        self.start = now;
        self.dur = self.leg_secs();
    }

    /// Jump onto the target (the action is about to land there).
    pub fn snap(&mut self, now: f64) {
        self.from = self.target;
        self.v0 = (0.0, 0.0);
        self.start = now;
        self.dur = 0.0;
    }

    /// How far through this leg the glide is (0..1).
    pub fn leg_progress(&self, now: f64) -> f64 {
        progress(now - self.start, self.dur)
    }

    /// The dotted trail behind the point at `now`, newest first: points (in
    /// the glide's pixels) `TRAIL_GAP` DIP apart along this leg's path, at
    /// most `TRAIL_N`. `scale` is pixels per DIP. None with reduced motion or
    /// once it has landed.
    pub fn trail(&self, now: f64, scale: f64) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        if self.reduce || !self.moving(now) {
            return out;
        }
        let gap = TRAIL_GAP * scale.max(0.5);
        let mut last = self.pos(now);
        let mut t = now;
        while out.len() < TRAIL_N {
            t -= 0.001;
            if t < self.start {
                break;
            }
            let p = self.pos(t);
            if ((p.0 - last.0).powi(2) + (p.1 - last.1).powi(2)).sqrt() >= gap {
                out.push(p);
                last = p;
            }
        }
        out
    }

    /// Still moving visibly (more than a quarter pixel away or faster than 2 px/s).
    pub fn moving(&self, now: f64) -> bool {
        let (p, v) = self.state(now);
        let d = ((p.0 - self.target.0).powi(2) + (p.1 - self.target.1).powi(2)).sqrt();
        d > 0.25 || (v.0 * v.0 + v.1 * v.1).sqrt() > 2.0
    }
}

/// 0..=1 progress of `t` seconds through a `dur`-second tween (0 s = done).
pub fn progress(t: f64, dur: f64) -> f64 {
    if dur <= 0.0 { 1.0 } else { (t / dur).clamp(0.0, 1.0) }
}

pub fn ease_out_cubic(k: f64) -> f64 {
    1.0 - (1.0 - k).powi(3)
}

pub fn ease_in_cubic(k: f64) -> f64 {
    k * k * k
}

/// Ease-out with a small overshoot (the "pop" for marks and the pill).
pub fn ease_out_back(k: f64) -> f64 {
    let c1 = 1.4;
    let c3 = c1 + 1.0;
    1.0 + c3 * (k - 1.0).powi(3) + c1 * (k - 1.0).powi(2)
}

/// Something that fades (and slides) in and out. `level` is 0 hidden to 1
/// shown, eased: ease-out on the way in, ease-in on the way out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    pub on: bool,
    /// When `on` last changed.
    pub at: f64,
    pub in_s: f64,
    pub out_s: f64,
    /// The level when `on` last changed (so a reversal starts from there).
    from: f64,
}

impl Fade {
    pub const fn new(in_s: f64, out_s: f64) -> Fade {
        Fade {
            on: false,
            at: f64::NEG_INFINITY,
            in_s,
            out_s,
            from: 0.0,
        }
    }

    pub fn set(&mut self, on: bool, now: f64, reduce: bool) {
        if on == self.on {
            return;
        }
        self.from = if reduce { if on { 0.0 } else { 1.0 } } else { self.level(now) };
        self.on = on;
        self.at = if reduce { f64::NEG_INFINITY } else { now };
    }

    /// Whether it is (going) on.
    pub fn on(&self) -> bool {
        self.on
    }

    pub fn level(&self, now: f64) -> f64 {
        let t = now - self.at;
        if self.on {
            let k = progress(t, self.in_s * (1.0 - self.from));
            self.from + (1.0 - self.from) * ease_out_cubic(k)
        } else {
            let k = progress(t, self.out_s * self.from);
            self.from * (1.0 - ease_in_cubic(k))
        }
    }

    pub fn animating(&self, now: f64) -> bool {
        let l = self.level(now);
        if self.on { l < 1.0 } else { l > 0.0 }
    }

    /// Anything to draw at all.
    pub fn visible(&self, now: f64) -> bool {
        self.on || self.level(now) > 0.0
    }
}

/// A 0..1 loop with a smooth cosine shape (breathing).
pub fn breath(now: f64, period: f64) -> f64 {
    0.5 - 0.5 * (2.0 * PI * now / period).cos()
}

/// The working glow's strength (0..1 of its 25% peak): breathes 0.55..1 every 1.6 s.
pub fn glow_strength(now: f64, reduce: bool) -> f64 {
    if reduce { 0.85 } else { 0.55 + 0.45 * breath(now, 1.6) }
}

/// The click ripple, `t` seconds after the click: scale 0.4 to 1.6 of its
/// 11 DIP radius and opacity 0.55 to 0 over 350 ms; `None` when over.
pub const RIPPLE_S: f64 = 0.35;
pub fn ripple(t: f64) -> Option<(f64, f64)> {
    if !(0.0..RIPPLE_S).contains(&t) {
        return None;
    }
    let k = t / RIPPLE_S;
    Some((0.4 + 1.2 * ease_out_cubic(k), 0.55 * (1.0 - k)))
}

/// The press squish: down to 0.92 in 70 ms, back to 1 by 250 ms.
pub fn squish(t: f64, reduce: bool) -> f64 {
    if reduce || !(0.0..0.25).contains(&t) {
        return 1.0;
    }
    if t < 0.07 {
        1.0 - 0.08 * ease_out_cubic(t / 0.07)
    } else {
        0.92 + 0.08 * ease_out_back((t - 0.07) / 0.18)
    }
}

/// The tip on the device grid: the arrow's 1 DIP hairline and its straight
/// edges then cover whole pixels (pixel centres at 1x, pixel edges at 2x).
/// `px` is the tip in device pixels from the layer's whole-pixel origin.
pub fn snap_tip(px: f64, scale: f64) -> f64 {
    let half = (scale * 0.5).fract();
    (px - half).round() + half
}

/// Where the label pill goes: centred under the drop's body (as Freefall's
/// pill), clear of it; above the pointed corner when it would leave the
/// bottom of `bounds` (left, top, right, bottom); kept inside sideways.
/// Returns its top-left and whether it went above.
pub fn label_place(tip: (f64, f64), size: (f64, f64), bounds: (f64, f64, f64, f64)) -> ((f64, f64), bool) {
    /// The body's centre from the corner, and the gap from it to the pill.
    const CENTRE: f64 = 13.0;
    const BELOW: f64 = 17.0;
    const ABOVE: f64 = 9.0;
    const MARGIN: f64 = 8.0;
    let (w, h) = size;
    let mut x = tip.0 + CENTRE - w / 2.0;
    x = x.min(bounds.2 - MARGIN - w).max(bounds.0 + MARGIN);
    let mut y = tip.1 + CENTRE + BELOW;
    let mut above = false;
    if y + h > bounds.3 - MARGIN {
        y = tip.1 - ABOVE - h;
        above = true;
    }
    y = y.max(bounds.1 + MARGIN);
    ((x, y), above)
}

/// The cursor's colour state, as Freefall's: working orange, waiting
/// (confirm) amber, error red, done green.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Working,
    Waiting,
    Error,
    Done,
}

/// How long a done/error flash lasts.
pub const FLASH_S: f64 = 1.4;

/// Waiting wins while the pill shows; otherwise a recent done/error flash;
/// otherwise working.
pub fn tone(waiting: bool, flash: Option<(Tone, f64)>, now: f64) -> Tone {
    if waiting {
        return Tone::Waiting;
    }
    match flash {
        Some((t, at)) if now - at < FLASH_S => t,
        _ => Tone::Working,
    }
}

/// The whole UI's theme: blue (default) or warm (Freefall's coral, amber,
/// red and green). Set from config `pointer_color` on every overlay frame;
/// the draw code reads it through `warm()`, the palette functions take it
/// as a plain argument so the tests can check both.
static WARM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_warm(on: bool) {
    WARM.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn warm() -> bool {
    WARM.load(std::sync::atomic::Ordering::Relaxed)
}

/// Blue theme, one cool family: blue at work, violet for "wait / asks
/// you", rose for a problem, teal for done.
/// The command box's caret glow: 25% -> 12% -> 25% over 1.1 s.
pub fn caret_glow(t: f64) -> f32 {
    let ph = (t / 1.1).fract();
    (0.185 + 0.065 * (ph * std::f64::consts::TAU).cos()) as f32
}

pub mod blue {
    pub const HI: u32 = 0x3D95FF;
    pub const MID: u32 = 0x1A8CFF;
    pub const DEEP: u32 = 0x2563EB;
    pub const VIOLET: u32 = 0x8B5CF6;
    pub const ROSE: u32 = 0xE5488A;
    pub const TEAL: u32 = 0x0D9488;
}

impl Tone {
    /// Top, middle and bottom of a state gradient (0xRRGGBB): Guide marks,
    /// the answer card's accent bar.
    pub fn gradient(self, warm: bool) -> [u32; 3] {
        match (self, warm) {
            (Tone::Working, true) => [0xFFA16B, 0xFF6A3D, 0xE8484F],
            (Tone::Waiting, true) => [0xFFC94D, 0xF2A600, 0xD48A00],
            (Tone::Error, true) => [0xFF6B88, 0xE3365A, 0xC42445],
            (Tone::Done, true) => [0x4FD69B, 0x1FA971, 0x178A5C],
            (Tone::Working, false) => [0x5AA8FF, 0x1A8CFF, 0x1D4ED8],
            (Tone::Waiting, false) => [0xB49CFF, 0x8B5CF6, 0x6D28D9],
            (Tone::Error, false) => [0xF27AAE, 0xE5488A, 0xBE185D],
            (Tone::Done, false) => [0x4FD1C5, 0x14B8A6, 0x0F766E],
        }
    }

    /// A filled button's or label's colour (0xRRGGBB, drawn at 92%), white text on it.
    pub fn label(self, warm: bool) -> u32 {
        match (self, warm) {
            (Tone::Working, true) => 0xBF3F0A,
            (Tone::Waiting, true) => 0x8A5A00,
            (Tone::Error, true) => 0xC42445,
            (Tone::Done, true) => 0x0F7A4A,
            (Tone::Working, false) => 0x1558D6,
            (Tone::Waiting, false) => 0x6D28D9,
            (Tone::Error, false) => 0xBE185D,
            (Tone::Done, false) => 0x0F766E,
        }
    }
}

/// The "asks you / heads up" colour on dark glass (warning dot, "Allow?",
/// the countdown): amber when warm, a light violet when blue.
pub fn hold(warm: bool) -> u32 {
    if warm { 0xFFBB2E } else { 0xB49CFF }
}

/// The warning pill's text.
pub fn hold_text(warm: bool) -> u32 {
    if warm { 0xFFE2A8 } else { 0xDCD2FF }
}

/// The edge glow's two colours (strong edge, soft fade).
pub fn glow_colors(warm: bool) -> (u32, u32) {
    if warm { (0xFF6233, 0xFF8F61) } else { (0x1A8CFF, 0x5AA8FF) }
}

/// The Yes button's gradient (top, bottom) at rest, hovered and pressed.
pub fn yes_colors(warm: bool, hover: bool, pressed: bool) -> (u32, u32) {
    match (warm, pressed, hover) {
        (true, true, _) => (0xA83608, 0x962F06),
        (true, false, true) => (0xD24C14, 0xC4420C),
        (true, false, false) => (0xC84710, Tone::Working.label(true)),
        (false, true, _) => (0x124CB8, 0x0F44A6),
        (false, false, true) => (0x2570EA, 0x1E66E0),
        (false, false, false) => (0x1E6FE8, Tone::Working.label(false)),
    }
}

/// The pointer's one accent per state (0xRRGGBB): its ripple, dotted
/// trail, listening rings, glow and label dot. Each has at least 3:1 contrast
/// on white and on near-black, so it reads on any page. `warm` is config
/// `pointer_color = "warm"` (Freefall's coral); the default is blue.
impl Tone {
    pub fn accent(self, warm: bool) -> u32 {
        match (self, warm) {
            (Tone::Working | Tone::Done, true) => 0xEE5A2B,
            (Tone::Waiting, true) => 0xC97A00,
            (Tone::Error, true) => 0xE5484D,
            (Tone::Working | Tone::Done, false) => blue::MID,
            (Tone::Waiting, false) => blue::VIOLET,
            (Tone::Error, false) => blue::ROSE,
        }
    }

    /// The drop's body: top-left, middle and bottom-right gradient stops
    /// (0xRRGGBB, alpha), as Freefall's `Theme.Gradient.body`. Done keeps
    /// the working body (it shows a check and a green ring instead).
    pub fn body(self, warm: bool) -> [(u32, f32); 3] {
        match (self, warm) {
            (Tone::Working | Tone::Done, true) => [(0xFF8F61, 1.0), (0xFF6233, 1.0), (0xE34A1C, 1.0)],
            (Tone::Waiting, true) => [(0xF2A600, 0.85), (0xF2A600, 1.0), (0xD48A00, 1.0)],
            (Tone::Error, true) => [(0xE3365A, 0.85), (0xE3365A, 1.0), (0xE3365A, 1.0)],
            (Tone::Working | Tone::Done, false) => [(blue::HI, 1.0), (blue::MID, 1.0), (blue::DEEP, 1.0)],
            (Tone::Waiting, false) => [(0x9A7BFF, 1.0), (blue::VIOLET, 1.0), (0x7748EC, 1.0)],
            (Tone::Error, false) => [(0xEE5D99, 1.0), (blue::ROSE, 1.0), (0xD0387A, 1.0)],
        }
    }
}

/// The light half of the thinking shimmer (Freefall's `sky` on coral; a pale
/// blue on the blue drop so the band still reads).
pub fn sky(warm: bool) -> u32 {
    if warm { 0x5E9BFF } else { 0xCFE6FF }
}
/// Done: the burst ring and the label dot (Freefall's `landed` green, or teal).
pub fn landed(warm: bool) -> u32 {
    if warm { 0x1FA971 } else { blue::TEAL }
}

/// The label pill fades in over 120 ms.
pub const LABEL_FADE_S: f64 = 0.12;
/// At most this many characters in the label (then "…").
pub const LABEL_MAX: usize = 28;

/// The label cut to `LABEL_MAX` characters on a character boundary.
pub fn label_cut(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= LABEL_MAX {
        return s.to_string();
    }
    let cut: String = s.chars().take(LABEL_MAX - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

/// What the cursor's label says: the agent's own words, or "Would ..." in Dry-run.
pub fn label_text(doing: &str, dry_run: bool) -> String {
    let d = doing.trim();
    match (dry_run, d.is_empty()) {
        (false, true) => "Updraft".into(),
        (true, true) => "Would click".into(),
        (false, false) => d.to_string(),
        (true, false) => {
            let mut c = d.chars();
            let first = c.next().map(|f| f.to_lowercase().collect::<String>()).unwrap_or_default();
            format!("Would {first}{}", c.as_str())
        }
    }
}

// ------------------------------------------------------------------ the orb

/// What the orb at the top of the screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrbState {
    /// Nothing runs (the box is open, or a task just ended).
    Idle,
    /// Live hears the mic; the orb breathes with its level.
    Listening,
    /// Waiting for the model (Claude writes, a delegated job plans).
    Thinking,
    /// Lines run on the PC.
    Working,
    /// Updraft talks (Live voice, a say line).
    Speaking,
    /// The confirm pill waits for the user.
    Waiting,
    Error,
    Done,
}

impl OrbState {
    /// The body's colours, light to deep (0xRRGGBB): Updraft's own warm
    /// ember palette; amber while waiting, red on error, green when done.
    /// Blue theme: sky to deep blue; violet waiting, rose error, teal done.
    pub fn palette(self, warm: bool) -> [u32; 4] {
        match (self, warm) {
            (OrbState::Waiting, true) => [0xFFE3A3, 0xFFC447, 0xF29A1F, 0xC9700E],
            (OrbState::Error, true) => [0xFFB3B3, 0xFF6B6B, 0xE0364F, 0xA81E3B],
            (OrbState::Done, true) => [0xC8F5DC, 0x5FD9A0, 0x22B07A, 0x157A57],
            (_, true) => [0xFFD9A8, 0xFF9A52, 0xFF5E57, 0xC93A6E],
            (OrbState::Waiting, false) => [0xE9DFFF, 0xB49CFF, 0x8B5CF6, 0x5B21B6],
            (OrbState::Error, false) => [0xFFD1E4, 0xF47FB0, 0xE5488A, 0x9D174D],
            (OrbState::Done, false) => [0xCCFBF1, 0x5EEAD4, 0x14B8A6, 0x0F766E],
            (_, false) => [0xD6EAFF, 0x6FB3FF, 0x1A8CFF, 0x1D4ED8],
        }
    }

    /// Small blobs that drift inside the body (light, accent, deep).
    pub fn blobs(self, warm: bool) -> [u32; 3] {
        match (self, warm) {
            (OrbState::Waiting, true) => [0xFFF1C2, 0xFFB01F, 0xE07B12],
            (OrbState::Error, true) => [0xFFD0D0, 0xFF4F6D, 0xB0203F],
            (OrbState::Done, true) => [0xE5FFF1, 0x3ED39A, 0x10855E],
            (_, true) => [0xFFE59A, 0xFF5F86, 0xFF7A2E],
            (OrbState::Waiting, false) => [0xF3EEFF, 0xA78BFA, 0x6D28D9],
            (OrbState::Error, false) => [0xFFE4EF, 0xEC4899, 0xBE185D],
            (OrbState::Done, false) => [0xE6FFFA, 0x2DD4BF, 0x0F766E],
            (_, false) => [0xE8F3FF, 0x38BDF8, 0x6366F1],
        }
    }

    /// Radians per second the blobs drift at.
    fn swirl(self) -> f64 {
        match self {
            OrbState::Idle | OrbState::Done => 0.35,
            OrbState::Listening => 0.7,
            OrbState::Thinking => 1.9,
            OrbState::Working => 1.0,
            OrbState::Speaking => 1.1,
            OrbState::Waiting => 0.5,
            OrbState::Error => 0.3,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            OrbState::Idle => "Ready",
            OrbState::Listening => "Listening",
            OrbState::Thinking => "Thinking",
            OrbState::Working => "Working",
            OrbState::Speaking => "Speaking",
            OrbState::Waiting => "Waiting for you",
            OrbState::Error => "Something went wrong",
            OrbState::Done => "Done",
        }
    }
}

/// One frame of the orb, all relative to its resting radius (1.0 = 22 DIP).
#[derive(Clone, Debug, PartialEq)]
pub struct OrbPose {
    /// Body scale.
    pub scale: f64,
    /// Blob centres (dx, dy) as fractions of the radius.
    pub blobs: [(f64, f64); 3],
    /// Thinking: the angle (radians) of a bright arc that circles the body.
    pub arc: Option<f64>,
    /// Speaking: rings leaving the body, (radius, opacity), radius in body radii.
    pub ripples: Vec<(f64, f64)>,
    /// Error: a short sideways shake (fraction of the radius).
    pub shake: f64,
    /// Halo strength 0..1.
    pub glow: f64,
}

/// The orb at `t` seconds, in `state` (entered at `since`), with the mic
/// `level` (0..1, Listening only). Reduced motion: a still pose that only
/// says the state by colour, the arc (fixed) and scale.
pub fn orb_pose(state: OrbState, t: f64, since: f64, level: f64, reduce: bool) -> OrbPose {
    let level = level.clamp(0.0, 1.0);
    let w = if reduce { 0.0 } else { state.swirl() };
    let blob = |i: usize| {
        let phase = i as f64 * 2.0 * PI / 3.0;
        let speed = w * (1.0 + 0.23 * i as f64);
        let a = phase + speed * t;
        let r = 0.42 + if reduce { 0.0 } else { 0.08 * (0.7 * t + phase).sin() };
        (r * a.cos(), r * a.sin() * 0.9)
    };
    let mut pose = OrbPose {
        scale: 1.0,
        blobs: [blob(0), blob(1), blob(2)],
        arc: None,
        ripples: Vec::new(),
        shake: 0.0,
        glow: 0.55,
    };
    if reduce {
        if state == OrbState::Thinking {
            pose.arc = Some(-PI / 2.0);
        }
        if state == OrbState::Listening {
            pose.scale = 1.0 + 0.12 * level;
        }
        return pose;
    }
    let dt = (t - since).max(0.0);
    // Entering a state: a short swell (0.96 -> 1.0 over 250 ms).
    let enter = 0.96 + 0.04 * ease_out_cubic(progress(dt, 0.25));
    match state {
        OrbState::Idle | OrbState::Done => {
            pose.scale = enter * (0.98 + 0.02 * breath(t, 4.0));
            pose.glow = 0.45;
        }
        OrbState::Listening => {
            pose.scale = enter * (1.0 + 0.16 * level + 0.015 * breath(t, 3.0));
            pose.glow = 0.5 + 0.5 * level;
        }
        OrbState::Thinking => {
            pose.scale = enter * (0.95 + 0.02 * breath(t, 2.4));
            pose.arc = Some(t * 2.0 * PI / 1.6);
            pose.glow = 0.6;
        }
        OrbState::Working => {
            pose.scale = enter * (0.98 + 0.05 * breath(t, 1.2));
            pose.glow = 0.55 + 0.25 * breath(t, 1.2);
        }
        OrbState::Speaking => {
            pose.scale = enter * (1.0 + 0.04 * breath(t, 0.6));
            for k in 0..2 {
                let ph = ((t / 1.3) + k as f64 * 0.5).fract();
                pose.ripples.push((1.05 + 0.75 * ease_out_cubic(ph), 0.42 * (1.0 - ph)));
            }
            pose.glow = 0.7;
        }
        OrbState::Waiting => {
            pose.scale = enter * (0.97 + 0.04 * breath(t, 1.8));
            pose.glow = 0.6;
        }
        OrbState::Error => {
            pose.scale = enter;
            pose.shake = 0.12 * (dt * 38.0).sin() * (-dt * 5.0).exp();
            pose.glow = 0.5;
        }
    }
    pose
}

/// Whether the orb moves at all in this state (no frames needed otherwise).
pub fn orb_moves(state: OrbState, reduce: bool) -> bool {
    !reduce || state == OrbState::Listening
}

/// The thinking shimmer: a light band sweeps across the drop every 1.1 s.
pub const SHIMMER_S: f64 = 1.1;

/// The shimmer band's phase (0..1) at `t`; a still band (0.5) with reduced motion.
pub fn shimmer(t: f64, reduce: bool) -> f64 {
    if reduce { 0.5 } else { t.rem_euclid(SHIMMER_S) / SHIMMER_S }
}

/// The error shake, `t` seconds after the error: 3 cycles, 6 DIP, 0.4 s,
/// fading out (Freefall's); none with reduced motion.
pub fn shake(t: f64, reduce: bool) -> f64 {
    if reduce || !(0.0..0.4).contains(&t) {
        return 0.0;
    }
    6.0 * (t / 0.4 * 3.0 * 2.0 * PI).sin() * (1.0 - t / 0.4)
}

/// The done burst, `t` seconds after done: a green ring growing from 0.6 to
/// 2.2 times its 11 DIP radius while it fades from 50%; `None` when over or
/// with reduced motion.
pub const BURST_S: f64 = 0.6;
pub fn burst(t: f64, reduce: bool) -> Option<(f64, f64)> {
    if reduce || !(0.0..BURST_S).contains(&t) {
        return None;
    }
    let k = t / BURST_S;
    Some((0.6 + 1.6 * k, 0.5 * (1.0 - k)))
}

/// The drop's lean while it flies (Freefall's `Flight.pose`): its pointed
/// corner turns toward the way it travels, up to 40 degrees, and it grows by
/// up to 12%, both weighted by sin(pi u) so they are zero at take-off and at
/// landing (the corner is back on the hotspot when it acts).
pub fn fly_pose(vel: (f64, f64), u: f64) -> (f64, f64) {
    let w = (PI * u.clamp(0.0, 1.0)).sin();
    if w <= 0.0 || (vel.0 == 0.0 && vel.1 == 0.0) {
        return (0.0, 1.0);
    }
    let mut a = vel.1.atan2(vel.0).to_degrees() + 135.0;
    while a > 180.0 {
        a -= 360.0;
    }
    while a < -180.0 {
        a += 360.0;
    }
    ((a * w).clamp(-40.0, 40.0), 1.0 + 0.12 * w)
}

/// The working trail: at most `TRAIL_N` dots, `TRAIL_GAP` DIP apart along
/// the path just flown (so it stays short however fast the glide is).
pub const TRAIL_N: usize = 6;
pub const TRAIL_GAP: f64 = 9.0;

/// Dot `i` of `n` (newest first): its diameter (DIP) and opacity. Smaller
/// and fainter than Freefall's 7 DIP / 45%, so it stays quiet.
pub fn trail_dot(i: usize, n: usize) -> (f64, f64) {
    let k = if n > 1 { i as f64 / (n - 1) as f64 } else { 0.0 };
    (4.5 - 3.0 * k, 0.34 * (1.0 - 0.8 * k))
}

/// How long a subtitle stays: 3.5 s plus 45 ms a character, at most 12 s.
pub fn subtitle_secs(text: &str) -> f64 {
    (3.5 + 0.045 * text.chars().count() as f64).min(12.0)
}

/// Relative luminance of 0xRRGGBB (WCAG).
#[cfg(test)]
pub fn luminance(rgb: u32) -> f64 {
    let ch = |s: u32| {
        let c = ((rgb >> s) & 0xFF) as f64 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

/// WCAG contrast ratio of two 0xRRGGBB colours.
#[cfg(test)]
pub fn contrast(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `fg` at `alpha` over `bg` (0xRRGGBB).
#[cfg(test)]
pub fn over(fg: u32, alpha: f64, bg: u32) -> u32 {
    let mix = |s: u32| {
        let f = ((fg >> s) & 0xFF) as f64;
        let b = ((bg >> s) & 0xFF) as f64;
        ((f * alpha + b * (1.0 - alpha)).round() as u32) << s
    };
    mix(16) | mix(8) | mix(0)
}

// ------------------------------------------------------------------ motion table (21 Dec 2026)

/// Every duration and easing of the draw toolkit and the UI motion
/// upgrade, in one place, so the tests can hold them to the 100-400 ms band
/// and to the reduce-motion mapping (`DRAW-UI-SPEC.md` B).
pub struct Motion;

// The spec's full table; the command-box keys are not used yet.
#[allow(dead_code)]
impl Motion {
    /// Reduce-motion: every entry is an instant swap or this fade.
    pub const REDUCED: f64 = 0.12;
    pub const ARROW_IN: f64 = 0.28;
    pub const ARROW_HEAD: f64 = 0.12;
    pub const CIRCLE_IN: f64 = 0.32;
    pub const HIGHLIGHT_IN: f64 = 0.20;
    pub const UNDERLINE_IN: f64 = 0.22;
    pub const SPOT_DIM_IN: f64 = 0.20;
    pub const SPOT_RING_IN: f64 = 0.24;
    pub const SPOT_RING_DELAY: f64 = 0.08;
    pub const CALLOUT_IN: f64 = 0.18;
    pub const LEADER_IN: f64 = 0.16;
    pub const STEP_IN: f64 = 0.24;
    pub const STEP_LABEL_IN: f64 = 0.16;
    pub const STEP_LABEL_DELAY: f64 = 0.08;
    pub const INK_MAX: f64 = 0.40;
    pub const INK_SPEED: f64 = 1400.0;
    pub const LABEL_IN: f64 = 0.16;
    pub const PATH_DOT_GAP: f64 = 0.04;
    pub const PATH_DOT_IN: f64 = 0.10;
    pub const PATH_MAX: f64 = 0.40;
    pub const MARKER_SLOW: f64 = 1.15;
    pub const EXIT_ARROW: f64 = 0.16;
    pub const EXIT_SHORT: f64 = 0.14;
    pub const EXIT_SPOT: f64 = 0.18;
    pub const EXIT_LABEL: f64 = 0.12;
    pub const FOLLOW_MOVE: f64 = 0.16;
    pub const CLEAR_STAGGER: f64 = 0.02;
    pub const CLEAR_MAX: f64 = 0.30;
    // B. UI motion (the whole table from the spec; the box keys wait for the box rework).
    pub const ORB_COLOUR: f64 = 0.24;
    pub const ORB_SHAPE: f64 = 0.20;
    pub const ORB_MIN_HOLD: f64 = 0.12;
    pub const PILL_WIDTH: f64 = 0.22;
    pub const STEP_OUT: f64 = 0.14;
    pub const STEP_NEW: f64 = 0.20;
    pub const STEP_NEW_DELAY: f64 = 0.06;
    pub const SHIMMER_SWEEP: f64 = 0.90;
    pub const SHIMMER_EVERY: f64 = 1.6;
    pub const WORD_IN: f64 = 0.12;
    pub const WORD_STAGGER: f64 = 0.03;
    pub const SUB_OUT: f64 = 0.20;
    pub const CONFIRM_FADE: f64 = 0.16;
    pub const CONFIRM_EXIT: f64 = 0.14;
    pub const BOX_OPEN: f64 = 0.16;
    pub const BOX_CLOSE: f64 = 0.12;
    pub const CARET_GLOW: f64 = 1.1;
    pub const TOAST_IN: f64 = 0.22;
    pub const TOAST_SHIFT: f64 = 0.18;
    pub const TOAST_OUT: f64 = 0.16;
    pub const TOAST_STAY: f64 = 6.0;
    pub const RING_ATTACK: f64 = 0.08;
    pub const RING_RELEASE: f64 = 0.24;
    pub const RING_QUIET: f64 = 1.5;

    /// Every one-shot duration (the [100, 400] ms band applies to these).
    pub const ONE_SHOTS: [f64; 30] = [
        Self::REDUCED,
        Self::ARROW_IN,
        Self::ARROW_HEAD,
        Self::CIRCLE_IN,
        Self::HIGHLIGHT_IN,
        Self::UNDERLINE_IN,
        Self::SPOT_DIM_IN,
        Self::SPOT_RING_IN,
        Self::CALLOUT_IN,
        Self::LEADER_IN,
        Self::STEP_IN,
        Self::STEP_LABEL_IN,
        Self::INK_MAX,
        Self::LABEL_IN,
        Self::PATH_DOT_IN,
        Self::PATH_MAX,
        Self::EXIT_ARROW,
        Self::EXIT_SHORT,
        Self::EXIT_SPOT,
        Self::EXIT_LABEL,
        Self::FOLLOW_MOVE,
        Self::ORB_COLOUR,
        Self::ORB_SHAPE,
        Self::PILL_WIDTH,
        Self::STEP_OUT,
        Self::STEP_NEW,
        Self::WORD_IN,
        Self::SUB_OUT,
        Self::TOAST_IN,
        Self::TOAST_OUT,
    ];

    /// An entry's duration under reduce-motion: never longer than 120 ms.
    pub fn enter(d: f64, reduce: bool) -> f64 {
        if reduce { d.min(Self::REDUCED) } else { d }
    }
}

/// CSS-style cubic-bezier easing (x1, y1, x2, y2) at progress `k`.
pub fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, k: f64) -> f64 {
    let k = k.clamp(0.0, 1.0);
    if k <= 0.0 || k >= 1.0 {
        return k;
    }
    let bx = |t: f64| 3.0 * (1.0 - t).powi(2) * t * x1 + 3.0 * (1.0 - t) * t * t * x2 + t * t * t;
    let by = |t: f64| 3.0 * (1.0 - t).powi(2) * t * y1 + 3.0 * (1.0 - t) * t * t * y2 + t * t * t;
    // Bisection on x(t) = k (monotone for x1, x2 in 0..1).
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if bx(mid) < k { lo = mid } else { hi = mid }
    }
    by((lo + hi) / 2.0)
}

/// Enter: ease-out (0, 0, .2, 1).
pub fn ease_out(k: f64) -> f64 {
    bezier(0.0, 0.0, 0.2, 1.0, k)
}

/// Exit: ease-in (.4, 0, 1, 1).
pub fn ease_in(k: f64) -> f64 {
    bezier(0.4, 0.0, 1.0, 1.0, k)
}

/// State change: standard (.4, 0, .2, 1).
pub fn ease_std(k: f64) -> f64 {
    bezier(0.4, 0.0, 0.2, 1.0, k)
}

/// A damped spring from 0 to 1 (`response` s period, `damping` ratio < 1),
/// `t` seconds in. Confirm pill: 0.28 / 0.82; badge settle: 0.24 / 0.7.
pub fn spring(t: f64, response: f64, damping: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    let w = 2.0 * PI / response;
    let z = damping.clamp(0.05, 0.99);
    let wd = w * (1.0 - z * z).sqrt();
    1.0 - (-z * w * t).exp() * ((wd * t).cos() + z * w / wd * (wd * t).sin())
}

/// Whether a spring has settled (within 0.1% and slow).
pub fn spring_done(t: f64, response: f64, damping: f64) -> bool {
    t > 0.0 && (spring(t, response, damping) - 1.0).abs() < 0.001 && t > response
}

/// 0xRRGGBB to linear light (0..1 per channel) and back.
fn to_linear(c: u32) -> [f64; 3] {
    let ch = |s: u32| {
        let v = ((c >> s) & 0xFF) as f64 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    [ch(16), ch(8), ch(0)]
}

fn from_linear(l: [f64; 3]) -> u32 {
    let ch = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        let s = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (s * 255.0).round() as u32
    };
    (ch(l[0]) << 16) | (ch(l[1]) << 8) | ch(l[2])
}

/// Mix two 0xRRGGBB colours in linear light (`k` = 0: a, 1: b).
pub fn mix_linear(a: u32, b: u32, k: f64) -> u32 {
    let (la, lb) = (to_linear(a), to_linear(b));
    let k = k.clamp(0.0, 1.0);
    from_linear([0, 1, 2].map(|i| la[i] + (lb[i] - la[i]) * k))
}

/// A quiet, repeatable noise in -1..1 for seed `s` and index `i` (marker
/// jitter, the listening ring's shape).
pub fn noise(s: u32, i: u32) -> f64 {
    let mut x = s.wrapping_mul(0x9E37_79B9) ^ i.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    (x as f64 / u32::MAX as f64) * 2.0 - 1.0
}

/// The mic level for the listening ring: 80 ms attack, 240 ms release
/// (time-based, so the frame rate does not change it).
pub fn smooth_level(cur: f64, target: f64, dt: f64) -> f64 {
    let tau = if target > cur { Motion::RING_ATTACK } else { Motion::RING_RELEASE };
    let k = 1.0 - (-dt.max(0.0) / (tau / 3.0)).exp();
    cur + (target - cur) * k
}

/// The listening ring: tick `k` of 48, its length in DIP for `level`.
pub fn ring_tick(k: u32, level: f64, t: f64, reduce: bool) -> f64 {
    let slow = if reduce { 0.0 } else { t * 0.9 };
    let shape = 0.55 + 0.45 * (0.5 + 0.5 * ((k as f64) * 0.61 + slow).sin()) * (0.7 + 0.3 * noise(7, k).abs());
    3.0 + 11.0 * level.clamp(0.0, 1.0) * shape
}

/// The task pill's progress shimmer: the band's phase (0..1) while it
/// sweeps, None between sweeps (a sweep of 900 ms every 1.6 s).
pub fn pill_shimmer(t: f64, reduce: bool) -> Option<f64> {
    if reduce {
        return None;
    }
    let ph = t.rem_euclid(Motion::SHIMMER_EVERY);
    (ph < Motion::SHIMMER_SWEEP).then(|| ease_std(ph / Motion::SHIMMER_SWEEP))
}

/// "step 3 of 7" (or "3 of 7", "3/7") in a step text: (3, 7).
pub fn step_count(s: &str) -> Option<(u32, u32)> {
    let l = s.to_lowercase();
    let words: Vec<&str> = l.split(|c: char| c.is_whitespace() || c == '\u{00B7}' || c == ',').filter(|w| !w.is_empty()).collect();
    for w in words.windows(3) {
        if w[1] == "of"
            && let (Ok(a), Ok(b)) = (w[0].parse::<u32>(), w[2].trim_end_matches(['.', ')']).parse::<u32>())
            && a >= 1
            && a <= b
            && b <= 99
        {
            return Some((a, b));
        }
    }
    for w in &words {
        if let Some((a, b)) = w.split_once('/')
            && let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>())
            && a >= 1
            && a <= b
            && b <= 99
        {
            return Some((a, b));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
        ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
    }

    #[test]
    fn the_glide_arrives_before_the_click_on_a_long_move() {
        for ring_ms in [200, 300, 500] {
            let g = Glide::new((0.0, 0.0), (1800.0, 900.0), 0.0, ring_ms, false);
            let left = dist(g.pos(ring_ms as f64 / 1000.0), (1800.0, 900.0));
            assert!(left <= 1.0, "ring_ms {ring_ms}: {left} px left");
        }
    }

    #[test]
    fn the_glide_eases_in_and_out_without_overshoot() {
        let g = Glide::new((0.0, 0.0), (1000.0, 0.0), 0.0, 300, false);
        let mut last = 0.0;
        for i in 0..=100 {
            let x = g.pos(i as f64 * 0.004).0;
            assert!(x + 1e-9 >= last, "never runs backwards ({last} -> {x})");
            assert!(x <= 1000.0 + 1e-9, "no overshoot: {x}");
            last = x;
        }
        // Eases in: a slow start, then the middle is the fastest part.
        assert!(g.pos(0.016).0 < 20.0, "{}", g.pos(0.016).0);
        let (_, v_mid) = g.state(g.dur / 2.0);
        let (_, v_early) = g.state(g.dur / 8.0);
        assert!(v_mid.0 > v_early.0 * 2.0);
        // Short hops are calm but brief.
        assert!((glide_secs(40.0, 300) - 0.17).abs() < 0.01);
        assert!(glide_secs(5000.0, 2000) <= 0.42);
    }

    #[test]
    fn retarget_keeps_position_and_speed() {
        let mut g = Glide::new((0.0, 0.0), (500.0, 0.0), 0.0, 300, false);
        let (p, v) = g.state(0.08);
        g.retarget((0.0, 400.0), 0.08, false);
        let (p2, v2) = g.state(0.08);
        assert!(dist(p, p2) < 1e-6 && dist(v, v2) < 1e-6, "{v:?} {v2:?}");
        assert!(dist(g.pos(0.6), (0.0, 400.0)) < 1.0);
        g.snap(0.7);
        assert_eq!(g.pos(0.7), (0.0, 400.0));
        assert!(!g.moving(0.7));
    }

    #[test]
    fn reduced_motion_glide_is_a_120_ms_tween() {
        let g = Glide::new((0.0, 0.0), (300.0, 0.0), 1.0, 300, true);
        assert_eq!(g.pos(1.0), (0.0, 0.0));
        let mid = g.pos(1.06).0;
        assert!(mid > 150.0 && mid < 300.0, "ease-out: {mid}");
        assert_eq!(g.pos(1.12), (300.0, 0.0));
        assert!(!g.moving(1.2));
    }

    #[test]
    fn fades_ease_in_and_out_and_reverse_smoothly() {
        let mut f = Fade::new(0.2, 0.16);
        assert_eq!(f.level(0.0), 0.0);
        assert!(!f.visible(0.0));
        f.set(true, 0.0, false);
        assert!(f.level(0.1) > 0.5 && f.level(0.1) < 1.0);
        assert!((f.level(0.2) - 1.0).abs() < 1e-9);
        assert!(!f.animating(0.3));
        f.set(false, 1.0, false);
        assert!(f.visible(1.05) && f.level(1.05) < 1.0);
        assert!(f.level(1.1601).abs() < 1e-9);
        // Reversal mid-way starts from the current level.
        f.set(true, 2.0, false);
        let l = f.level(2.1);
        f.set(false, 2.1, false);
        assert!((f.level(2.1) - l).abs() < 1e-9);
    }

    #[test]
    fn reduced_motion_fades_are_instant() {
        let mut f = Fade::new(0.2, 0.16);
        f.set(true, 5.0, true);
        assert_eq!(f.level(5.0), 1.0);
        assert!(!f.animating(5.0));
        f.set(false, 6.0, true);
        assert_eq!(f.level(6.0), 0.0);
        assert!(!f.visible(6.0));
    }

    #[test]
    fn ripple_squish_and_loops() {
        let (s, o) = ripple(0.0).unwrap();
        assert!((s - 0.4).abs() < 1e-9 && (o - 0.55).abs() < 1e-9);
        let (s, o) = ripple(0.349).unwrap();
        assert!(s > 1.55 && o < 0.01);
        assert!(ripple(0.36).is_none() && ripple(-0.1).is_none());
        assert!((squish(0.07, false) - 0.92).abs() < 1e-6);
        assert_eq!(squish(0.3, false), 1.0);
        assert_eq!(squish(0.07, true), 1.0);
        assert!((glow_strength(0.8, false) - 1.0).abs() < 1e-9);
        assert_eq!(glow_strength(0.8, true), glow_strength(0.0, true));
    }

    #[test]
    fn the_tip_snaps_to_the_pixel_grid() {
        assert_eq!(snap_tip(10.2, 1.0), 10.5);
        assert_eq!(snap_tip(10.9, 1.0), 10.5);
        assert_eq!(snap_tip(10.6, 2.0), 11.0);
        assert_eq!(snap_tip(10.1, 1.5), 9.75);
        for (px, sc) in [(3.3, 1.0), (7.7, 1.25), (5.0, 1.5), (9.9, 2.0)] {
            assert!((snap_tip(px, sc) - px).abs() <= 0.5 + 1e-9);
        }
    }

    #[test]
    fn the_label_flips_near_screen_edges() {
        let b = (0.0, 0.0, 1920.0, 1080.0);
        // Under the body (which reaches 22.8 DIP below the corner), centred on it.
        let ((x, y), above) = label_place((500.0, 400.0), (120.0, 22.0), b);
        assert!(!above && y >= 423.0 && (x + 60.0 - 513.0).abs() < 1e-9);
        // Near the right edge it slides left and stays on screen.
        let ((x, _), _) = label_place((1880.0, 400.0), (120.0, 22.0), b);
        assert!(x + 120.0 <= 1912.0);
        // Near the bottom it goes above the corner.
        let ((_, y), above) = label_place((500.0, 1070.0), (120.0, 22.0), b);
        assert!(above && y + 22.0 < 1070.0);
        // A label wider than the room left still stays on screen.
        let ((x, _), _) = label_place((10.0, 10.0), (3000.0, 22.0), b);
        assert!(x >= 8.0);
    }

    #[test]
    fn the_orb_has_a_distinct_pose_per_state() {
        let idle = orb_pose(OrbState::Idle, 3.0, 0.0, 0.0, false);
        assert!(idle.arc.is_none() && idle.ripples.is_empty());
        let think = orb_pose(OrbState::Thinking, 3.0, 0.0, 0.0, false);
        assert!(think.arc.is_some());
        let speak = orb_pose(OrbState::Speaking, 3.0, 0.0, 0.0, false);
        assert_eq!(speak.ripples.len(), 2);
        assert!(speak.ripples.iter().all(|r| r.0 > 1.0 && r.1 >= 0.0));
        // Listening breathes with the mic.
        let quiet = orb_pose(OrbState::Listening, 3.0, 0.0, 0.0, false).scale;
        let loud = orb_pose(OrbState::Listening, 3.0, 0.0, 1.0, false).scale;
        assert!(loud > quiet + 0.1, "{quiet} {loud}");
        // Error shakes once, then rests.
        assert!(orb_pose(OrbState::Error, 0.05, 0.0, 0.0, false).shake.abs() > 0.01);
        assert!(orb_pose(OrbState::Error, 2.0, 0.0, 0.0, false).shake.abs() < 1e-3);
        // Blobs stay inside the body.
        for st in [OrbState::Idle, OrbState::Thinking, OrbState::Working] {
            for t in [0.0, 1.3, 7.7] {
                for (x, y) in orb_pose(st, t, 0.0, 0.0, false).blobs {
                    assert!((x * x + y * y).sqrt() <= 0.55);
                }
            }
        }
        // Each state has its own palette or motion.
        for w in [false, true] {
            assert_ne!(OrbState::Error.palette(w), OrbState::Working.palette(w));
            assert_ne!(OrbState::Waiting.palette(w), OrbState::Working.palette(w));
        }
    }

    #[test]
    fn the_orb_is_still_with_reduced_motion() {
        let a = orb_pose(OrbState::Working, 1.0, 0.0, 0.0, true);
        let b = orb_pose(OrbState::Working, 2.7, 0.0, 0.0, true);
        assert_eq!(a, b);
        assert!(!orb_moves(OrbState::Working, true));
        assert!(orb_moves(OrbState::Listening, true));
        assert!(orb_pose(OrbState::Thinking, 1.0, 0.0, 0.0, true).arc.is_some());
        assert!(orb_pose(OrbState::Speaking, 1.0, 0.0, 0.0, true).ripples.is_empty());
    }

    #[test]
    fn subtitles_stay_long_enough_to_read() {
        assert!((subtitle_secs("") - 3.5).abs() < 1e-9);
        assert!(subtitle_secs(&"x".repeat(100)) > 7.5);
        assert_eq!(subtitle_secs(&"x".repeat(1000)), 12.0);
        assert!((shimmer(0.55, false) - 0.5).abs() < 1e-9);
        assert_eq!(shimmer(0.1, true), 0.5);
    }

    #[test]
    fn colour_states() {
        assert_eq!(tone(false, None, 0.0), Tone::Working);
        assert_eq!(tone(true, Some((Tone::Done, 0.0)), 0.1), Tone::Waiting);
        assert_eq!(tone(false, Some((Tone::Done, 0.0)), 0.5), Tone::Done);
        assert_eq!(tone(false, Some((Tone::Error, 0.0)), 2.0), Tone::Working);
        assert_eq!(Tone::Working.gradient(true)[1], 0xFF6A3D);
        assert_eq!(Tone::Working.gradient(false)[1], blue::MID);
    }

    #[test]
    fn pointer_accents_have_3_to_1_on_light_and_dark() {
        for warm in [false, true] {
            for t in [Tone::Working, Tone::Waiting, Tone::Error, Tone::Done] {
                let a = t.accent(warm);
                for bg in [0xFFFFFF, 0xF3F3F3, 0x1C1C1C, 0x000000] {
                    let c = contrast(a, bg);
                    assert!(c >= 3.0, "{t:?} warm={warm} on {bg:06X}: {c:.2}");
                }
            }
        }
        // Every stop of the blue drop keeps 3:1 on white and near-black.
        for (stop, _) in Tone::Working.body(false) {
            for bg in [0xFFFFFF, 0x1C1C1C, 0x000000] {
                let c = contrast(stop, bg);
                assert!(c >= 3.0, "blue stop {stop:06X} on {bg:06X}: {c:.2}");
            }
        }
        assert_eq!(Tone::Done.body(false), Tone::Working.body(false));
        // The label: near-white text on the dark pill, over white (worst case).
        let pill = over(0x121418, 0.82, 0xFFFFFF);
        assert!(contrast(0xF4F5F7, pill) >= 4.5, "{:.2}", contrast(0xF4F5F7, pill));
        assert_eq!(label_cut("Click File"), "Click File");
        let long = label_cut("Open the quarterly management accounts pack");
        assert_eq!(long.chars().count(), LABEL_MAX);
        assert!(long.ends_with('\u{2026}'));
        assert_eq!(label_cut("\u{0DC3}".repeat(40).as_str()).chars().count(), LABEL_MAX);
    }

    #[test]
    fn labels_say_what_happens_and_dry_run_says_would() {
        assert_eq!(label_text("Click File", false), "Click File");
        assert_eq!(label_text("Click File", true), "Would click File");
        assert_eq!(label_text("", false), "Updraft");
        assert_eq!(label_text("  ", true), "Would click");
    }

    #[test]
    fn text_contrast_is_at_least_4_5_to_1() {
        // Glass panel: #0F1115 at 86% over white (worst case) and black.
        for bg in [0xFFFFFF, 0x000000] {
            let glass = over(0x0F1115, 0.86, bg);
            assert!(contrast(0xF3F4F7, glass) >= 4.5, "primary text on glass");
            assert!(contrast(0xA4A9B5, glass) >= 4.5, "muted text on glass over {bg:06X}");
        }
        // White label text on every label pill (92% over white, the worst case).
        for w in [false, true] {
            for t in [Tone::Working, Tone::Waiting, Tone::Error, Tone::Done] {
                let pill = over(t.label(w), 0.92, 0xFFFFFF);
                assert!(contrast(0xFFFFFF, pill) >= 4.5, "{t:?} warm={w}: {:.2}", contrast(0xFFFFFF, pill));
            }
            for (h, pr) in [(false, false), (true, false), (false, true)] {
                let (top, bottom) = yes_colors(w, h, pr);
                // Warm's hover top (Freefall-era #D24C14) is 4.4; blue keeps 4.5 throughout.
                assert!(contrast(0xFFFFFF, bottom) >= 4.5 && (w || contrast(0xFFFFFF, top) >= 4.5), "yes warm={w}");
            }
            // Heads-up colours on dark glass over white (worst case).
            let glass = over(0x0F1115, 0.86, 0xFFFFFF);
            assert!(contrast(hold(w), glass) >= 4.5 && contrast(hold_text(w), glass) >= 4.5);
        }
        // The box: text and placeholder on its surface.
        assert!(contrast(0xF3F4F7, 0x17191F) >= 4.5);
        assert!(contrast(0x8C919C, 0x17191F) >= 4.5);
        // The Yes button (filled with the working label colour).
        assert!(contrast(0xFFFFFF, Tone::Working.label(false)) >= 4.5);
        // Done's teal ring and dot keep 3:1 on white and near-black.
        for bg in [0xFFFFFF, 0x1C1C1C, 0x000000] {
            assert!(contrast(landed(false), bg) >= 3.0);
        }
    }

    #[test]
    fn drop_motion_settles_on_the_hotspot() {
        // Shake and burst end; the lean and growth are zero at both ends of a glide.
        assert_eq!(shake(0.4, false), 0.0);
        assert_eq!(shake(0.1, true), 0.0);
        assert!(shake(0.04, false).abs() > 1.0);
        assert!(burst(BURST_S, false).is_none() && burst(0.1, true).is_none());
        assert_eq!(fly_pose((900.0, 300.0), 0.0), (0.0, 1.0));
        let (tilt, s) = fly_pose((900.0, 300.0), 1.0);
        assert!(tilt.abs() < 1e-9 && (s - 1.0).abs() < 1e-9);
        let (tilt, s) = fly_pose((900.0, 300.0), 0.5);
        assert!(tilt.abs() <= 40.0 && (s - 1.12).abs() < 1e-9);
        // The trail: short, evenly spaced, gone on landing and with reduced motion.
        let g = Glide::new((0.0, 0.0), (1800.0, 900.0), 0.0, 300, false);
        let tr = g.trail(0.15, 1.0);
        assert!(!tr.is_empty() && tr.len() <= TRAIL_N);
        let far = tr.last().copied().unwrap_or_default();
        let now = g.pos(0.15);
        assert!(((far.0 - now.0).powi(2) + (far.1 - now.1).powi(2)).sqrt() <= (TRAIL_GAP + 8.0) * TRAIL_N as f64);
        assert!(g.trail(5.0, 1.0).is_empty());
        assert!(Glide::new((0.0, 0.0), (900.0, 0.0), 0.0, 300, true).trail(0.05, 1.0).is_empty());
        let (d0, a0) = trail_dot(0, TRAIL_N);
        let (d1, a1) = trail_dot(TRAIL_N - 1, TRAIL_N);
        assert!(d0 > d1 && a0 > a1 && a0 <= 0.35);
    }

    #[test]
    fn motion_stays_in_the_band_and_reduce_motion_maps_to_120_ms() {
        for d in Motion::ONE_SHOTS {
            assert!((0.1..=0.4).contains(&d), "{d} s is outside 100-400 ms");
            assert!(Motion::enter(d, true) <= 0.12);
            assert_eq!(Motion::enter(d, false), d);
        }
        // Easing: ends fixed, ease-out ahead of ease-in at the middle.
        for f in [ease_out, ease_in, ease_std] {
            assert!(f(0.0).abs() < 1e-9 && (f(1.0) - 1.0).abs() < 1e-9);
        }
        assert!(ease_out(0.5) > 0.5 && ease_in(0.5) < 0.5);
        // The confirm spring: at most 2% overshoot and settled within 0.5 s.
        let peak = (1..400).map(|i| spring(i as f64 / 1000.0, 0.28, 0.82)).fold(0.0, f64::max);
        assert!(peak <= 1.02, "{peak}");
        assert!(spring_done(0.5, 0.28, 0.82));
        assert_eq!(spring(0.0, 0.28, 0.82), 0.0);
    }

    #[test]
    fn colour_mixes_in_linear_light_and_noise_is_stable() {
        assert_eq!(mix_linear(0x000000, 0xFFFFFF, 0.0), 0x000000);
        assert_eq!(mix_linear(0x000000, 0xFFFFFF, 1.0), 0xFFFFFF);
        // Linear light: the middle of black and white is lighter than 0x80.
        assert!((mix_linear(0x000000, 0xFFFFFF, 0.5) & 0xFF) > 0xB0);
        assert_eq!(noise(3, 9), noise(3, 9));
        assert!((-1.0..=1.0).contains(&noise(1, 2)));
        // The mic level: up fast, down slow.
        let up = smooth_level(0.0, 1.0, 0.08);
        let down = 1.0 - smooth_level(1.0, 0.0, 0.08);
        assert!(up > 0.9 && down < 0.7, "{up} {down}");
        assert!(ring_tick(0, 0.0, 0.0, false) == 3.0 && ring_tick(0, 1.0, 0.0, false) <= 14.0);
        assert_eq!(step_count("Sales report \u{00B7} 3 of 7"), Some((3, 7)));
        assert_eq!(step_count("step 2/5"), Some((2, 5)));
        assert_eq!(step_count("Pressing 7"), None);
        assert!(pill_shimmer(0.3, true).is_none() && pill_shimmer(1.2, false).is_none() && pill_shimmer(0.3, false).is_some());
    }
}
