//! Drawing the draw toolkit's marks (`ui::draw`) and the spotlight's dim.
//! A child of `render`, so it shares its pens, text and the drop.
//!
//! `layout` turns the marks into pieces in monitor DIPs (geometry, enter
//! progress, opacity, bounds); the overlay sizes the `marks` layer from
//! their bounds and `draw_pieces` paints them, bottom to top. Each stroke has
//! a white casing under the accent and a soft shadow, so it reads on white
//! and dark apps alike (`DRAW-UI-SPEC.md` A.4).

use super::*;
use crate::drawline::{Shape, Style};
use crate::ui::anim::{Motion, ease_out, spring};
use crate::ui::draw::{self, Mark, P, R, StepState};

/// The marks' accent: Updraft blue, or coral when warm.
pub fn accent(warm: bool) -> u32 {
    if warm { 0xEE5A2B } else { anim::blue::MID }
}

const CASING: u32 = 0xFFFFFF;
const CASING_A: f32 = 0.95;
const CARD_FILL: u32 = 0x121418;
const BODY_INK: u32 = 0xF1F5F9;
pub const CALLOUT_MAX_W: f32 = 330.0;
const LABEL_PILL_H: f32 = 26.0;

pub struct MarksView<'a> {
    pub marks: Vec<&'a Mark>,
    pub now: f64,
    pub reduce: bool,
    /// The monitor (screen px x y w h) and its scale (px per DIP).
    pub mon: [f64; 4],
    pub scale: f64,
    pub warm: bool,
}

#[derive(Clone, Debug)]
pub enum Piece {
    Stroke { pts: Vec<P>, w: f32, k: f64 },
    Head { tip: P, dir: P, s: f64 },
    Highlight { r: R, s: f64 },
    Ring { r: R, k: f64 },
    Callout { g: draw::CalloutGeom, title: String, body: String, s: f64, leader: f64 },
    Badge { corner: P, rot: f64, n: u32, state: StepState, s: f64 },
    Pill { at: P, text: String, rise: f64 },
    Dot { at: P, a: f64 },
    /// An answer card beside its window; `newest` gets the dot.
    Card { r: R, title: String, body: String, newest: bool, s: f64 },
}

/// One piece of a mark, its opacity and the DIP rect it can touch.
#[derive(Clone, Debug)]
pub struct Laid {
    pub piece: Piece,
    pub alpha: f64,
    pub bounds: R,
}

fn rect_dip(px: [f64; 4], mon: [f64; 4], scale: f64) -> [f64; 4] {
    let s = scale.max(0.5);
    [(px[0] - mon[0]) / s, (px[1] - mon[1]) / s, px[2] / s, px[3] / s]
}

