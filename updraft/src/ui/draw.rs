//! The drawing toolkit's model, pure: the marks on screen (caps, time to
//! live, enter and exit, clear), following their windows (window deltas,
//! the re-resolve schedule, the hide rules) and every shape's geometry in
//! DIPs (arrow curve and head, ellipse sweep, callout placement, badge
//! rotation, Catmull-Rom ink, Ramer-Douglas-Peucker, marker jitter, the
//! dotted path). `overlay` owns one `Marks` on the UI thread and `render`
//! draws the `Geom`s; nothing here touches a window, a clock or a lock.

use crate::drawline::{Anchor, Clear, DrawNote, Kind, Shape, Style};

use super::anim::{self, Motion};

pub type P = (f64, f64);

/// A rectangle in DIPs.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> R {
        R { x, y, w, h }
    }
    pub fn r(&self) -> f64 {
        self.x + self.w
    }
    pub fn b(&self) -> f64 {
        self.y + self.h
    }
    pub fn c(&self) -> P {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn inflate(&self, d: f64) -> R {
        R::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn contains(&self, p: P) -> bool {
        p.0 >= self.x && p.0 <= self.r() && p.1 >= self.y && p.1 <= self.b()
    }
    pub fn overlaps(&self, o: &R) -> bool {
        self.x < o.r() && o.x < self.r() && self.y < o.b() && o.y < self.b()
    }
    pub fn inside(&self, o: &R) -> bool {
        self.x >= o.x - 0.01 && self.y >= o.y - 0.01 && self.r() <= o.r() + 0.01 && self.b() <= o.b() + 0.01
    }
    pub fn union(&self, o: &R) -> R {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        R::new(x, y, self.r().max(o.r()) - x, self.b().max(o.b()) - y)
    }
    /// The nearest point of this rect (edge or inside) to `p`.
    pub fn clamp(&self, p: P) -> P {
        (p.0.clamp(self.x, self.r()), p.1.clamp(self.y, self.b()))
    }
}

fn dist(a: P, b: P) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn norm(v: P) -> P {
    let l = (v.0 * v.0 + v.1 * v.1).sqrt();
    if l < 1e-9 { (1.0, 0.0) } else { (v.0 / l, v.1 / l) }
}

// ------------------------------------------------------------------ sizes and caps

/// Fixed boxes (DIP) for shapes that need one when the target has no rect.
pub fn fallback_box(kind: Kind) -> (f64, f64) {
    match kind {
        Kind::Circle => (56.0, 32.0),
        Kind::Highlight => (120.0, 36.0),
        Kind::Underline => (80.0, 0.0),
        Kind::Spotlight => (160.0, 56.0),
        _ => (0.0, 0.0),
    }
}

/// How many of a kind may show at once.
pub fn cap(kind: Kind) -> usize {
    match kind {
        Kind::Arrow | Kind::Circle | Kind::Underline => 4,
        Kind::Highlight | Kind::Ink => 3,
        Kind::Spotlight | Kind::Path => 1,
        Kind::Callout => 2,
        Kind::Step => 9,
        Kind::Label => 6,
        Kind::Card => crate::cards::MAX,
    }
}

/// At most this many marks in all.
pub const MAX_MARKS: usize = 16;

/// Bottom to top on the `marks` layer (the spotlight's dim has its own layer).
pub fn z(kind: Kind) -> u8 {
    match kind {
        Kind::Spotlight => 0,
        Kind::Highlight => 1,
        Kind::Circle | Kind::Underline => 2,
        Kind::Ink => 3,
        Kind::Arrow | Kind::Path => 4,
        Kind::Step => 5,
        Kind::Label | Kind::Callout => 6,
        Kind::Card => 7,
    }
}

/// The default time to live (seconds).
pub fn default_ttl(shape: &Shape, guide: bool) -> f64 {
    match shape {
        Shape::Spotlight { .. } => 60.0,
        Shape::Card { .. } => f64::from(crate::cards::TTL),
        Shape::Callout { body, .. } => {
            if body.is_empty() {
                30.0
            } else {
                45.0
            }
        }
        // Guide: until clear or the task ends.
        Shape::Step { .. } | Shape::Path { .. } if guide => 3600.0,
        Shape::Step { .. } | Shape::Path { .. } => 60.0,
        _ => 30.0,
    }
}

/// How long a mark takes to come in (seconds, before reduce-motion).
pub fn enter_secs(m: &Mark) -> f64 {
    let marker = if m.style == Style::Marker { Motion::MARKER_SLOW } else { 1.0 };
    let d = match &m.shape {
        Shape::Arrow { .. } => Motion::ARROW_IN * 0.85 + Motion::ARROW_HEAD,
        Shape::Circle { .. } => Motion::CIRCLE_IN * marker,
        Shape::Highlight { .. } => Motion::HIGHLIGHT_IN,
        Shape::Underline { .. } => Motion::UNDERLINE_IN * marker,
        Shape::Spotlight { .. } => Motion::SPOT_RING_DELAY + Motion::SPOT_RING_IN,
        Shape::Callout { .. } | Shape::Card { .. } => Motion::CALLOUT_IN,
        Shape::Step { .. } => Motion::STEP_IN + 0.24,
        Shape::Ink { .. } | Shape::InkLoop { .. } => Motion::INK_MAX,
        Shape::Label { .. } => Motion::LABEL_IN,
        Shape::Path { .. } => Motion::PATH_MAX,
    };
    d.min(0.5)
}

pub fn exit_secs(kind: Kind) -> f64 {
    match kind {
        Kind::Arrow | Kind::Circle | Kind::Ink => Motion::EXIT_ARROW,
        Kind::Spotlight => Motion::EXIT_SPOT,
        Kind::Label => Motion::EXIT_LABEL,
        _ => Motion::EXIT_SHORT,
    }
}

// ------------------------------------------------------------------ the marks

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Upcoming,
    Current,
    Done,
}

/// One mark on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub id: u32,
    pub shape: Shape,
    pub style: Style,
    pub guide: bool,
    /// Overlay seconds.
    pub born: f64,
    /// When it starts to leave by itself.
    pub until: f64,
    /// Leaving since (its exit runs from here).
    pub exit: Option<f64>,
    /// Hidden (element gone) since; a Guide step waits 10 s for it to come back.
    pub hidden: Option<f64>,
    /// Another window covers its anchor: drawn at 25%.
    pub covered: bool,
    /// Re-resolves in a row that did not find the element.
    pub miss: u8,
    /// A re-resolve moved it: the old anchor rect and when.
    pub moved: Option<([f64; 4], f64)>,
}

impl Mark {
    pub fn kind(&self) -> Kind {
        self.shape.kind()
    }

    /// Enter progress (0..1, linear) at `now`.
    pub fn enter_k(&self, now: f64, reduce: bool) -> f64 {
        anim::progress(now - self.born, Motion::enter(enter_secs(self), reduce))
    }

