//! PNG frames of the draw toolkit (`--ui-demo-png`): every primitive in
//! clean (light app) and marker (dark app) style, the spotlight, enter key
//! frames. Synthetic renders over a mock app, never a screenshot.

use std::path::Path;

use windows::core::Result;

use super::draw::{Marks, R};
use super::render::marks::{self as rm, MarksView};
use super::render::{self, Color, Pen, RectF};
use crate::drawline::{Anchor, DrawNote, Shape, Style};

pub const SCREEN: (f32, f32) = (1280.0, 800.0);
const MON: [f64; 4] = [0.0, 0.0, 1280.0, 800.0];

/// The mock app's parts the marks point at.
pub struct App {
    pub export: R,
    pub month: R,
    pub total: R,
    pub date: R,
    pub list: R,
    pub row2: R,
    pub search: R,
}

/// A mock app (a report tool): title bar, toolbar buttons, a dropdown, a
/// table with a total, a date field.
pub fn app(p: &Pen, dark: bool) -> App {
    let (bg, win, bar, line, ink, btn, accent) = if dark {
        (0x1B1D22, 0x25282F, 0x2D3038, 0x3A3E48, 0xC9CED8, 0x343844, 0x4C7BD9)
    } else {
        (0xDDE3EA, 0xFFFFFF, 0xF3F4F6, 0xE3E6EA, 0x3B4250, 0xF1F3F6, 0x3A6FD8)
    };
    let (w, h) = SCREEN;
    p.fill_rect(RectF::new(0.0, 0.0, w, h), Color(bg, 1.0));
    let r = RectF::new(110.0, 120.0, w - 220.0, h - 170.0);
    p.fill_round(r.offset(0.0, 8.0).inflate(4.0), 12.0, Color(0, 0.10));
    p.fill_round(r, 9.0, Color(win, 1.0));
    p.fill_round(RectF::new(r.x, r.y, r.w, 38.0), 9.0, Color(bar, 1.0));
    p.fill_rect(RectF::new(r.x, r.y + 28.0, r.w, 10.0), Color(bar, 1.0));
    let label = |x: f32, y: f32, s: &str, size: f32, c: u32| {
        if let Ok(t) = p.g.text(s, size, render::MEDIUM, 400.0, false, 40.0) {
            p.text(&t, x, y, Color(c, 1.0));
        }
    };
    label(r.x + 16.0, r.y + 11.0, "Monthly report", 12.5, ink);
    // Toolbar.
    let mut bx = r.x + 16.0;
    let mut rects = Vec::new();
    for (s, wd) in [("Run", 64.0), ("Export", 84.0), ("Share", 74.0)] {
        let b = RectF::new(bx, r.y + 52.0, wd, 30.0);
        p.fill_round(b, 6.0, Color(btn, 1.0));
        p.stroke_round(b.inflate(-0.5), 6.0, Color(line, 1.0), 1.0);
        label(b.x + 14.0, b.y + 7.0, s, 12.5, ink);
        rects.push(b);
        bx += wd + 8.0;
    }
    // Search box.
    let search = RectF::new(r.x + r.w - 236.0, r.y + 52.0, 220.0, 30.0);
    p.fill_round(search, 6.0, Color(btn, 1.0));
    p.stroke_round(search.inflate(-0.5), 6.0, Color(line, 1.0), 1.0);
    label(search.x + 12.0, search.y + 7.0, "Search", 12.5, 0x8C919C);
    // Month dropdown.
    label(r.x + 16.0, r.y + 106.0, "Month", 12.0, 0x8C919C);
    let month = RectF::new(r.x + 16.0, r.y + 126.0, 180.0, 32.0);
    p.fill_round(month, 6.0, Color(btn, 1.0));
    p.stroke_round(month.inflate(-0.5), 6.0, Color(line, 1.0), 1.0);
    label(month.x + 12.0, month.y + 8.0, "November 2026", 12.5, ink);
    label(month.x + month.w - 22.0, month.y + 7.0, "\u{2304}", 12.5, ink);
    // Date field.
    label(r.x + 220.0, r.y + 106.0, "Due date", 12.0, 0x8C919C);
    let date = RectF::new(r.x + 220.0, r.y + 126.0, 150.0, 32.0);
    p.fill_round(date, 6.0, Color(btn, 1.0));
    p.stroke_round(date.inflate(-0.5), 6.0, Color(line, 1.0), 1.0);
    label(date.x + 12.0, date.y + 8.0, "30 Dec 2026", 12.5, ink);
    // A table.
    let tx = r.x + 16.0;
    let ty = r.y + 186.0;
    let tw = r.w - 32.0;
    p.fill_rect(RectF::new(tx, ty, tw, 30.0), Color(bar, 1.0));
    for (i, s) in ["Item", "Qty", "Amount"].iter().enumerate() {
        label(tx + 12.0 + [0.0, 420.0, 640.0][i], ty + 8.0, s, 12.0, 0x8C919C);
    }
    let rows = ["Fuel", "Tyres", "Meals", "Repairs", "Insurance", "Parking"];
    let mut row2 = RectF::default();
    for (i, s) in rows.iter().enumerate() {
        let y = ty + 30.0 + i as f32 * 34.0;
        p.fill_rect(RectF::new(tx, y + 33.0, tw, 1.0), Color(line, 1.0));
        label(tx + 12.0, y + 9.0, s, 12.5, ink);
        label(tx + 432.0, y + 9.0, &format!("{}", 3 + i * 2), 12.5, ink);
        label(tx + 652.0, y + 9.0, &format!("{},{}00.00", 12 + i * 7, i), 12.5, ink);
        if i == 1 {
            row2 = RectF::new(tx + 4.0, y + 2.0, tw - 8.0, 30.0);
        }
    }
    let ty2 = ty + 30.0 + rows.len() as f32 * 34.0 + 10.0;
    label(tx + 520.0, ty2 + 4.0, "Total", 12.5, ink);
    let total = RectF::new(tx + 646.0, ty2, 108.0, 26.0);
    if let Ok(t) = p.g.text("118,500.00", 13.5, render::SEMIBOLD, 200.0, false, 40.0) {
        p.text(&t, total.x + 6.0, total.y + 4.0, Color(ink, 1.0));
    }
    let _ = accent;
    let rr = |r: RectF| R::new(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
    App {
        export: rr(rects[1]),
        month: rr(month),
        total: rr(total),
        date: rr(date),
        list: rr(RectF::new(tx, ty, tw, 30.0 + rows.len() as f32 * 34.0)),
        row2: rr(row2),
        search: rr(search),
    }
}

fn at(r: R) -> Anchor {
    Anchor { rect: [r.x, r.y, r.w, r.h], hwnd: 1, win: [110.0, 120.0, 1060.0, 630.0], sel: None }
}

fn put(m: &mut Marks, shape: Shape, style: Style, born: f64) {
    let id = m.list.len() as u32 + 1;
    m.add(DrawNote { id, shape, style, ttl: Some(600), guide: true }, born, MON);
}

/// Every primitive on the mock app, `t` seconds after each was drawn.
pub fn sheet_marks(a: &App, style: Style, t: f64) -> Marks {
    let mut m = Marks::default();
    let born = 10.0 - t;
    put(&mut m, Shape::Highlight { at: at(a.total), text: String::new() }, style, born);
    put(&mut m, Shape::Circle { at: at(R::new(774.0, 512.0, 80.0, 22.0)), text: String::new() }, style, born);
    put(&mut m, Shape::Underline { at: at(R::new(a.row2.x + 8.0, a.row2.y + 6.0, 40.0, 18.0)) }, style, born);
    put(
        &mut m,
        Shape::Arrow {
            from: Some(Anchor::point(720.0, 262.0, 1, [110.0, 120.0, 1060.0, 630.0])),
            to: at(a.search),
            bend: None,
            text: "Type the name here".into(),
        },
        style,
        born,
    );
    put(&mut m, Shape::Step { at: at(a.month), n: 1, label: "Pick the month".into() }, style, born - 0.3);
    put(&mut m, Shape::Step { at: at(a.date), n: 2, label: String::new() }, style, born - 0.2);
    put(&mut m, Shape::Step { at: at(a.export), n: 3, label: String::new() }, style, born);
    put(&mut m, Shape::Path { steps: vec![1, 2, 3] }, style, born);
    put(&mut m, Shape::Label { at: at(R::new(134.0, 476.0, 70.0, 22.0)), text: "Renews in March".into() }, style, born);
    let ink: Vec<(f64, f64)> = (0..24)
        .map(|i| {
            let k = i as f64 / 23.0;
            (760.0 + 200.0 * k, 676.0 + 8.0 * (k * 9.0).sin())
        })
        .collect();
    put(&mut m, Shape::Ink { points: ink, at: at(a.list) }, style, born);
    put(
        &mut m,
        Shape::Callout { at: at(a.row2), title: "Tyres went up 40%".into(), body: "Two new sets fitted in November.".into() },
        style,
        born,
    );
    m
}

pub fn draw_marks(p: &Pen, m: &Marks, now: f64, reduce: bool) -> Result<()> {
    let v = MarksView { marks: m.in_z_order(), now, reduce, mon: MON, scale: 1.0, warm: false };
    let pieces = rm::layout(p.g, &v)?;
    rm::draw_pieces(p, &pieces, 0.0, 0.0, v.warm)
}

/// Spotlight frame: dim with a hole on the month list, its ring and callout,
/// the step badge.
pub fn spotlight(p: &Pen, dark: bool, t: f64) -> Result<()> {
    let a = app(p, dark);
    let mut m = Marks::default();
    let born = 10.0 - t;
    put(
        &mut m,
        Shape::Spotlight {
            at: at(a.month),
            title: "Open this list".into(),
            body: "Pick the month you want the report for, then press Run.".into(),
            dim: 0.48,
        },
        Style::Clean,
        born,
    );
    put(&mut m, Shape::Step { at: at(a.month), n: 2, label: String::new() }, Style::Clean, born);
    let hole = super::draw::hole(a.month);
    let k = super::anim::ease_out(super::anim::progress(t, super::anim::Motion::SPOT_DIM_IN));
    let q = p.sub(k as f32, 0.0, 0.0, 1.0);
    rm::draw_spot(&q, SCREEN.0, SCREEN.1, Some(hole), 0.48)?;
    draw_marks(p, &m, 10.0, false)
}

pub fn write(dir: &Path) -> (Vec<String>, usize) {
    type F = Box<dyn Fn(&Pen) -> Result<()>>;
    let sheet = |style: Style, dark: bool, t: f64| -> F {
        Box::new(move |p: &Pen| {
            let a = app(p, dark);
            let m = sheet_marks(&a, style, t);
            draw_marks(p, &m, 10.0, false)
        })
    };
    let frames: Vec<(&str, f32, F)> = vec![
        ("20-draw-clean-light-1x.png", 1.0, sheet(Style::Clean, false, 5.0)),
        ("21-draw-marker-dark-1x.png", 1.0, sheet(Style::Marker, true, 5.0)),
        ("22-draw-clean-light-2x.png", 2.0, sheet(Style::Clean, false, 5.0)),
        ("23-draw-marker-dark-2x.png", 2.0, sheet(Style::Marker, true, 5.0)),
        ("24-draw-enter-120ms-light-1x.png", 1.0, sheet(Style::Clean, false, 0.12)),
        ("25-draw-enter-220ms-dark-1x.png", 1.0, sheet(Style::Marker, true, 0.22)),
        ("26-spotlight-light-1x.png", 1.0, Box::new(|p| spotlight(p, false, 2.0))),
        ("27-spotlight-dark-2x.png", 2.0, Box::new(|p| spotlight(p, true, 2.0))),
        ("28-spotlight-enter-150ms-light-1x.png", 1.0, Box::new(|p| spotlight(p, false, 0.15))),
        ("30-motion-orb-light-1x.png", 1.0, Box::new(|p| motion_orb(p, false))),
        ("31-motion-orb-dark-2x.png", 2.0, Box::new(|p| motion_orb(p, true))),
        ("32-motion-pill-light-1x.png", 1.0, Box::new(|p| motion_pill(p, false))),
        ("33-motion-pill-dark-2x.png", 2.0, Box::new(|p| motion_pill(p, true))),
        ("34-motion-toasts-light-1x.png", 1.0, Box::new(|p| motion_toasts(p, false))),
        ("35-motion-toasts-dark-2x.png", 2.0, Box::new(|p| motion_toasts(p, true))),
    ];
    let mut out = Vec::new();
    let mut failed = 0;
    for (name, scale, f) in frames {
        let path = dir.join(name);
        match render::png(&path, SCREEN.0, SCREEN.1, scale, |p| f(p)) {
            Ok(()) => out.push(path.to_string_lossy().into_owned()),
            Err(e) => {
                eprintln!("{name}: {e}");
                failed += 1;
            }
        }
    }
    (out, failed)
}

// ------------------------------------------------------------------ UI motion key frames

fn backdrop(p: &Pen, dark: bool) {
    let c = if dark { 0x1B2029 } else { 0xE4E8EE };
    p.fill_rect(RectF::new(0.0, 0.0, SCREEN.0, SCREEN.1), Color(c, 1.0));
}

fn caption(p: &Pen, dark: bool, x: f32, y: f32, s: &str) -> Result<()> {
    let t = p.g.text(s, 12.0, render::MEDIUM, 400.0, false, 30.0)?;
    p.text(&t, x, y, Color(if dark { 0xAEB6C4 } else { 0x4A5260 }, 1.0));
    Ok(())
}

/// The orb: every state, a Thinking-to-Working colour crossfade, the
/// listening ring at four mic levels.
fn motion_orb(p: &Pen, dark: bool) -> Result<()> {
    use super::anim::{self, OrbState};
    use render::{OrbMotion, OrbView};
    backdrop(p, dark);
    let states = [
        OrbState::Idle,
        OrbState::Listening,
        OrbState::Thinking,
        OrbState::Working,
        OrbState::Speaking,
        OrbState::Waiting,
        OrbState::Error,
        OrbState::Done,
    ];
    caption(p, dark, 40.0, 40.0, "States")?;
    for (i, st) in states.iter().enumerate() {
        let (cx, cy) = (100.0 + i as f32 * 145.0, 140.0);
        let pose = anim::orb_pose(*st, 1.0, 0.0, 0.5, false);
        render::draw_orb(p, cx, cy, &OrbView { state: *st, pose })?;
        caption(p, dark, cx - 30.0, cy + 60.0, st.word())?;
    }
    caption(p, dark, 40.0, 290.0, "Colour crossfade, Waiting to Done (240 ms)")?;
    for (i, k) in [0.0f32, 0.25, 0.5, 0.75, 1.0].iter().enumerate() {
        let (cx, cy) = (100.0 + i as f32 * 145.0, 390.0);
        let pose = anim::orb_pose(OrbState::Done, 1.0, 0.0, 0.0, false);
        let m = OrbMotion { from: Some((OrbState::Waiting, *k)), ring: None, reduce: false, rec: None, ..Default::default() };
        render::draw_orb_m(p, cx, cy, &OrbView { state: OrbState::Done, pose }, &m)?;
        caption(p, dark, cx - 20.0, cy + 60.0, &format!("{:.0} ms", k * 240.0))?;
    }
    caption(p, dark, 40.0, 540.0, "Listening ring from the mic level")?;
    for (i, lv) in [0.05f32, 0.35, 0.7, 1.0].iter().enumerate() {
        let (cx, cy) = (100.0 + i as f32 * 145.0, 650.0);
        let pose = anim::orb_pose(OrbState::Listening, 1.0, 0.0, *lv as f64, false);
        let m = OrbMotion { from: None, ring: Some((*lv, 1.0)), reduce: false, rec: None, ..Default::default() };
        render::draw_orb_m(p, cx, cy, &OrbView { state: OrbState::Listening, pose }, &m)?;
        caption(p, dark, cx - 24.0, cy + 66.0, &format!("level {lv:.2}"))?;
    }
    Ok(())
}

/// The task pill (width spring, step slide, shimmer, hairline), the word
/// fade of a subtitle and the confirm pill's countdown ring.
fn motion_pill(p: &Pen, dark: bool) -> Result<()> {
    use render::{BarMotion, BarView, PillView, SubView};
    backdrop(p, dark);
    let bar = |title: &str, step: &str| BarView {
        title: title.into(),
        step: step.into(),
        stop: true,
        stop_hover: false,
        stop_pressed: false,
        warning: None,
        rec: None,
    };
    let v = bar("Monthly report", "step 3 of 7 \u{00B7} typing the month");
    let full = render::task_w(p.g, &v)?;
    caption(p, dark, 40.0, 30.0, "Width spring (220 ms): 70%, 100%, overshoot")?;
    for (i, f) in [0.7f32, 1.0, 1.04].iter().enumerate() {
        let m = BarMotion { w: Some(full * f), progress: Some(3.0 / 7.0), ..Default::default() };
        render::draw_bar_m(p, &v, 40.0, 60.0 + i as f32 * 48.0, &m)?;
    }
    caption(p, dark, 40.0, 220.0, "Step text: old slides up, new comes from below")?;
    for (i, k) in [0.15f32, 0.45, 0.8].iter().enumerate() {
        let m = BarMotion { old_step: Some(("opening Excel".into(), *k)), ..Default::default() };
        render::draw_bar_m(p, &bar("Monthly report", "typing the month"), 40.0, 250.0 + i as f32 * 48.0, &m)?;
    }
    caption(p, dark, 40.0, 410.0, "Working shimmer and the step hairline")?;
    for (i, ph) in [0.25f32, 0.6].iter().enumerate() {
        let m = BarMotion { shimmer: Some(*ph), progress: Some(3.0 / 7.0), ..Default::default() };
        render::draw_bar_m(p, &v, 40.0, 440.0 + i as f32 * 48.0, &m)?;
    }
    caption(p, dark, 700.0, 30.0, "Subtitle words fade in (120 ms, 30 ms apart)")?;
    let sv = SubView { text: "The total for November is 118,500 rupees".into(), user: false };
    for (i, t) in [0.05f64, 0.15, 0.3, 1.0].iter().enumerate() {
        render::draw_sub_m(p, &sv, 700.0, 60.0 + i as f32 * 56.0, Some(*t))?;
    }
    caption(p, dark, 700.0, 300.0, "Confirm: countdown ring (rose in the last 3 s)")?;
    for (i, (secs, left)) in [(10u64, 1.0f32), (5, 0.5), (2, 0.2)].iter().enumerate() {
        let v = PillView {
            line: "click #14 \u{201C}Send\u{201D}".into(),
            reason: "the button says Send".into(),
            secs: *secs,
            left: *left,
            hover: None,
            pressed: None,
        };
        render::draw_pill(p, &v, 700.0, 330.0 + i as f32 * 100.0)?;
    }
    Ok(())
}

/// Job toasts: three stacked, then one sliding in.
fn motion_toasts(p: &Pen, dark: bool) -> Result<()> {
    use super::toast::{Tone, Toasts};
    backdrop(p, dark);
    let h = render::TOAST_H as f64;
    let mut t = Toasts::default();
    t.add(Tone::Done, "Job: tidy the Downloads folder", "Done: 14 files moved", 0.0, 60.0);
    t.add(Tone::NeedsYou, "Job: send the summary", "Click Yes on the confirm pill", 1.0, 60.0);
    t.add(Tone::Working, "Job: monthly report", "typing the November totals", 2.0, 60.0);
    caption(p, dark, 40.0, 30.0, "Settled stack: newest on top, older ones smaller and fainter")?;
    let poses = t.poses(5.0, h, false);
    for (x, pose) in t.list.iter().zip(&poses).rev() {
        render::draw_toast(p, x, pose, 40.0, 70.0, false)?;
    }
    caption(p, dark, 420.0, 30.0, "A new card entering (90 ms of 220 ms)")?;
    let mut t2 = t.clone();
    t2.add(Tone::Failed, "Job: book the room", "Could not find the Rooms tab", 5.0, 60.0);
    let poses = t2.poses(5.09, h, false);
    for (x, pose) in t2.list.iter().zip(&poses).rev() {
        render::draw_toast(p, x, pose, 420.0, 70.0, false)?;
    }
    caption(p, dark, 800.0, 30.0, "Leaving (80 ms of 160 ms)")?;
    let mut t3 = t.clone();
    for x in t3.list.iter_mut() {
        if x.tone == Tone::Done {
            x.exit = Some(5.0);
        }
    }
    let poses = t3.poses(5.08, h, false);
    for (x, pose) in t3.list.iter().zip(&poses).rev() {
        render::draw_toast(p, x, pose, 800.0, 70.0, false)?;
    }
    Ok(())
}