fn pts_bounds(pts: &[P], pad: f64) -> R {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in pts {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if x0 > x1 {
        return R::default();
    }
    R::new(x0 - pad, y0 - pad, x1 - x0 + 2.0 * pad, y1 - y0 + 2.0 * pad)
}

/// The callout card's size for a title and body.
pub fn callout_size(g: &Gfx, title: &str, body: &str) -> Result<(f64, f64)> {
    let inner = CALLOUT_MAX_W - 32.0;
    let t = g.text(title, 14.0, SEMIBOLD, inner, true, 80.0)?;
    let mut w = t.w;
    let mut h = t.h;
    if !body.is_empty() {
        let b = g.text(body, 12.5, REGULAR, inner, true, 120.0)?;
        w = w.max(b.w);
        h += 4.0 + b.h;
    }
    Ok(((w.ceil() + 32.0).max(120.0) as f64, (h.ceil() + 28.0) as f64))
}

const CARD_FILL_LIGHT: u32 = 0xF1F2F4;
const CARD_INK: u32 = 0x111418;
const CARD_BODY_INK: u32 = 0x2B3038;

/// An answer card's height for its title and body (width `cards::WIDTH`).
pub fn card_height(g: &Gfx, title: &str, body: &str) -> Result<f64> {
    let inner = crate::cards::WIDTH as f32 - 36.0;
    let t = g.text(title, 16.0, SEMIBOLD, inner, true, 90.0)?;
    let mut h = t.h;
    if !body.is_empty() {
        let b = g.text(body, 14.0, REGULAR, inner, true, 220.0)?;
        h += 6.0 + b.h;
    }
    Ok((h.ceil() + 30.0) as f64)
}

/// Where each answer card goes: stacked beside its window, newest on top.
fn card_rects(g: &Gfx, v: &MarksView, bounds: R) -> Result<Vec<(u32, R, bool)>> {
    let mut cards: Vec<&Mark> = v
        .marks
        .iter()
        .copied()
        .filter(|m| matches!(m.shape, Shape::Card { .. }) && m.alpha(v.now, v.reduce) > 0.001)
        .collect();
    cards.sort_by(|a, b| b.born.total_cmp(&a.born));
    let mut out = Vec::new();
    let mut hwnds: Vec<isize> = cards.iter().filter_map(|m| m.shape.anchor().map(|a| a.hwnd)).collect();
    hwnds.dedup();
    for h in hwnds {
        let group: Vec<&Mark> = cards.iter().copied().filter(|m| m.shape.anchor().is_some_and(|a| a.hwnd == h)).collect();
        let Some(first) = group.first() else { continue };
        let win = first.anchor_rect(v.now, v.reduce).map(|r| rect_dip(r, v.mon, v.scale)).unwrap_or([0.0; 4]);
        let mut heights = Vec::new();
        for m in &group {
            if let Shape::Card { title, body, .. } = &m.shape {
                heights.push(card_height(g, title, body)?);
            }
        }
        let (_, rects) = crate::cards::layout(win, [bounds.x, bounds.y, bounds.w, bounds.h], &heights);
        for (i, (m, r)) in group.iter().zip(rects).enumerate() {
            if let Some([x, y, w, hh]) = r {
                out.push((m.id, R::new(x, y, w, hh), i == 0));
            }
        }
    }
    Ok(out)
}

fn pill_size(g: &Gfx, text: &str) -> Result<(f64, f64)> {
    let t = g.text(text, 12.5, MEDIUM, 300.0, false, 40.0)?;
    Ok(((t.w.ceil() + 34.0) as f64, LABEL_PILL_H as f64))
}

/// Where a badge's label pill goes: beside the body, away from the target.
fn badge_label_at(size: (f64, f64), corner: P, rot: f64, bounds: R) -> P {
    let c = draw::badge_centre(corner, rot);
    let rb = draw::DROP_R * draw::BADGE_SCALE;
    let (w, h) = size;
    // Body left of the corner: the pill goes further left; right: further right.
    let left = c.0 < corner.0;
    let x = if left { c.0 - rb - 8.0 - w } else { c.0 + rb + 8.0 };
    let y = c.1 - h / 2.0;
    let inner = bounds.inflate(-6.0);
    let x = if x < inner.x || x + w > inner.r() {
        // No room that side: the other.
        if left { c.0 + rb + 8.0 } else { c.0 - rb - 8.0 - w }
    } else {
        x
    };
    (x.clamp(inner.x, (inner.r() - w).max(inner.x)), y.clamp(inner.y, (inner.b() - h).max(inner.y)))
}

/// Every mark as pieces in monitor DIPs.
pub fn layout(g: &Gfx, v: &MarksView) -> Result<Vec<Laid>> {
    let bounds = R::new(0.0, 0.0, v.mon[2] / v.scale.max(0.5), v.mon[3] / v.scale.max(0.5));
    let mut out = Vec::new();
    // Step bodies for the path.
    let mut bodies: Vec<(u32, P)> = Vec::new();
    let states: Vec<(u32, StepState)> = steps_of(&v.marks);
    let current = states.iter().find(|s| s.1 == StepState::Current).map(|s| s.0);
    let now = v.now;
    let cards = card_rects(g, v, bounds)?;
    for m in &v.marks {
        let alpha = m.alpha(now, v.reduce);
        if alpha <= 0.001 {
            continue;
        }
        let t = now - m.born;
        let marker = m.style == Style::Marker;
        let slow = if marker { Motion::MARKER_SLOW } else { 1.0 };
        let k_of = |d: f64| if v.reduce { 1.0 } else { ease_out(anim::progress(t, d)) };
        let rect = m.anchor_rect(now, v.reduce).map(|r| rect_dip(r, v.mon, v.scale));
        let tb = |kind| {
            let a = m.shape.anchor().cloned().unwrap_or_else(|| crate::drawline::Anchor::point(0.0, 0.0, 0, [0.0; 4]));
            let mut a = a;
            if let Some(r) = rect {
                a.rect = r;
            }
            draw::target_box(&a, a.rect, kind, 1.0)
        };
        let seed = m.id;
        let mut push = |piece: Piece, b: R| out.push(Laid { piece, alpha, bounds: b });
        match &m.shape {
            Shape::Arrow { from, to: _, bend, text } => {
                let target = tb(m.kind());
                let from_r = from.as_ref().map(|a| {
                    let r = rect_dip(a.rect, v.mon, v.scale);
                    R::new(r[0], r[1], r[2], r[3])
                });
                let geo = draw::arrow(from_r, target, bend.map(f64::from), bounds);
                let mut pts = geo.pts.clone();
                if marker {
                    let n = pts.len();
                    let j = draw::jitter(&pts, draw::length(&pts) * 0.08, seed);
                    // Keep both ends where they are.
                    for (i, p) in j.into_iter().enumerate().take(n.saturating_sub(1)).skip(1) {
                        pts[i] = p;
                    }
                }
                let k = k_of(Motion::ARROW_IN * slow);
                let b = pts_bounds(&pts, 10.0);
                push(Piece::Stroke { pts: pts.clone(), w: 3.0, k }, b);
                let head_t = t - Motion::ARROW_IN * slow * 0.85;
                if v.reduce || head_t >= 0.0 {
                    let s = if v.reduce {
                        1.0
                    } else {
                        0.6 + 0.4 * anim::ease_out_back(anim::progress(head_t, Motion::ARROW_HEAD))
                    };
                    push(Piece::Head { tip: geo.tip, dir: geo.dir, s }, R::new(geo.tip.0 - 20.0, geo.tip.1 - 20.0, 40.0, 40.0));
                }
                if !text.is_empty() {
                    let (w, h) = pill_size(g, text)?;
                    // At the tail, on the side away from the target.
                    let d = (geo.start.0 - target.c().0, geo.start.1 - target.c().1);
                    let x = if d.0 >= 0.0 { geo.start.0 + 6.0 } else { geo.start.0 - 6.0 - w };
                    let y = if d.1 >= 0.0 { geo.start.1 + 4.0 } else { geo.start.1 - 4.0 - h };
                    let inner = bounds.inflate(-6.0);
                    let at = (x.clamp(inner.x, inner.r() - w), y.clamp(inner.y, inner.b() - h));
                    let rise = k_of(Motion::LABEL_IN);
                    push(Piece::Pill { at, text: text.clone(), rise }, R::new(at.0 - 6.0, at.1 - 6.0, w + 12.0, h + 14.0));
                }
            }
            Shape::Circle { text, .. } => {
                let r = tb(m.kind());
                let pts = draw::ellipse(r, m.style, seed);
                let k = k_of(Motion::CIRCLE_IN * slow);
                push(Piece::Stroke { pts: pts.clone(), w: 3.0, k }, pts_bounds(&pts, 10.0));
                if !text.is_empty() {
                    let size = pill_size(g, text)?;
                    let at = draw::label_place(size, r.inflate(10.0), bounds);
                    let rise = if v.reduce { 1.0 } else { ease_out(anim::progress(t - 0.08, Motion::LABEL_IN)) };
                    push(Piece::Pill { at, text: text.clone(), rise }, R::new(at.0 - 6.0, at.1 - 6.0, size.0 + 12.0, size.1 + 14.0));
                }
            }
            Shape::Highlight { text, .. } => {
                let r = tb(m.kind()).inflate(6.0);
                let s = k_of(Motion::HIGHLIGHT_IN);
                push(Piece::Highlight { r, s }, r.inflate(14.0));
                if !text.is_empty() {
                    let size = pill_size(g, text)?;
                    let at = draw::label_place(size, r, bounds);
                    push(Piece::Pill { at, text: text.clone(), rise: s }, R::new(at.0 - 6.0, at.1 - 6.0, size.0 + 12.0, size.1 + 14.0));
                }
            }
            Shape::Underline { .. } => {
                let mut r = tb(m.kind());
                if r.h > 0.0 {
                    // 2 DIP inside the element's bottom, 3 below it.
                    r = R::new(r.x + 2.0, r.y, (r.w - 4.0).max(8.0), r.h);
                }
                let pts = draw::underline(r, m.style, seed);
                let k = k_of(Motion::UNDERLINE_IN * slow);
                push(Piece::Stroke { pts: pts.clone(), w: 2.75, k }, pts_bounds(&pts, 10.0));
            }
            Shape::Spotlight { title, body, .. } => {
                let hole = draw::hole(tb(m.kind()));
                let k = if v.reduce {
                    1.0
                } else {
                    ease_out(anim::progress(t - Motion::SPOT_RING_DELAY, Motion::SPOT_RING_IN))
                };
                push(Piece::Ring { r: hole, k }, hole.inflate(14.0));
                if !title.is_empty() {
                    let size = callout_size(g, title, body)?;
                    let geo = draw::callout(size, hole, bounds);
                    let s = if v.reduce { 1.0 } else { ease_out(anim::progress(t - 0.12, Motion::CALLOUT_IN)) };
                    let b = callout_bounds(&geo);
                    push(Piece::Callout { g: geo, title: title.clone(), body: body.clone(), s, leader: s }, b);
                }
            }
            Shape::Callout { title, body, .. } => {
                let target = tb(m.kind());
                let size = callout_size(g, title, body)?;
                let geo = draw::callout(size, target.inflate(4.0), bounds);
                let s = k_of(Motion::CALLOUT_IN);
                let leader = k_of(Motion::LEADER_IN);
                let b = callout_bounds(&geo);
                push(Piece::Callout { g: geo, title: title.clone(), body: body.clone(), s, leader }, b);
            }
            Shape::Step { n, label, .. } => {
                let target = tb(m.kind());
                let (corner, rot) = draw::badge(target, bounds);
                let state = states.iter().find(|s| s.0 == *n).map_or(StepState::Upcoming, |s| s.1);
                let s = if v.reduce {
                    1.0
                } else {
                    0.6 + 0.4 * spring(t, 0.3, 0.7).min(1.03)
                };
                let c = draw::badge_centre(corner, rot);
                bodies.push((*n, c));
                let rr = (draw::DROP_C + draw::DROP_R) * draw::BADGE_SCALE + 10.0;
                push(Piece::Badge { corner, rot, n: *n, state, s }, R::new(c.0 - rr, c.1 - rr, 2.0 * rr, 2.0 * rr));
                if !label.is_empty() {
                    let size = pill_size(g, label)?;
                    let at = badge_label_at(size, corner, rot, bounds);
                    let rise = if v.reduce {
                        1.0
                    } else {
                        ease_out(anim::progress(t - Motion::STEP_LABEL_DELAY, Motion::STEP_LABEL_IN))
                    };
                    push(Piece::Pill { at, text: label.clone(), rise }, R::new(at.0 - 6.0, at.1 - 6.0, size.0 + 12.0, size.1 + 14.0));
                }
            }
            Shape::Ink { points, .. } => {
                let p: Vec<P> = points
                    .iter()
                    .map(|&(x, y)| ((x - v.mon[0]) / v.scale.max(0.5), (y - v.mon[1]) / v.scale.max(0.5)))
                    .collect();
                let pts = draw::ink(&p);
                let d = (draw::length(&pts) / Motion::INK_SPEED).min(Motion::INK_MAX);
                let k = if v.reduce { 1.0 } else { anim::progress(t, d.max(0.05)) };
                push(Piece::Stroke { pts: pts.clone(), w: 3.2, k }, pts_bounds(&pts, 10.0));
            }
            Shape::InkLoop { .. } => {
                let pts = draw::ink_loop(tb(crate::drawline::Kind::Circle), seed);
                let d = (draw::length(&pts) / Motion::INK_SPEED).min(Motion::INK_MAX);
                let k = if v.reduce { 1.0 } else { anim::progress(t, d) };
                push(Piece::Stroke { pts: pts.clone(), w: 3.2, k }, pts_bounds(&pts, 10.0));
            }
            Shape::Label { text, .. } => {
                let target = tb(m.kind());
                let size = pill_size(g, text)?;
                let at = draw::label_place(size, target, bounds);
                let rise = k_of(Motion::LABEL_IN);
                push(Piece::Pill { at, text: text.clone(), rise }, R::new(at.0 - 6.0, at.1 - 6.0, size.0 + 12.0, size.1 + 14.0));
            }
            Shape::Path { .. } => {}
            Shape::Card { title, body, .. } => {
                if let Some((_, r, newest)) = cards.iter().find(|c| c.0 == m.id) {
                    let s = k_of(Motion::CALLOUT_IN);
                    push(Piece::Card { r: *r, title: title.clone(), body: body.clone(), newest: *newest, s }, r.inflate(16.0));
                }
            }
        }
    }
    // The path last among strokes: dots between the step bodies.
    if let Some(m) = v.marks.iter().find(|m| matches!(m.shape, Shape::Path { .. })) {
        let alpha = m.alpha(now, v.reduce);
        if let Shape::Path { steps } = &m.shape {
            let mut ordered: Vec<(u32, P)> = steps
                .iter()
                .filter_map(|n| bodies.iter().find(|b| b.0 == *n).copied())
                .collect();
            ordered.dedup_by_key(|b| b.0);
            let dots = draw::path_dots(&ordered, current);
            let n = dots.len();
            let t = now - m.born;
            for (p, i, after) in dots {
                let k = if v.reduce {
                    1.0
                } else {
                    anim::progress(t - draw::dot_delay(i, n), Motion::PATH_DOT_IN)
                };
                let a = if after { 0.35 } else { 0.55 } * k;
                if a > 0.0 {
                    out.push(Laid { piece: Piece::Dot { at: p, a }, alpha, bounds: R::new(p.0 - 4.0, p.1 - 4.0, 8.0, 8.0) });
                }
            }
        }
    }
    // Draw order: badges and pills over strokes (the marks are already in z order).
    out.sort_by_key(|l| match l.piece {
        Piece::Ring { .. } => 0,
        Piece::Highlight { .. } => 1,
        Piece::Stroke { .. } | Piece::Head { .. } => 2,
        Piece::Dot { .. } => 3,
        Piece::Badge { .. } => 4,
        Piece::Pill { .. } | Piece::Callout { .. } => 5,
        Piece::Card { .. } => 6,
    });
    Ok(out)
}

fn steps_of(marks: &[&Mark]) -> Vec<(u32, StepState)> {
    let mut list = draw::Marks::default();
    list.list = marks.iter().map(|m| (*m).clone()).collect();
    list.steps()
}

fn callout_bounds(g: &draw::CalloutGeom) -> R {
    let mut b = g.card.inflate(16.0);
    if let Some(n) = g.notch {
        b = b.union(&R::new(n.0 - 12.0, n.1 - 12.0, 24.0, 24.0));
    }
    if let Some((a, d)) = g.leader {
        b = b.union(&pts_bounds(&[a, d], 8.0));
    }
    b
}

/// The union of every piece (monitor DIPs), plus a margin; None if empty.
pub fn extent(pieces: &[Laid], margin: f64, bounds: R) -> Option<R> {
    let mut it = pieces.iter().map(|l| l.bounds);
    let first = it.next()?;
    let u = it.fold(first, |a, b| a.union(&b)).inflate(margin);
    let x0 = u.x.max(bounds.x);
    let y0 = u.y.max(bounds.y);
    let x1 = u.r().min(bounds.r());
    let y1 = u.b().min(bounds.b());
    (x1 > x0 && y1 > y0).then(|| R::new(x0, y0, x1 - x0, y1 - y0))
}

impl Pen<'_> {
    /// A polyline with round caps and joins.
    fn polyline(&self, pts: &[P], c: Color, w: f32, dx: f32, dy: f32) -> Result<()> {
        if pts.len() < 2 {
            return Ok(());
        }
        // SAFETY: building and drawing our own geometry.
        unsafe {
            let g = self.g.d2d.CreatePathGeometry()?;
            let sink = g.Open()?;
            sink.BeginFigure(v2(pts[0].0 as f32 + dx, pts[0].1 as f32 + dy), D2D1_FIGURE_BEGIN_HOLLOW);
            for p in &pts[1..] {
                sink.AddLine(v2(p.0 as f32 + dx, p.1 as f32 + dy));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            self.rt.DrawGeometry(&g, self.solid(c), w, &self.g.round);
        }
        Ok(())
    }

    /// A filled polygon.
    fn fill_poly(&self, pts: &[P], c: Color) -> Result<()> {
        if pts.len() < 3 {
            return Ok(());
        }
        // SAFETY: building and drawing our own geometry.
        unsafe {
            let g = self.g.d2d.CreatePathGeometry()?;
            let sink = g.Open()?;
            sink.BeginFigure(v2(pts[0].0 as f32, pts[0].1 as f32), D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(v2(p.0 as f32, p.1 as f32));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            self.rt.FillGeometry(&g, self.solid(c), None::<&ID2D1Brush>);
            self.rt.DrawGeometry(&g, self.solid(c), 1.2, &self.g.round);
        }
        Ok(())
    }

    /// A cased accent stroke: soft shadow, white casing, the accent.
    fn cased(&self, pts: &[P], accent: u32, w: f32) -> Result<()> {
        self.polyline(pts, Color(0, 0.10), w + 6.0, 0.0, 1.5)?;
        self.polyline(pts, Color(0, 0.16), w + 3.5, 0.0, 1.5)?;
        self.polyline(pts, Color(CASING, CASING_A), w + 3.0, 0.0, 0.0)?;
        self.polyline(pts, Color(accent, 1.0), w, 0.0, 0.0)
    }
}

fn rf(r: R) -> RectF {
    RectF::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
}

/// Paint the pieces with (ox, oy) as the layer's top-left in monitor DIPs.
pub fn draw_pieces(p: &Pen, pieces: &[Laid], ox: f64, oy: f64, warm: bool) -> Result<()> {
    let acc = accent(warm);
    for l in pieces {
        let q = p.sub(l.alpha as f32, -ox as f32, -oy as f32, 1.0);
        match &l.piece {
            Piece::Stroke { pts, w, k } => {
                let part = draw::prefix(pts, *k);
                q.cased(&part, acc, *w)?;
            }
            Piece::Head { tip, dir, s } => {
                let h = draw::head(*tip, *dir, *s);
                let back = (tip.0 - dir.0 * 2.0, tip.1 - dir.1 * 2.0);
                let casing = draw::head(back, *dir, *s * 1.0);
                // Casing: the head grown 1.5 DIP all round.
                let grow = |pts: [P; 3]| -> Vec<P> {
                    let c = ((pts[0].0 + pts[1].0 + pts[2].0) / 3.0, (pts[0].1 + pts[1].1 + pts[2].1) / 3.0);
                    pts.iter().map(|&(x, y)| (c.0 + (x - c.0) * 1.35, c.1 + (y - c.1) * 1.35)).collect()
                };
                let shadow: Vec<P> = grow(casing).iter().map(|&(x, y)| (x, y + 1.5)).collect();
                q.fill_poly(&shadow, Color(0, 0.16))?;
                q.fill_poly(&grow(casing), Color(CASING, CASING_A))?;
                q.fill_poly(&h, Color(acc, 1.0))?;
            }
            Piece::Highlight { r, s } => {
                let sc = (1.04 - 0.04 * s) as f32;
                let (cx, cy) = r.c();
                let q2 = p.sub((l.alpha * s) as f32, -ox as f32, -oy as f32, 1.0);
                q2.transform(sc, cx as f32, cy as f32, 0.0, 0.0);
                let rr = rf(*r);
                // Glow 6 DIP at 28%.
                for i in 0..4 {
                    let d = 1.5 * (i as f32 + 1.0);
                    q2.stroke_round(rr.inflate(d), 8.0 + d, Color(acc, 0.28 * (1.0 - i as f32 / 4.0) * 0.5), 1.6);
                }
                q2.fill_round(rr, 8.0, Color(acc, 0.06));
                q2.stroke_round(rr.offset(0.0, 1.0), 8.0, Color(0, 0.14), 5.0);
                q2.stroke_round(rr, 8.0, Color(CASING, CASING_A), 5.0);
                q2.stroke_round(rr, 8.0, Color(acc, 1.0), 2.25);
                q2.reset();
            }
            Piece::Ring { r, k } => {
                let rr = rf(*r);
                let sc = (1.06 - 0.06 * k) as f32;
                let (cx, cy) = r.c();
                let q2 = p.sub((l.alpha * k) as f32, -ox as f32, -oy as f32, 1.0);
                q2.transform(sc, cx as f32, cy as f32, 0.0, 0.0);
                for i in 0..4 {
                    let d = 1.5 * (i as f32 + 1.0);
                    q2.stroke_round(rr.inflate(d), draw::HOLE_RADIUS as f32 + d, Color(acc, 0.35 * (1.0 - i as f32 / 4.0) * 0.5), 1.6);
                }
                q2.stroke_round(rr, draw::HOLE_RADIUS as f32, Color(CASING, 0.9), 4.0);
                q2.stroke_round(rr, draw::HOLE_RADIUS as f32, Color(acc, 1.0), 2.0);
                q2.reset();
            }
            Piece::Callout { g, title, body, s, leader } => {
                if let Some((a, d)) = g.leader {
                    let pts = draw::prefix(&[a, d], *leader);
                    q.polyline(&pts, Color(CASING, 0.5), 4.0, 0.0, 0.0)?;
                    q.polyline(&pts, Color(acc, 1.0), 1.75, 0.0, 0.0)?;
                    if *leader >= 1.0 {
                        q.fill_circle(d.0 as f32, d.1 as f32, 5.5, Color(CASING, 0.9));
                        q.fill_circle(d.0 as f32, d.1 as f32, 4.0, Color(acc, 1.0));
                    }
                }
                let sc = (0.92 + 0.08 * s) as f32;
                let card = rf(g.card);
                let (ax, ay) = match g.notch {
                    Some(n) => (n.0 as f32, n.1 as f32),
                    None => (card.x + card.w / 2.0, card.y + card.h / 2.0),
                };
                let q2 = p.sub((l.alpha * s) as f32, -ox as f32, -oy as f32, 1.0);
                q2.transform(sc, ax, ay, 0.0, 0.0);
                q2.shadow(card, 12.0, 1.2);
                q2.fill_round(card, 12.0, Color(CARD_FILL, 0.95));
                if let Some(n) = g.notch {
                    let (nx, ny) = (n.0, n.1);
                    let tri: Vec<P> = match g.side {
                        draw::Side::Below => vec![(nx, ny + 1.0), (nx - 9.0, g.card.y + 0.5), (nx + 9.0, g.card.y + 0.5)],
                        draw::Side::Above => vec![(nx, ny - 1.0), (nx - 9.0, g.card.b() - 0.5), (nx + 9.0, g.card.b() - 0.5)],
                        draw::Side::Right => vec![(nx + 1.0, ny), (g.card.x + 0.5, ny - 9.0), (g.card.x + 0.5, ny + 9.0)],
                        draw::Side::Left => vec![(nx - 1.0, ny), (g.card.r() - 0.5, ny - 9.0), (g.card.r() - 0.5, ny + 9.0)],
                    };
                    q2.fill_poly(&tri, Color(CARD_FILL, 0.95))?;
                }
                q2.stroke_round(card.inflate(-0.5), 11.5, Color(0xFFFFFF, 0.10), 1.0);
                // A short accent bar, then the title and the body.
                q2.fill_round(RectF::new(card.x + 7.0, card.y + 13.0, 3.0, (card.h - 26.0).max(8.0)), 1.5, Color(acc, 0.95));
                let inner = CALLOUT_MAX_W - 32.0;
                let tt = p.g.text(title, 14.0, SEMIBOLD, inner, true, 80.0)?;
                q2.text(&tt, card.x + 16.0, card.y + 14.0, Color(0xFFFFFF, 1.0));
                if !body.is_empty() {
                    let bt = p.g.text(body, 12.5, REGULAR, inner, true, 120.0)?;
                    q2.text(&bt, card.x + 16.0, card.y + 14.0 + tt.h + 4.0, Color(BODY_INK, 0.86));
                }
                q2.reset();
            }
            Piece::Badge { corner, rot, n, state, s } => {
                draw_badge(&q, *corner, *rot, *n, *state, *s, warm)?;
            }
            Piece::Pill { at, text, rise } => {
                let q2 = p.sub((l.alpha * rise) as f32, -ox as f32, (-oy + 4.0 * (1.0 - rise)) as f32, 1.0);
                draw_pill_label(&q2, text, at.0 as f32, at.1 as f32, acc)?;
            }
            Piece::Card { r, title, body, newest, s } => {
                // Light grey, rounded, big text; slides 8 DIP in from the window side.
                let q2 = p.sub((l.alpha * s) as f32, (-ox + 8.0 * (1.0 - s)) as f32, -oy as f32, 1.0);
                let card = rf(*r);
                q2.shadow(card, 14.0, 1.0);
                q2.fill_round(card, 14.0, Color(CARD_FILL_LIGHT, 0.97));
                q2.stroke_round(card.inflate(-0.5), 13.5, Color(0x000000, 0.06), 1.0);
                let inner = crate::cards::WIDTH as f32 - 36.0;
                let tt = p.g.text(title, 16.0, SEMIBOLD, inner, true, 90.0)?;
                q2.text(&tt, card.x + 18.0, card.y + 14.0, Color(CARD_INK, 1.0));
                if !body.is_empty() {
                    let bt = p.g.text(body, 14.0, REGULAR, inner, true, 220.0)?;
                    q2.text(&bt, card.x + 18.0, card.y + 14.0 + tt.h + 6.0, Color(CARD_BODY_INK, 0.92));
                }
                if *newest {
                    q2.fill_circle(card.x + card.w - 14.0, card.y + 14.0, 4.0, Color(0x000000, 0.9));
                }
                q2.reset();
            }
            Piece::Dot { at, a } => {
                q.fill_circle(at.0 as f32, at.1 as f32, 2.6, Color(CASING, (0.7 * a) as f32));
                q.fill_circle(at.0 as f32, at.1 as f32, 1.7, Color(acc, (*a / 0.55).min(1.0) as f32));
            }
        }
    }
    p.reset();
    Ok(())
}

/// A label pill: 26 high, glass, an accent dot, 12.5 text.
fn draw_pill_label(p: &Pen, text: &str, x: f32, y: f32, acc: u32) -> Result<()> {
    let t = p.g.text(text, 12.5, MEDIUM, 300.0, false, 40.0)?;
    let r = RectF::new(x, y, t.w.ceil() + 34.0, LABEL_PILL_H);
    let rad = LABEL_PILL_H / 2.0;
    p.shadow(r, rad, 0.8);
    p.fill_round(r, rad, Color(CARD_FILL, 0.92));
    p.stroke_round(r.inflate(-0.5), rad - 0.5, Color(0xFFFFFF, 0.10), 1.0);
    p.fill_circle(r.x + 13.0, r.y + rad, 3.0, Color(acc, 1.0));
    p.text(&t, r.x + 22.0, r.y + (LABEL_PILL_H - t.h) / 2.0, Color(BODY_INK, 1.0));
    Ok(())
}

/// The step badge: the drop at 1.3x, its corner on the target's corner,
/// rotated `rot`, the number upright in the body.
pub fn draw_badge(p: &Pen, corner: P, rot: f64, n: u32, state: StepState, s: f64, warm: bool) -> Result<()> {
    let geo = drop_geometry(&p.g.d2d)?;
    let k = (draw::BADGE_SCALE * s) as f32;
    let (sn, cs) = (rot as f32).to_radians().sin_cos();
    let (cx, cy) = (corner.0 as f32, corner.1 as f32);
    let m: Mat = [k * cs, k * sn, -k * sn, k * cs, cx, cy];
    let acc = accent(warm);
    let fade = s.clamp(0.0, 1.0) as f32;
    let q = p.sub(fade.min(1.0), 0.0, 0.0, 1.0);
    let (dc, dcy) = (DROP_C, DROP_C);
    let alpha = if state == StepState::Upcoming { 0.55 } else { 1.0 };
    q.set_m(m);
    if state == StepState::Current {
        // A 22% halo.
        let halo = q.radial(&[(0.0, acc, 0.22), (0.6, acc, 0.12), (1.0, acc, 0.0)], dc, dcy, DROP_R * 2.0, 0.0, 0.0)?;
        q.fill_ellipse_with(dc, dcy, DROP_R * 2.0, &halo);
    }
    // Soft shadow.
    q.fill_circle(dc, dcy + 1.2, DROP_R + 1.4, Color(0, 0.16 * alpha));
    // SAFETY: drawing on our target.
    unsafe {
        match state {
            StepState::Done => {
                q.rt.FillGeometry(&geo, q.solid(Color(0xFFFFFF, 1.0)), None::<&ID2D1Brush>);
                q.rt.DrawGeometry(&geo, q.solid(Color(acc, 0.9)), 1.2, None::<&ID2D1StrokeStyle>);
            }
            _ => {
                let body = Tone::Working.body(warm);
                let fill = q.gradient(
                    &[(0.0, body[0].0, alpha), (0.5, body[1].0, alpha), (1.0, body[2].0, alpha)],
                    -3.0,
                    -3.0,
                    25.0,
                    25.0,
                )?;
                q.rt.FillGeometry(&geo, &fill, None::<&ID2D1Brush>);
                q.rt.DrawGeometry(&geo, q.solid(Color(0x0B1020, 0.16)), 2.0, None::<&ID2D1StrokeStyle>);
                q.rt.DrawGeometry(&geo, q.solid(Color(0xFFFFFF, 0.95)), 1.3, None::<&ID2D1StrokeStyle>);
            }
        }
    }
    // The number, upright, at the body's centre.
    let c = draw::badge_centre(corner, rot);
    let (bx, by) = (
        cx + (c.0 as f32 - cx) * s as f32,
        cy + (c.1 as f32 - cy) * s as f32,
    );
    q.reset();
    let t = q.g.centred(&n.to_string(), 11.0 * s.max(0.6) as f32, SEMIBOLD, 30.0)?;
    let ink = if state == StepState::Done { acc } else { 0xFFFFFF };
    q.text(&t, bx - 15.0, by - t.h / 2.0, Color(ink, 1.0));
    p.reset();
    Ok(())
}

/// The spotlight's dim: the whole monitor at `dim` (#0A0F1A) with a rounded
/// hole (`hole`, monitor DIPs). Drawn once; the overlay fades it by window
/// alpha only.
pub fn draw_spot(p: &Pen, w: f32, h: f32, hole: Option<R>, dim: f32) -> Result<()> {
    let Some(hr) = hole else {
        p.fill_rect(RectF::new(0.0, 0.0, w, h), Color(0x0A0F1A, dim));
        return Ok(());
    };
    let r = rf(hr);
    let rad = (draw::HOLE_RADIUS as f32).min(r.w / 2.0).min(r.h / 2.0);
    // SAFETY: building and drawing our own geometry (two figures, alternate fill).
    unsafe {
        let g = p.g.d2d.CreatePathGeometry()?;
        let sink = g.Open()?;
        sink.BeginFigure(v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(v2(w, 0.0));
        sink.AddLine(v2(w, h));
        sink.AddLine(v2(0.0, h));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
        let arc = |x: f32, y: f32| D2D1_ARC_SEGMENT {
            point: v2(x, y),
            size: D2D_SIZE_F { width: rad, height: rad },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        };
        sink.BeginFigure(v2(x0 + rad, y0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(v2(x1 - rad, y0));
        sink.AddArc(&arc(x1, y0 + rad));
        sink.AddLine(v2(x1, y1 - rad));
        sink.AddArc(&arc(x1 - rad, y1));
        sink.AddLine(v2(x0 + rad, y1));
        sink.AddArc(&arc(x0, y1 - rad));
        sink.AddLine(v2(x0, y0 + rad));
        sink.AddArc(&arc(x0 + rad, y0));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        p.rt.FillGeometry(&g, p.solid(Color(0x0A0F1A, dim)), None::<&ID2D1Brush>);
    }
    Ok(())
}