    /// Whole-mark opacity at `now`: the exit fade, hidden and covered.
    pub fn alpha(&self, now: f64, reduce: bool) -> f64 {
        if self.hidden.is_some() {
            return 0.0;
        }
        let mut a = 1.0;
        if let Some(t) = self.exit {
            let d = if reduce { Motion::REDUCED } else { exit_secs(self.kind()) };
            a = 1.0 - anim::ease_in(anim::progress(now - t, d));
        }
        if reduce {
            // Reduce-motion: the entry is a 120 ms fade.
            a *= self.enter_k(now, true);
        }
        if self.covered { a * 0.25 } else { a }
    }

    /// The move after a re-resolve: 0..1 (1 = at the new place).
    pub fn move_k(&self, now: f64, reduce: bool) -> f64 {
        match self.moved {
            Some((_, at)) if !reduce => anim::ease_std(anim::progress(now - at, Motion::FOLLOW_MOVE)),
            _ => 1.0,
        }
    }

    /// Its anchor rect now (screen px), tweened after a re-resolve.
    pub fn anchor_rect(&self, now: f64, reduce: bool) -> Option<[f64; 4]> {
        let a = self.shape.anchor()?;
        let k = self.move_k(now, reduce);
        Some(match self.moved {
            Some((old, _)) if k < 1.0 => [0, 1, 2, 3].map(|i| old[i] + (a.rect[i] - old[i]) * k),
            _ => a.rect,
        })
    }
}

/// Every mark on screen, in the order they came.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    pub list: Vec<Mark>,
    next_step: u32,
}

impl Marks {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn live(&self) -> impl Iterator<Item = &Mark> {
        self.list.iter().filter(|m| m.exit.is_none())
    }

    /// The step badge numbers shown now, and the current one.
    pub fn steps(&self) -> Vec<(u32, StepState)> {
        let cur = self.current_step();
        let mut v: Vec<u32> = self
            .live()
            .filter_map(|m| match &m.shape {
                Shape::Step { n, .. } => Some(*n),
                _ => None,
            })
            .collect();
        v.sort_unstable();
        v.into_iter()
            .map(|n| {
                let s = match cur {
                    Some(c) if n < c => StepState::Done,
                    Some(c) if n == c => StepState::Current,
                    _ => StepState::Upcoming,
                };
                (n, s)
            })
            .collect()
    }

    /// The current step: the newest badge drawn (or moved).
    pub fn current_step(&self) -> Option<u32> {
        self.live()
            .filter_map(|m| match &m.shape {
                Shape::Step { n, .. } => Some((m.born.max(m.moved.map_or(0.0, |(_, t)| t)), *n)),
                _ => None,
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, n)| n)
    }

    /// Add a mark. `mon` is the target's monitor (screen px x y w h): a
    /// circle or highlight on a rect larger than 70% of it becomes a step
    /// badge on its top-left. Returns the id it shows under.
    pub fn add(&mut self, note: DrawNote, now: f64, mon: [f64; 4]) -> u32 {
        let DrawNote { id, mut shape, style, ttl, guide } = note;
        // Too big to circle: a step badge instead.
        if let Shape::Circle { at, text } | Shape::Highlight { at, text } = &shape
            && (at.rect[2] > 0.7 * mon[2] || at.rect[3] > 0.7 * mon[3])
        {
            let mut a = at.clone();
            a.rect = [at.rect[0], at.rect[1], 0.0, 0.0];
            shape = Shape::Step { at: a, n: 0, label: text.clone() };
        }
        // `point` and badges without a number: the next one.
        if let Shape::Step { n, .. } = &mut shape {
            if *n == 0 {
                let top = self
                    .live()
                    .filter_map(|m| match &m.shape {
                        Shape::Step { n, .. } => Some(*n),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0);
                *n = top.max(self.next_step) + 1;
            }
            self.next_step = (*n).max(self.next_step);
        }
        let ttl = ttl.map_or_else(|| default_ttl(&shape, guide), f64::from);
        // A badge with a number already shown moves; so does the one spotlight.
        let same = self.list.iter_mut().find(|m| {
            m.exit.is_none()
                && match (&m.shape, &shape) {
                    (Shape::Step { n: a, .. }, Shape::Step { n: b, .. }) => a == b,
                    (Shape::Spotlight { .. }, Shape::Spotlight { .. }) => true,
                    (Shape::Path { .. }, Shape::Path { .. }) => true,
                    _ => false,
                }
        });
        if let Some(m) = same {
            let old = m.shape.anchor().map(|a| a.rect);
            m.shape = shape;
            m.style = style;
            m.until = now + ttl;
            m.hidden = None;
            m.miss = 0;
            if let (Some(old), Some(new)) = (old, m.shape.anchor().map(|a| a.rect))
                && old != new
            {
                m.moved = Some((old, now));
            }
            return m.id;
        }
        let kind = shape.kind();
        // Per-kind cap, then the total: the oldest leaves (with its exit).
        let of_kind: Vec<usize> = (0..self.list.len())
            .filter(|&i| self.list[i].exit.is_none() && self.list[i].kind() == kind)
            .collect();
        if of_kind.len() >= cap(kind) {
            self.list[of_kind[0]].exit = Some(now);
        }
        let live: Vec<usize> = (0..self.list.len()).filter(|&i| self.list[i].exit.is_none()).collect();
        if live.len() >= MAX_MARKS {
            self.list[live[0]].exit = Some(now);
        }
        self.list.push(Mark {
            id,
            shape,
            style,
            guide,
            born: now,
            until: now + ttl,
            exit: None,
            hidden: None,
            covered: false,
            miss: 0,
            moved: None,
        });
        id
    }

    /// `clear`, `clear N`, `clear arrows`. All: exits staggered 20 ms,
    /// all gone within 300 ms. Returns how many leave.
    pub fn clear(&mut self, c: &Clear, now: f64) -> usize {
        let pick: Vec<usize> = match c {
            Clear::All => (0..self.list.len()).filter(|&i| self.list[i].exit.is_none()).collect(),
            Clear::Kind(k) => (0..self.list.len())
                .filter(|&i| self.list[i].exit.is_none() && self.list[i].kind() == *k)
                .collect(),
            Clear::One(n) => {
                let step = self.list.iter().position(|m| m.exit.is_none() && matches!(&m.shape, Shape::Step { n: s, .. } if s == n));
                let by_id = || self.list.iter().position(|m| m.exit.is_none() && m.id == *n);
                step.or_else(by_id).into_iter().collect()
            }
            Clear::Id(n) => self.list.iter().position(|m| m.exit.is_none() && m.id == *n).into_iter().collect(),
        };
        for (j, &i) in pick.iter().enumerate() {
            let k = self.list[i].kind();
            let latest = (Motion::CLEAR_MAX - exit_secs(k)).max(0.0);
            self.list[i].exit = Some(now + (j as f64 * Motion::CLEAR_STAGGER).min(latest));
        }
        if matches!(c, Clear::All) {
            self.next_step = 0;
        }
        pick.len()
    }

    /// The task ended: every mark leaves within `secs` (Drive 2 s, Guide 60 s).
    pub fn expire_within(&mut self, secs: f64, now: f64) {
        // Answer cards outlive the task (they are its answer): 60 s or Esc.
        for m in self.list.iter_mut().filter(|m| m.exit.is_none() && m.kind() != Kind::Card) {
            m.until = m.until.min(now + secs);
        }
    }

    /// Time passes: ttl starts exits, finished exits and long-hidden marks
    /// go. True when something was removed or started leaving.
    pub fn tick(&mut self, now: f64, reduce: bool) -> bool {
        let mut changed = false;
        for m in self.list.iter_mut() {
            if m.exit.is_none() && now >= m.until {
                m.exit = Some(now);
                changed = true;
            }
        }
        let before = self.list.len();
        self.list.retain(|m| {
            let exit_done = m
                .exit
                .is_some_and(|t| now - t >= if reduce { Motion::REDUCED } else { exit_secs(m.kind()) });
            let hidden_done = m.hidden.is_some_and(|t| now - t >= 10.0);
            !(exit_done || hidden_done)
        });
        if self.list.is_empty() {
            self.next_step = 0;
        }
        changed || self.list.len() != before
    }

    /// Anything moving now (enter, exit, a follow move)?
    pub fn animating(&self, now: f64, reduce: bool) -> bool {
        self.list.iter().any(|m| {
            m.enter_k(now, reduce) < 1.0
                || m.exit.is_some()
                || m.moved.is_some_and(|(_, t)| !reduce && now - t < Motion::FOLLOW_MOVE)
        })
    }

    /// The windows the marks are pinned to.
    pub fn windows(&self) -> Vec<isize> {
        let mut v: Vec<isize> = self
            .list
            .iter()
            .flat_map(|m| {
                let mut s = m.shape.clone();
                s.anchors_mut().into_iter().map(|a| a.hwnd).collect::<Vec<_>>()
            })
            .filter(|h| *h != 0)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// A window's rect now (screen px): every anchor on it moves by the
    /// delta (no UIA). Returns (moved, resized).
    pub fn window_at(&mut self, hwnd: isize, win: [f64; 4]) -> (bool, bool) {
        let (mut moved, mut resized) = (false, false);
        for m in self.list.iter_mut() {
            let mut ink_shift = None;
            for a in m.shape.anchors_mut() {
                if a.hwnd != hwnd || a.win == win {
                    continue;
                }
                let (dx, dy) = (win[0] - a.win[0], win[1] - a.win[1]);
                if a.win[2] != win[2] || a.win[3] != win[3] {
                    resized = true;
                }
                if dx != 0.0 || dy != 0.0 {
                    a.rect[0] += dx;
                    a.rect[1] += dy;
                    moved = true;
                    ink_shift = Some((dx, dy));
                }
                a.win = win;
            }
            if let (Shape::Ink { points, .. }, Some((dx, dy))) = (&mut m.shape, ink_shift) {
                for p in points.iter_mut() {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            if let (Some((old, _)), Some((dx, dy))) = (m.moved.as_mut(), ink_shift) {
                old[0] += dx;
                old[1] += dy;
            }
        }
        (moved, resized)
    }

    /// The window is minimized, cloaked or gone: its marks leave (a Guide
    /// step waits hidden for 10 s in case it comes back).
    pub fn window_gone(&mut self, hwnd: isize, now: f64) {
        for m in self.list.iter_mut().filter(|m| m.exit.is_none()) {
            if m.shape.anchor().is_some_and(|a| a.hwnd == hwnd) {
                if m.guide && m.kind() == Kind::Step {
                    m.hidden.get_or_insert(now);
                } else {
                    m.exit = Some(now);
                }
            }
        }
    }

    /// It is back (restored): hidden Guide steps show again.
    pub fn window_back(&mut self, hwnd: isize) {
        for m in self.list.iter_mut() {
            if m.shape.anchor().is_some_and(|a| a.hwnd == hwnd) {
                m.hidden = None;
            }
        }
    }

    /// The element marks that a re-resolve should look for: (id, hwnd, selector).
    pub fn to_resolve(&self) -> Vec<(u32, isize, (String, String, String))> {
        self.live()
            .filter_map(|m| {
                let a = m.shape.anchor()?;
                Some((m.id, a.hwnd, a.sel.clone()?))
            })
            .collect()
    }

    /// A re-resolve answered: Some(rect) moves the mark there (animated),
    /// None counts a miss; two in a row hide it.
    pub fn resolved(&mut self, id: u32, rect: Option<[f64; 4]>, now: f64) {
        let Some(m) = self.list.iter_mut().find(|m| m.id == id && m.exit.is_none()) else {
            return;
        };
        match rect {
            Some(r) => {
                m.miss = 0;
                m.hidden = None;
                let Some(a) = m.shape.anchors_mut().into_iter().next() else { return };
                if a.rect != r {
                    let old = a.rect;
                    a.rect = r;
                    m.moved = Some((old, now));
                }
            }
            None => {
                m.miss = m.miss.saturating_add(1);
                if m.miss >= 2 {
                    if m.guide && m.kind() == Kind::Step {
                        m.hidden.get_or_insert(now);
                    } else {
                        m.exit = Some(now);
                    }
                }
            }
        }
    }

    /// Marks in draw order (bottom to top), leaving ones included.
    pub fn in_z_order(&self) -> Vec<&Mark> {
        let mut v: Vec<&Mark> = self.list.iter().collect();
        v.sort_by_key(|m| z(m.kind()));
        v
    }

    /// The one spotlight, if any.
    pub fn spotlight(&self) -> Option<&Mark> {
        self.list.iter().rev().find(|m| m.kind() == Kind::Spotlight)
    }
}

/// When to re-find a window's elements through UIA: on a resize, and in
/// any case at most every 500 ms.
pub fn due_reresolve(last: Option<f64>, now: f64, resized: bool) -> bool {
    resized || last.is_none_or(|t| now - t >= 0.5)
}

// ------------------------------------------------------------------ geometry (DIP)

/// The target box in DIPs: the element rect (at least 8 DIP each way), or
/// the fixed box for the shape centred on a bare point.
pub fn target_box(a: &Anchor, rect_px: [f64; 4], kind: Kind, scale: f64) -> R {
    let s = scale.max(0.5);
    let (x, y, w, h) = (rect_px[0] / s, rect_px[1] / s, rect_px[2] / s, rect_px[3] / s);
    if a.boxed() {
        let (w2, h2) = (w.max(8.0), h.max(8.0));
        return R::new(x - (w2 - w) / 2.0, y - (h2 - h) / 2.0, w2, h2);
    }
    let (bw, bh) = fallback_box(kind);
    if kind == Kind::Underline {
        return R::new(x - bw / 2.0, y + 4.0, bw, 0.0);
    }
    R::new(x - bw / 2.0, y - bh / 2.0, bw, bh)
}

/// A quadratic bezier sampled into `n + 1` points.
fn quad(p0: P, c: P, p1: P, n: usize) -> Vec<P> {
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            (u * u * p0.0 + 2.0 * u * t * c.0 + t * t * p1.0, u * u * p0.1 + 2.0 * u * t * c.1 + t * t * p1.1)
        })
        .collect()
}

/// An arrow: the curve (stopping under the head), the tip and the head's direction.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrowGeom {
    pub pts: Vec<P>,
    pub tip: P,
    pub dir: P,
    pub start: P,
}

/// Where an arrow starts when only its target is given: 110 DIP out on
/// the side of the target with the most room on the monitor.
pub fn arrow_start(to: R, bounds: R) -> P {
    let rooms = [
        (to.x - bounds.x, (-1.0, 0.0)),
        (bounds.r() - to.r(), (1.0, 0.0)),
        (to.y - bounds.y, (0.0, -1.0)),
        (bounds.b() - to.b(), (0.0, 1.0)),
    ];
    let (_, d) = rooms.iter().copied().fold((f64::MIN, (0.0, 1.0)), |a, b| if b.0 > a.0 { b } else { a });
    let (cx, cy) = to.c();
    let edge = (cx + d.0 * to.w / 2.0, cy + d.1 * to.h / 2.0);
    // A little sideways too, so the default arrow comes in at an angle.
    (edge.0 + d.0 * 110.0 + d.1 * 46.0, edge.1 + d.1 * 110.0 + d.0 * 46.0)
}

/// Head size (DIP): 12 long, 13 wide.
pub const HEAD_LEN: f64 = 12.0;
pub const HEAD_W: f64 = 13.0;

/// The arrow from `from` (a point, or the near edge of a rect) to the
/// target `to`: a quadratic curve bent by `bend` x its length (default
/// 0.22, curving away from the nearest monitor edge), ending 2 DIP short of
/// the target's edge on the side nearest the start.
pub fn arrow(from: Option<R>, to: R, bend: Option<f64>, bounds: R) -> ArrowGeom {
    let start = match from {
        Some(f) if f.w > 0.0 || f.h > 0.0 => f.inflate(2.0).clamp(to.c()),
        Some(f) => (f.x, f.y),
        None => arrow_start(to, bounds),
    };
    let tgt = to.inflate(2.0);
    let mut end = tgt.clamp(start);
    if tgt.contains(start) {
        // Starting inside the target: aim at its top edge.
        end = (to.c().0, tgt.y);
    }
    let len = dist(start, end).max(1.0);
    let mid = ((start.0 + end.0) / 2.0, (start.1 + end.1) / 2.0);
    let d = norm((end.0 - start.0, end.1 - start.1));
    let perp = (-d.1, d.0);
    let b = bend.unwrap_or(0.22);
    let ca = (mid.0 + perp.0 * b * len, mid.1 + perp.1 * b * len);
    let cb = (mid.0 - perp.0 * b * len, mid.1 - perp.1 * b * len);
    let room = |p: P| (p.0 - bounds.x).min(bounds.r() - p.0).min(p.1 - bounds.y).min(bounds.b() - p.1);
    // An explicit bend keeps its sign; the default curves away from the edge.
    let c = if bend.is_some() || room(ca) >= room(cb) { ca } else { cb };
    let full = quad(start, c, end, 40);
    let dir = norm((end.0 - c.0, end.1 - c.1));
    // The stroke stops under the head so its round cap never pokes out.
    let stop = (end.0 - dir.0 * HEAD_LEN * 0.7, end.1 - dir.1 * HEAD_LEN * 0.7);
    let mut pts: Vec<P> = full.into_iter().take_while(|p| dist(*p, end) > HEAD_LEN * 0.7).collect();
    pts.push(stop);
    ArrowGeom { pts, tip: end, dir, start }
}

/// The head's three points (tip, left base, right base).
pub fn head(tip: P, dir: P, scale: f64) -> [P; 3] {
    let (l, w) = (HEAD_LEN * scale, HEAD_W * scale / 2.0);
    let base = (tip.0 - dir.0 * l, tip.1 - dir.1 * l);
    let perp = (-dir.1, dir.0);
    [tip, (base.0 + perp.0 * w, base.1 + perp.1 * w), (base.0 - perp.0 * w, base.1 - perp.1 * w)]
}

/// The ellipse round a target: rx = w/2 + 10, ry = h/2 + 8, from -115
/// degrees (upper left) clockwise. Marker: a 30 degree overshoot, the
/// radius growing 6% along the way, and jitter seeded by the mark id.
pub fn ellipse(r: R, style: Style, seed: u32) -> Vec<P> {
    let (cx, cy) = r.c();
    let (rx, ry) = (r.w / 2.0 + 10.0, r.h / 2.0 + 8.0);
    let start = (-115.0f64).to_radians();
    let marker = style == Style::Marker;
    let sweep = if marker { 390.0f64 } else { 360.0 }.to_radians();
    let n = 72;
    (0..=n)
        .map(|i| {
            let k = i as f64 / n as f64;
            let a = start + sweep * k;
            let (gx, gy, j) = if marker {
                let g = 1.0 + 0.06 * k;
                (g, g, 0.022 * anim::noise(seed, i / 6) * rx.max(ry))
            } else {
                (1.0, 1.0, 0.0)
            };
            (cx + (rx * gx + j) * a.cos(), cy + (ry * gy + j) * a.sin())
        })
        .collect()
}

/// The underline: left to right, 1 DIP under the text rect's bottom;
/// marker dips 1.5 DIP in the middle and wobbles.
pub fn underline(r: R, style: Style, seed: u32) -> Vec<P> {
    let y = r.b() + 1.0;
    let n = 24;
    (0..=n)
        .map(|i| {
            let k = i as f64 / n as f64;
            let dy = if style == Style::Marker {
                1.5 * (std::f64::consts::PI * k).sin() + 0.022 * r.w.max(20.0) * 0.1 * anim::noise(seed, i / 4)
            } else {
                0.0
            };
            (r.x + r.w * k, y + dy)
        })
        .collect()
}

/// Marker jitter for a polyline: each point moved by up to 2.2% of `size`.
pub fn jitter(pts: &[P], size: f64, seed: u32) -> Vec<P> {
    pts.iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            let k = 0.022 * size;
            (x + k * anim::noise(seed, 2 * i as u32), y + k * anim::noise(seed, 2 * i as u32 + 1))
        })
        .collect()
}

/// The spotlight's hole: the target plus 8 DIP, radius 10.
pub fn hole(r: R) -> R {
    r.inflate(8.0)
}
pub const HOLE_RADIUS: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Below,
    Right,
    Left,
    Above,
}

/// Where a callout card goes: below, then right, left, above; the first
/// side where it fits on the monitor without covering the target. The
/// notch (10 DIP) is used when the card sits within 24 DIP of the target,
/// a leader line otherwise.
#[derive(Clone, Debug, PartialEq)]
pub struct CalloutGeom {
    pub card: R,
    pub side: Side,
    /// The notch's apex (pointing at the target), if a notch.
    pub notch: Option<P>,
    /// Leader from the card edge to a dot on the target.
    pub leader: Option<(P, P)>,
}

pub const CALLOUT_GAP: f64 = 14.0;

pub fn callout(size: (f64, f64), target: R, bounds: R) -> CalloutGeom {
    let (w, h) = size;
    let (cx, cy) = target.c();
    let inner = bounds.inflate(-8.0);
    let fit = |r: R| r.inside(&inner) && !r.overlaps(&target);
    let slide_x = |x: f64| x.clamp(inner.x, (inner.r() - w).max(inner.x));
    let slide_y = |y: f64| y.clamp(inner.y, (inner.b() - h).max(inner.y));
    let tries = [
        (Side::Below, R::new(slide_x(cx - w / 2.0), target.b() + CALLOUT_GAP, w, h)),
        (Side::Right, R::new(target.r() + CALLOUT_GAP, slide_y(cy - h / 2.0), w, h)),
        (Side::Left, R::new(target.x - CALLOUT_GAP - w, slide_y(cy - h / 2.0), w, h)),
        (Side::Above, R::new(slide_x(cx - w / 2.0), target.y - CALLOUT_GAP - h, w, h)),
    ];
    let (side, card) = tries
        .iter()
        .copied()
        .find(|(_, r)| fit(*r))
        .unwrap_or_else(|| {
            // Nowhere fits: below (or above), pushed inside the monitor; a leader then.
            let r = R::new(slide_x(cx - w / 2.0), slide_y(target.b() + 40.0), w, h);
            (if r.y > cy { Side::Below } else { Side::Above }, r)
        });
    let gap = match side {
        Side::Below => card.y - target.b(),
        Side::Above => target.y - card.b(),
        Side::Right => card.x - target.r(),
        Side::Left => target.x - card.r(),
    };
    let notch_at = match side {
        Side::Below => (cx.clamp(card.x + 18.0, card.r() - 18.0), card.y - 10.0),
        Side::Above => (cx.clamp(card.x + 18.0, card.r() - 18.0), card.b() + 10.0),
        Side::Right => (card.x - 10.0, cy.clamp(card.y + 16.0, card.b() - 16.0)),
        Side::Left => (card.r() + 10.0, cy.clamp(card.y + 16.0, card.b() - 16.0)),
    };
    if (0.0..=24.0).contains(&gap) && !card.overlaps(&target) {
        CalloutGeom { card, side, notch: Some(notch_at), leader: None }
    } else {
        let dot = target.c();
        let from = card.clamp(dot);
        CalloutGeom { card, side, notch: None, leader: Some((from, dot)) }
    }
}

/// The step badge: Freefall's drop at 1.3x with its pointed corner on a
/// corner of the target and its body outside it (rotated in 90 degree
/// steps), preferring the top-left. Returns (corner, rotation degrees).
pub const BADGE_SCALE: f64 = 1.3;
/// The drop's centre from its corner at scale 1 (13, 13).
pub const DROP_C: f64 = 13.0;
pub const DROP_R: f64 = 9.0;

pub fn badge(target: R, bounds: R) -> (P, f64) {
    let reach = (DROP_C + DROP_R + 6.0) * BADGE_SCALE;
    let corners = [
        ((target.x, target.y), 180.0, (-1.0, -1.0)),
        ((target.r(), target.y), 270.0, (1.0, -1.0)),
        ((target.x, target.b()), 90.0, (-1.0, 1.0)),
        ((target.r(), target.b()), 0.0, (1.0, 1.0)),
    ];
    for (c, rot, d) in corners {
        let body = (c.0 + d.0 * reach * 0.75, c.1 + d.1 * reach * 0.75);
        if bounds.inflate(-reach * 0.25).contains(body) {
            return (c, rot);
        }
    }
    ((target.x, target.y), 180.0)
}

/// The badge body's centre for a corner and rotation.
pub fn badge_centre(corner: P, rot: f64) -> P {
    let (s, c) = rot.to_radians().sin_cos();
    let k = DROP_C * BADGE_SCALE;
    (corner.0 + k * (c - s), corner.1 + k * (s + c))
}

/// Catmull-Rom (uniform, tension 0.5) through every point, as cubic
/// beziers sampled `per` times a segment.
pub fn catmull_rom(pts: &[P], per: usize) -> Vec<P> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let n = pts.len();
    let at = |i: isize| pts[i.clamp(0, n as isize - 1) as usize];
    let mut out = Vec::with_capacity(n * per);
    for i in 0..n - 1 {
        let (p0, p1, p2, p3) = (at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2));
        let b1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
        let b2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
        for k in 0..per {
            let t = k as f64 / per as f64;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            out.push((
                w[0] * p1.0 + w[1] * b1.0 + w[2] * b2.0 + w[3] * p2.0,
                w[0] * p1.1 + w[1] * b1.1 + w[2] * b2.1 + w[3] * p2.1,
            ));
        }
    }
    out.push(pts[n - 1]);
    out
}

/// Ramer-Douglas-Peucker: keeps the end points and every point further
/// than `eps` from the simplified line.
pub fn rdp(pts: &[P], eps: f64) -> Vec<P> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    let seg = (b.0 - a.0, b.1 - a.1);
    let len = (seg.0 * seg.0 + seg.1 * seg.1).sqrt();
    let off = |p: P| {
        if len < 1e-9 {
            dist(p, a)
        } else {
            ((p.0 - a.0) * seg.1 - (p.1 - a.1) * seg.0).abs() / len
        }
    };
    let (mut far, mut idx) = (0.0, 0);
    for (i, p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = off(*p);
        if d > far {
            far = d;
            idx = i;
        }
    }
    if far <= eps {
        return vec![a, b];
    }
    let mut left = rdp(&pts[..=idx], eps);
    let right = rdp(&pts[idx..], eps);
    left.pop();
    left.extend(right);
    left
}

/// Ink: simplified (eps 1.5 DIP, raised until at most 64 points), then
/// Catmull-Rom.
pub fn ink(pts: &[P]) -> Vec<P> {
    let mut eps = 1.5;
    let mut s = rdp(pts, eps);
    while s.len() > 64 {
        eps *= 1.5;
        s = rdp(pts, eps);
    }
    catmull_rom(&s, 8)
}

/// `ink @"x" loop`: a loose hand loop round the target (1.1 turns).
pub fn ink_loop(r: R, seed: u32) -> Vec<P> {
    let (cx, cy) = r.c();
    let (rx, ry) = (r.w / 2.0 + 12.0, r.h / 2.0 + 10.0);
    let ctrl: Vec<P> = (0..=11)
        .map(|i| {
            let a = (-150.0f64).to_radians() + i as f64 * (396.0f64).to_radians() / 11.0;
            let g = 1.0 + 0.08 * (i as f64 / 11.0) + 0.05 * anim::noise(seed, i);
            (cx + rx * g * a.cos(), cy + ry * g * a.sin())
        })
        .collect();
    catmull_rom(&ctrl, 8)
}

/// The total length of a polyline.
pub fn length(pts: &[P]) -> f64 {
    pts.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// The first `k` (0..1) of a polyline by length.
pub fn prefix(pts: &[P], k: f64) -> Vec<P> {
    if k >= 1.0 || pts.len() < 2 {
        return pts.to_vec();
    }
    let want = length(pts) * k.max(0.0);
    let mut out = vec![pts[0]];
    let mut acc = 0.0;
    for w in pts.windows(2) {
        let d = dist(w[0], w[1]);
        if acc + d >= want {
            let t = if d > 0.0 { (want - acc) / d } else { 0.0 };
            out.push((w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t));
            return out;
        }
        acc += d;
        out.push(w[1]);
    }
    out
}

/// The dotted path between step badges: dots 8 DIP apart along gentle
/// curves from body to body (leaving the bodies clear), each with its
/// index for the 40 ms reveal and whether it is past the current step.
pub fn path_dots(bodies: &[(u32, P)], current: Option<u32>) -> Vec<(P, usize, bool)> {
    let clear = DROP_R * BADGE_SCALE + 6.0;
    let mut out = Vec::new();
    let mut idx = 0;
    for w in bodies.windows(2) {
        let ((na, a), (_, b)) = (w[0], w[1]);
        let d = norm((b.0 - a.0, b.1 - a.1));
        let p0 = (a.0 + d.0 * clear, a.1 + d.1 * clear);
        let p1 = (b.0 - d.0 * clear, b.1 - d.1 * clear);
        if dist(p0, p1) < 8.0 {
            continue;
        }
        let len = dist(p0, p1);
        let mid = ((p0.0 + p1.0) / 2.0, (p0.1 + p1.1) / 2.0);
        let c = (mid.0 - d.1 * 0.18 * len, mid.1 + d.0 * 0.18 * len);
        let curve = quad(p0, c, p1, 48);
        let total = length(&curve);
        let n = (total / 8.0).floor() as usize;
        let after = current.is_some_and(|cur| na >= cur);
        for k in 0..=n {
            let pts = prefix(&curve, k as f64 * 8.0 / total);
            out.push((*pts.last().unwrap_or(&p0), idx, after));
            idx += 1;
        }
    }
    out
}

/// The path's reveal: dot `i` of `n` appears at this delay (40 ms apart,
/// the whole path within 400 ms).
pub fn dot_delay(i: usize, n: usize) -> f64 {
    let gap = if n > 1 {
        Motion::PATH_DOT_GAP.min((Motion::PATH_MAX - Motion::PATH_DOT_IN) / (n - 1) as f64)
    } else {
        0.0
    };
    i as f64 * gap
}

/// A label pill's top-left: right of the target, else left, else below.
pub fn label_place(size: (f64, f64), target: R, bounds: R) -> P {
    let (w, h) = size;
    let (_, cy) = target.c();
    let inner = bounds.inflate(-6.0);
    let tries = [
        R::new(target.r() + 10.0, cy - h / 2.0, w, h),
        R::new(target.x - 10.0 - w, cy - h / 2.0, w, h),
        R::new(target.x, target.b() + 8.0, w, h),
    ];
    let r = tries.iter().find(|r| r.inside(&inner)).copied().unwrap_or(tries[2]);
    (r.x.clamp(inner.x, (inner.r() - w).max(inner.x)), r.y.clamp(inner.y, (inner.b() - h).max(inner.y)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawline::{Anchor, DrawNote};

    const MON: [f64; 4] = [0.0, 0.0, 1920.0, 1080.0];
    const B: R = R::new(0.0, 0.0, 1920.0, 1080.0);

    fn at(x: f64, y: f64, w: f64, h: f64) -> Anchor {
        Anchor {
            rect: [x, y, w, h],
            hwnd: 7,
            win: [100.0, 100.0, 800.0, 600.0],
            sel: Some(("button".into(), "btnRun".into(), "Run".into())),
        }
    }

    fn note(id: u32, shape: Shape) -> DrawNote {
        DrawNote { id, shape, style: Style::Clean, ttl: None, guide: false }
    }

    fn circle(id: u32) -> DrawNote {
        note(id, Shape::Circle { at: at(200.0, 200.0, 80.0, 30.0), text: String::new() })
    }

    fn step(id: u32, n: u32) -> DrawNote {
        note(id, Shape::Step { at: at(300.0, 300.0, 60.0, 20.0), n, label: String::new() })
    }

    #[test]
    fn the_arrow_ends_2_dip_outside_the_target_with_its_head_on_the_tangent() {
        let to = R::new(500.0, 400.0, 120.0, 40.0);
        let a = arrow(Some(R::new(200.0, 700.0, 0.0, 0.0)), to, None, B);
        // The tip is on the target grown by 2 DIP, outside the target itself.
        let grown = to.inflate(2.0);
        let on_edge = (a.tip.0 - grown.x).abs() < 1e-6
            || (a.tip.0 - grown.r()).abs() < 1e-6
            || (a.tip.1 - grown.y).abs() < 1e-6
            || (a.tip.1 - grown.b()).abs() < 1e-6;
        assert!(on_edge && !to.contains(a.tip) || (a.tip.1 - grown.b()).abs() < 1e-6, "{:?}", a.tip);
        // The head points along the curve's last stretch.
        let last = a.pts[a.pts.len() - 1];
        let along = norm((a.tip.0 - last.0, a.tip.1 - last.1));
        assert!((along.0 * a.dir.0 + along.1 * a.dir.1) > 0.98, "{along:?} {:?}", a.dir);
        // Default start: 110 DIP out on the side with most room (here: right).
        let s = arrow_start(to, B);
        assert!(s.0 > to.r() + 100.0, "{s:?}");
        let low = R::new(900.0, 100.0, 120.0, 40.0);
        assert!(arrow_start(low, R::new(0.0, 0.0, 1920.0, 1080.0)).1 > low.b() + 100.0, "below");
        let h = head(a.tip, a.dir, 1.0);
        assert!((dist(h[1], h[2]) - HEAD_W).abs() < 1e-6);
    }

    #[test]
    fn the_circle_contains_the_target_plus_padding_and_starts_upper_left() {
        let r = R::new(300.0, 200.0, 100.0, 40.0);
        for style in [Style::Clean, Style::Marker] {
            let pts = ellipse(r, style, 3);
            let (minx, maxx) = pts.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
            let (miny, maxy) = pts.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
            assert!(minx <= r.x - 8.0 && maxx >= r.r() + 8.0, "{style:?}");
            assert!(miny <= r.y - 6.0 && maxy >= r.b() + 6.0, "{style:?}");
            assert!(pts[0].0 < r.c().0 && pts[0].1 < r.c().1, "starts upper left");
            // Clockwise on screen: the second point is right of the first.
            assert!(pts[1].0 > pts[0].0);
        }
        // Marker ends do not meet (overshoot).
        let m = ellipse(r, Style::Marker, 3);
        assert!(dist(m[0], *m.last().unwrap()) > 10.0);
        let c = ellipse(r, Style::Clean, 3);
        assert!(dist(c[0], *c.last().unwrap()) < 1e-6);
    }

    #[test]
    fn the_callout_picks_the_first_side_that_fits_and_never_covers_the_target() {
        let t = R::new(800.0, 300.0, 200.0, 40.0);
        let g = callout((330.0, 100.0), t, B);
        assert_eq!(g.side, Side::Below);
        assert!(!g.card.overlaps(&t) && g.notch.is_some());
        // Near the bottom: not below; right fits.
        let t2 = R::new(800.0, 1000.0, 200.0, 40.0);
        let g2 = callout((330.0, 100.0), t2, B);
        assert_eq!(g2.side, Side::Right);
        assert!(!g2.card.overlaps(&t2) && g2.card.inside(&B));
        // Bottom-right corner: left.
        let t3 = R::new(1700.0, 1000.0, 200.0, 40.0);
        assert_eq!(callout((330.0, 100.0), t3, B).side, Side::Left);
        // A target filling the monitor: nothing fits; a leader.
        let huge = R::new(5.0, 5.0, 1910.0, 1070.0);
        assert!(callout((330.0, 100.0), huge, B).leader.is_some());
    }

    #[test]
    fn the_badge_body_sits_outside_the_element() {
        for t in [
            R::new(400.0, 300.0, 120.0, 30.0),
            R::new(2.0, 2.0, 120.0, 30.0),
            R::new(1800.0, 2.0, 100.0, 30.0),
            R::new(2.0, 1040.0, 100.0, 30.0),
            R::new(1800.0, 1040.0, 100.0, 30.0),
        ] {
            let (c, rot) = badge(t, B);
            assert_eq!(rot % 90.0, 0.0);
            let body = badge_centre(c, rot);
            assert!(!t.contains(body), "{t:?}: body {body:?} inside");
            assert!(B.contains(body), "{t:?}: body {body:?} off screen");
            // The corner is one of the target's corners.
            assert!((c.0 == t.x || c.0 == t.r()) && (c.1 == t.y || c.1 == t.b()));
        }
        assert_eq!(badge(R::new(400.0, 300.0, 120.0, 30.0), B).1, 180.0, "top-left first");
    }

    #[test]
    fn catmull_rom_passes_through_every_point_and_rdp_keeps_the_ends() {
        let pts = vec![(0.0, 0.0), (40.0, 30.0), (90.0, 10.0), (140.0, 60.0)];
        let c = catmull_rom(&pts, 8);
        for p in &pts {
            assert!(c.iter().any(|q| dist(*p, *q) < 1e-6), "{p:?}");
        }
        let line: Vec<P> = (0..200).map(|i| (i as f64, (i as f64 * 0.3).sin() * 0.5)).collect();
        let s = rdp(&line, 1.5);
        assert_eq!((s[0], *s.last().unwrap()), (line[0], line[199]));
        assert!(s.len() < 10);
        let wild: Vec<P> = (0..500).map(|i| (i as f64, if i % 2 == 0 { 0.0 } else { 40.0 })).collect();
        let k = ink(&wild);
        assert!(rdp(&wild, 1.5).len() > 64);
        assert!(k.len() <= 64 * 8 + 1);
        assert!(!jitter(&pts, 100.0, 1).is_empty());
        assert_eq!(jitter(&pts, 100.0, 1), jitter(&pts, 100.0, 1), "stable between frames");
    }

    #[test]
    fn a_window_delta_moves_all_its_anchors_and_a_resize_asks_for_uia() {
        let mut m = Marks::default();
        m.add(circle(1), 0.0, MON);
        m.add(step(2, 1), 0.0, MON);
        let (moved, resized) = m.window_at(7, [130.0, 90.0, 800.0, 600.0]);
        assert!(moved && !resized);
        for mk in &m.list {
            let r = mk.shape.anchor().unwrap().rect;
            assert!(r == [230.0, 190.0, 80.0, 30.0] || r == [330.0, 290.0, 60.0, 20.0], "{r:?}");
        }
        let (_, resized) = m.window_at(7, [130.0, 90.0, 900.0, 600.0]);
        assert!(resized);
        assert!(m.window_at(8, [0.0, 0.0, 1.0, 1.0]) == (false, false), "other windows untouched");
        assert!(due_reresolve(None, 0.0, false));
        assert!(!due_reresolve(Some(1.0), 1.3, false));
        assert!(due_reresolve(Some(1.0), 1.3, true));
        assert!(due_reresolve(Some(1.0), 1.5, false));
        assert_eq!(m.to_resolve().len(), 2);
    }

    #[test]
    fn not_found_twice_hides_the_mark_and_found_moves_it() {
        let mut m = Marks::default();
        m.add(circle(1), 0.0, MON);
        m.resolved(1, Some([210.0, 200.0, 80.0, 30.0]), 1.0);
        assert!(m.list[0].moved.is_some());
        assert_eq!(m.list[0].anchor_rect(1.0, false).unwrap()[0], 200.0, "the move starts where it was");
        assert_eq!(m.list[0].anchor_rect(1.2, false).unwrap()[0], 210.0);
        m.resolved(1, None, 2.0);
        assert!(m.list[0].exit.is_none(), "one miss is not enough");
        m.resolved(1, None, 2.5);
        assert!(m.list[0].exit.is_some());
        // A Guide step is kept hidden for 10 s instead.
        let mut g = Marks::default();
        let mut s = step(5, 1);
        s.guide = true;
        g.add(s, 0.0, MON);
        g.resolved(5, None, 1.0);
        g.resolved(5, None, 1.5);
        assert!(g.list[0].hidden.is_some() && g.list[0].exit.is_none());
        assert_eq!(g.list[0].alpha(2.0, false), 0.0);
        g.tick(11.0, false);
        assert_eq!(g.list.len(), 1);
        g.tick(11.6, false);
        assert!(g.list.is_empty());
    }

    #[test]
    fn caps_evict_the_oldest_and_ttl_runs_the_exit_then_removal() {
        let mut m = Marks::default();
        for i in 0..5 {
            m.add(circle(i + 1), i as f64, MON);
        }
        let leaving: Vec<u32> = m.list.iter().filter(|x| x.exit.is_some()).map(|x| x.id).collect();
        assert_eq!(leaving, vec![1], "the 5th circle evicts the oldest");
        // The 17th mark evicts the oldest of all.
        let mut all = Marks::default();
        let kinds: Vec<DrawNote> = (0..16)
            .map(|i| {
                let a = at(10.0 * i as f64, 10.0, 20.0, 20.0);
                note(
                    i + 1,
                    match i % 4 {
                        0 => Shape::Label { at: a, text: "x".into() },
                        1 => Shape::Step { at: a, n: i + 1, label: String::new() },
                        2 => Shape::Arrow { from: None, to: a, bend: None, text: String::new() },
                        _ => Shape::Underline { at: a },
                    },
                )
            })
            .collect();
        for (i, n) in kinds.into_iter().enumerate() {
            all.add(n, i as f64, MON);
        }
        assert_eq!(all.list.iter().filter(|x| x.exit.is_none()).count(), 16);
        all.add(circle(99), 20.0, MON);
        assert_eq!(all.list.iter().filter(|x| x.exit.is_none()).count(), 16);
        assert!(all.list[0].exit.is_some(), "the oldest leaves");
        // ttl: 30 s default, then the exit, then gone.
        let mut t = Marks::default();
        t.add(circle(1), 0.0, MON);
        assert!(!t.tick(29.0, false));
        assert!(t.tick(30.0, false));
        assert!(t.list[0].exit.is_some() && t.list.len() == 1);
        t.tick(30.0 + exit_secs(Kind::Circle) + 0.01, false);
        assert!(t.list.is_empty());
        // The task ends in Drive: everything leaves within 2 s.
        let mut d = Marks::default();
        d.add(step(1, 1), 0.0, MON);
        d.expire_within(2.0, 5.0);
        d.tick(7.0, false);
        assert!(d.list[0].exit.is_some());
    }

    #[test]
    fn steps_replace_by_number_and_point_takes_the_next_one() {
        let mut m = Marks::default();
        m.add(step(1, 1), 0.0, MON);
        m.add(step(2, 2), 1.0, MON);
        let mut moved = step(3, 2);
        if let Shape::Step { at, .. } = &mut moved.shape {
            at.rect = [500.0, 500.0, 60.0, 20.0];
        }
        assert_eq!(m.add(moved, 2.0, MON), 2, "same number: the badge moves");
        assert_eq!(m.list.len(), 2);
        assert_eq!(m.add(step(4, 0), 3.0, MON), 4);
        assert!(matches!(m.list[2].shape, Shape::Step { n: 3, .. }));
        assert_eq!(m.current_step(), Some(3));
        assert_eq!(m.steps(), vec![(1, StepState::Done), (2, StepState::Done), (3, StepState::Current)]);
        // clear N: by step number first.
        assert_eq!(m.clear(&Clear::One(1), 4.0), 1);
        assert!(m.list[0].exit.is_some());
        // Too big to circle: a badge.
        let mut big = Marks::default();
        big.add(note(9, Shape::Circle { at: at(0.0, 0.0, 1800.0, 900.0), text: String::new() }), 0.0, MON);
        assert_eq!(big.list[0].kind(), Kind::Step);
        // One spotlight: a new one moves it.
        let mut s = Marks::default();
        let sp = |x: f64| note(1, Shape::Spotlight { at: at(x, 10.0, 10.0, 10.0), title: String::new(), body: String::new(), dim: 0.48 });
        s.add(sp(10.0), 0.0, MON);
        s.add(sp(300.0), 1.0, MON);
        assert_eq!(s.list.len(), 1);
        assert!(s.list[0].moved.is_some());
    }

    #[test]
    fn clear_all_staggers_within_300_ms() {
        let mut m = Marks::default();
        for i in 0..12 {
            let a = at(10.0 * i as f64, 10.0, 20.0, 20.0);
            m.add(note(i + 1, Shape::Label { at: a, text: "x".into() }), 0.0, MON);
        }
        assert_eq!(m.clear(&Clear::All, 1.0), 6, "label cap is 6");
        m.tick(1.0 + Motion::CLEAR_MAX + 0.001, false);
        assert!(m.list.is_empty(), "{:?}", m.list.len());
        assert!(!m.animating(5.0, false));
    }

    #[test]
    fn z_order_follows_the_spec() {
        assert!(z(Kind::Spotlight) < z(Kind::Highlight));
        assert!(z(Kind::Highlight) < z(Kind::Circle));
        assert!(z(Kind::Circle) < z(Kind::Ink));
        assert!(z(Kind::Ink) < z(Kind::Arrow));
        assert!(z(Kind::Arrow) < z(Kind::Step));
        assert!(z(Kind::Step) < z(Kind::Callout) && z(Kind::Step) < z(Kind::Label));
        let mut m = Marks::default();
        m.add(note(1, Shape::Label { at: at(0.0, 0.0, 9.0, 9.0), text: "x".into() }), 0.0, MON);
        m.add(circle(2), 0.0, MON);
        let order: Vec<Kind> = m.in_z_order().iter().map(|x| x.kind()).collect();
        assert_eq!(order, vec![Kind::Circle, Kind::Label]);
    }

    #[test]
    fn reduce_motion_enters_in_120_ms_without_scale() {
        let mut m = Marks::default();
        m.add(circle(1), 0.0, MON);
        let mk = &m.list[0];
        assert_eq!(mk.enter_k(0.12, true), 1.0);
        assert!(mk.enter_k(0.12, false) < 1.0);
        assert!(mk.alpha(0.06, true) < 1.0 && mk.alpha(0.06, false) == 1.0);
        assert!(!m.animating(0.13, true));
        for kind in Kind::ALL {
            assert!((0.1..=0.4).contains(&exit_secs(kind)));
        }
        for n in [circle(1), step(2, 1)] {
            let mut mm = Marks::default();
            mm.add(n, 0.0, MON);
            assert!(enter_secs(&mm.list[0]) <= 0.5);
        }
        // Path dots: 40 ms apart, all in within 400 ms.
        assert_eq!(dot_delay(1, 5), 0.04);
        assert!(dot_delay(29, 30) + Motion::PATH_DOT_IN <= 0.4 + 1e-9);
    }

    #[test]
    fn covered_marks_dim_to_25_percent_and_targets_without_a_rect_get_a_box() {
        let mut m = Marks::default();
        m.add(circle(1), 0.0, MON);
        m.list[0].covered = true;
        assert!((m.list[0].alpha(1.0, false) - 0.25).abs() < 1e-9);
        let p = Anchor::point(400.0, 300.0, 0, [0.0; 4]);
        assert_eq!(target_box(&p, p.rect, Kind::Circle, 2.0), R::new(172.0, 134.0, 56.0, 32.0));
        assert_eq!(target_box(&p, p.rect, Kind::Spotlight, 1.0).w, 160.0);
        let tiny = at(10.0, 10.0, 2.0, 2.0);
        assert_eq!(target_box(&tiny, tiny.rect, Kind::Circle, 1.0).w, 8.0);
        let dots = path_dots(&[(1, (100.0, 100.0)), (2, (300.0, 100.0)), (3, (300.0, 400.0))], Some(2));
        assert!(dots.len() > 20);
        assert!(dots.iter().any(|d| d.2) && dots.iter().any(|d| !d.2));
        for (p, _, _) in &dots {
            assert!(dist(*p, (100.0, 100.0)) > 15.0 && dist(*p, (300.0, 100.0)) > 15.0, "clear of the badges");
        }
        let lp = label_place((120.0, 26.0), R::new(1850.0, 500.0, 40.0, 20.0), B);
        assert!(lp.0 + 120.0 <= 1920.0 - 6.0 + 1e-9);
    }
    #[test]
    fn answer_cards_outlive_the_task_end_and_leave_after_60_s() {
        let mut m = Marks::default();
        m.add(circle(1), 0.0, MON);
        let card = DrawNote {
            id: 77,
            shape: Shape::Card { at: at(100.0, 100.0, 800.0, 600.0), title: "Leah".into(), body: "Oregon hike".into() },
            style: Style::Clean,
            ttl: None,
            guide: false,
        };
        m.add(card, 0.0, MON);
        m.expire_within(2.0, 1.0);
        m.tick(4.0, true);
        assert!(m.list.iter().any(|x| x.kind() == Kind::Card && x.exit.is_none()), "the card stays");
        assert!(m.list.iter().all(|x| x.kind() != Kind::Circle || x.exit.is_some()), "the circle went");
        m.tick(60.5, true);
        assert!(m.list.iter().all(|x| x.kind() != Kind::Card || x.exit.is_some()), "gone after 60 s");
        assert_eq!(cap(Kind::Card), crate::cards::MAX);
    }

}
