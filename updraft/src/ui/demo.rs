//! `--ui-demo` and `--ui-demo-png DIR`: the overlay on its own, for looking
//! at the UI without a task, a capture, a network call or a model.
//!
//! - `--ui-demo` runs the real overlay windows with a scripted story (the orb
//!   and task pill appear, the orb thinks, the pointer glides to points with
//!   ripples and labels, subtitles show what Updraft says, Live listens, the
//!   confirm pill appears and times out, the box opens) and exits after
//!   about 14 s.
//! - `--ui-demo-png DIR` renders the same drawing code offscreen into PNG
//!   files (synthetic renders over a mock desktop, never a screenshot).

use std::path::Path;

use windows::core::Result;

use super::anim::{self, OrbState, Tone};
use super::render::{
    self, BarView, BoxView, Btn, Color, CursorView, OrbView, Pen, PillView, RectF, SubView, place, theme,
};

const SCREEN: (f32, f32) = (1280.0, 800.0);

/// A mock desktop: a window with a title bar, a toolbar and lines of text.
fn backdrop(p: &Pen, w: f32, h: f32, dark: bool) {
    let (bg, win, bar, line, accent) = if dark {
        (0x202329, 0x2B2E36, 0x33363F, 0x3E424C, 0x4C7BD9)
    } else {
        (0xDDE3EA, 0xFFFFFF, 0xF3F4F6, 0xE3E6EA, 0x3A6FD8)
    };
    p.fill_rect(RectF::new(0.0, 0.0, w, h), Color(bg, 1.0));
    let r = RectF::new(90.0, 70.0, w - 180.0, h - 160.0);
    p.fill_round(r.offset(0.0, 8.0).inflate(4.0), 12.0, Color(0, 0.10));
    p.fill_round(r, 9.0, Color(win, 1.0));
    p.fill_round(RectF::new(r.x, r.y, r.w, 36.0), 9.0, Color(bar, 1.0));
    p.fill_rect(RectF::new(r.x, r.y + 26.0, r.w, 10.0), Color(bar, 1.0));
    for (i, word) in [44.0, 40.0, 38.0, 46.0, 34.0].iter().enumerate() {
        p.fill_round(RectF::new(r.x + 16.0 + i as f32 * 64.0, r.y + 12.0, *word, 12.0), 3.0, Color(line, 1.0));
    }
    for i in 0..14 {
        let lw = [0.82, 0.64, 0.74, 0.5, 0.9, 0.7, 0.6][i % 7] * (r.w - 380.0);
        p.fill_round(RectF::new(r.x + 40.0, r.y + 70.0 + i as f32 * 30.0, lw, 10.0), 4.0, Color(line, 1.0));
    }
    p.fill_round(RectF::new(r.x + r.w - 300.0, r.y + 70.0, 240.0, 160.0), 8.0, Color(accent, 0.18));
    p.fill_round(RectF::new(r.x + r.w - 300.0, r.y + 260.0, 110.0, 34.0), 17.0, Color(accent, 1.0));
}

/// The drop in flight on glide `g` at `t` s (the demo's DIPs are its pixels):
/// its lean and the dotted trail, as the overlay draws them.
fn fly(v: &mut CursorView, g: &anim::Glide, t: f64) {
    let (_, vel) = g.state(t);
    let (tilt, k) = anim::fly_pose(vel, g.leg_progress(t));
    v.tilt = tilt as f32;
    v.fly = k as f32;
    let pts = g.trail(t, 1.0);
    let n = pts.len();
    v.trail = pts
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            let (d, a) = anim::trail_dot(i, n);
            (x as f32, y as f32, d as f32, a as f32)
        })
        .collect();
}

/// The pointer at `tip` with its label placed as the overlay places it.
fn cursor_at(p: &Pen, tip: (f32, f32), label: &str, tone: Tone, extra: impl FnOnce(&mut CursorView)) -> Result<()> {
    let mut v = CursorView::new(tip, tone, false);
    if !label.is_empty() {
        let text = anim::label_cut(label);
        let (lw, lh) = render::label_size(p.g, &text)?;
        let ((lx, ly), _) = anim::label_place(
            (tip.0 as f64, tip.1 as f64),
            (lw as f64, lh as f64),
            (0.0, 0.0, SCREEN.0 as f64, SCREEN.1 as f64),
        );
        v.label = Some((text, (lx as f32, ly as f32), 1.0));
    }
    extra(&mut v);
    render::draw_cursor(p, &v)
}

/// What the top of the screen shows.
struct Top<'a> {
    orb: OrbState,
    t: f64,
    level: f64,
    title: &'a str,
    step: &'a str,
    stop: bool,
    warning: Option<&'a str>,
    pill: Option<PillView>,
    sub: Option<(&'a str, bool)>,
}

impl Default for Top<'_> {
    fn default() -> Self {
        Top {
            orb: OrbState::Working,
            t: 0.4,
            level: 0.0,
            title: "",
            step: "",
            stop: true,
            warning: None,
            pill: None,
            sub: None,
        }
    }
}

/// The orb, the task pill, the confirm pill and the subtitles, stacked at
/// the top centre as the overlay stacks them.
fn top(p: &Pen, v: Top) -> Result<()> {
    let (cx, cy) = place::orb(SCREEN.0);
    let pose = anim::orb_pose(v.orb, v.t, 0.0, v.level, false);
    render::draw_orb(p, cx, cy, &OrbView { state: v.orb, pose })?;
    let mut bar_h = 0.0;
    if !v.title.is_empty() || v.warning.is_some() {
        let bar = BarView {
            title: v.title.into(),
            step: v.step.into(),
            stop: v.stop,
            stop_hover: false,
            stop_pressed: false,
            warning: v.warning.map(str::to_string),
            rec: None,
        };
        let (w, h) = render::bar_size(p.g, &bar)?;
        bar_h = h;
        let x = (SCREEN.0 - w) / 2.0;
        if v.title.is_empty() && !v.stop {
            render::draw_warning(p, v.warning.unwrap_or(""), x, place::bar_top(), w)?;
        } else {
            render::draw_bar(p, &bar, x, place::bar_top())?;
        }
    }
    let pill = v.pill.is_some();
    if let Some(pv) = v.pill {
        let (x, y) = place::pill(SCREEN.0, bar_h);
        render::draw_pill(p, &pv, x, y)?;
    }
    if let Some((text, user)) = v.sub {
        let sv = SubView {
            text: text.into(),
            user,
        };
        render::draw_sub(p, &sv, (SCREEN.0 - render::SUB_MAX_W) / 2.0, place::sub_top(bar_h, pill))?;
    }
    Ok(())
}

fn card(p: &Pen, text: &str, accent: u32) -> Result<()> {
    let max_h = place::card_max_h(SCREEN.1);
    let (w, h) = render::card_size(p.g, text, max_h)?;
    let (x, y) = place::card(SCREEN.0, SCREEN.1, w, h);
    render::draw_card(p, text, x, y, max_h, accent)
}

fn boxed(p: &Pen, typed: &str, status: &str, dy: f32) -> Result<()> {
    let (x, y) = place::boxed(SCREEN.0, SCREEN.1);
    let y = y + dy;
    // The real box is a window with Windows 11 rounded corners and shadow.
    let r = RectF::new(x, y, theme::BOX_W, theme::BOX_H);
    p.shadow(r, 8.0, 1.2);
    let inner = p.sub(1.0, x, y, 1.0);
    render::draw_box(
        &inner,
        &BoxView {
            status: status.into(),
            typed: Some(typed.into()),
        },
        theme::BOX_W,
        theme::BOX_H,
    )?;
    p.stroke_round(r.inflate(-0.5), 8.0, Color(theme::BOX_LINE, 1.0), 1.0);
    Ok(())
}

fn frame(dir: &Path, name: &str, scale: f32, dark: bool, draw: impl FnOnce(&Pen) -> Result<()>) -> Result<String> {
    let path = dir.join(name);
    render::png(&path, SCREEN.0, SCREEN.1, scale, |p| {
        backdrop(p, SCREEN.0, SCREEN.1, dark);
        draw(p)
    })?;
    Ok(path.to_string_lossy().into_owned())
}

/// Frame: a typed task at work: orb pulsing, task pill with its step and
/// the stop button, the pointer gliding with its label, a subtitle.
fn working(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Working,
            title: "Calculate 12+30 in the calculator",
            step: "Pressing \u{201C}+\u{201D}",
            sub: Some(("Typing 12 + 30 on the keypad.", false)),
            ..Default::default()
        },
    )?;
    let g = anim::Glide::new((260.0, 560.0), (720.5, 360.5), 0.0, 300, false);
    let tip = g.pos(0.2);
    cursor_at(p, (tip.0 as f32, tip.1 as f32), "Press +", Tone::Working, |v| fly(v, &g, 0.2))
}

/// Frame: Claude thinks: the orb swirls, a light band sweeps the drop.
fn thinking(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Thinking,
            t: 0.5,
            title: "Rename the three screenshots by date",
            step: "Planning the next steps",
            ..Default::default()
        },
    )?;
    cursor_at(p, (560.5, 420.5), "", Tone::Working, |v| v.shimmer = Some(0.45))
}

/// Frame: the click: ripple and squish at the target, a done subtitle.
fn click(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Speaking,
            t: 0.35,
            title: "Save the document",
            step: "Clicking Save",
            sub: Some(("Saved it as Quarterly plan.docx in Documents.", false)),
            ..Default::default()
        },
    )?;
    let tip = (1010.5, 348.5);
    let (s, o) = anim::ripple(0.12).unwrap_or((1.0, 0.0));
    cursor_at(p, tip, "Click Save", Tone::Working, |v| {
        v.ripple = Some((tip.0, tip.1, s as f32, o as f32));
        v.squish = anim::squish(0.06, false) as f32;
    })
}

/// Frame: Live listens, the orb breathes with the voice, the user's words
/// as a dim subtitle.
fn live(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Listening,
            t: 0.2,
            level: 0.7,
            title: "Listening",
            sub: Some(("open the file menu and save it as a PDF", true)),
            ..Default::default()
        },
    )
}

fn pill_view(secs: u64, left: f32, hover: Option<Btn>, pressed: Option<Btn>) -> PillView {
    PillView {
        line: "click #14 \u{201C}Send\u{201D}".into(),
        reason: "the button says Send".into(),
        secs,
        left,
        hover,
        pressed,
    }
}

/// Frame: a risky click waits for the user: amber orb, warning, confirm pill.
fn confirm(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Waiting,
            title: "Reply to Priya",
            step: "Asking first",
            warning: Some("Waiting for you"),
            pill: Some(pill_view(7, 0.7, Some(Btn::Yes), None)),
            sub: Some(("Allow sending this email?", false)),
            ..Default::default()
        },
    )?;
    cursor_at(p, (1000.5, 348.5), "Click Send", Tone::Waiting, |_| {})
}

/// Frame: the warnings, each as it shows (several stacked for review).
fn warnings(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Error,
            t: 2.0,
            stop: false,
            warning: Some("Gemini limit reached for now \u{2013} wait a minute and try again"),
            sub: Some(("Gemini key out of quota. Try again later.", false)),
            ..Default::default()
        },
    )?;
    for (i, (w, title)) in [
        ("Slow connection", "Listening"),
        ("Dry-run: nothing is done", "Delete the old draft"),
        ("Guide: only pointing, nothing is clicked", "Where is export?"),
    ]
    .iter()
    .enumerate()
    {
        let bar = BarView {
            title: title.to_string(),
            step: String::new(),
            stop: true,
            stop_hover: i == 1,
            stop_pressed: false,
            warning: Some(w.to_string()),
            rec: None,
        };
        let (bw, _) = render::bar_size(p.g, &bar)?;
        render::draw_bar(p, &bar, (SCREEN.0 - bw) / 2.0, 260.0 + i as f32 * 100.0)?;
    }
    Ok(())
}

fn marks(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Speaking,
            title: "How do I share this?",
            warning: Some("Guide: only pointing, nothing is clicked"),
            sub: Some(("Three steps, marked on screen.", false)),
            ..Default::default()
        },
    )?;
    {
        use crate::drawline::{Anchor, DrawNote, Shape, Style};
        let mut m = super::draw::Marks::default();
        let at = |x: f64, y: f64, w: f64, h: f64| Anchor { rect: [x, y, w, h], hwnd: 1, win: [0.0; 4], sel: None };
        for (i, (r, l)) in [
            ((962.0, 330.0, 110.0, 34.0), "Click Share"),
            ((620.0, 300.0, 160.0, 30.0), "Pick who can see it"),
            ((250.0, 500.0, 120.0, 30.0), ""),
        ]
        .iter()
        .enumerate()
        {
            let shape = Shape::Step { at: at(r.0, r.1, r.2, r.3), n: i as u32 + 1, label: l.to_string() };
            m.add(DrawNote { id: i as u32 + 1, shape, style: Style::Marker, ttl: Some(600), guide: true }, 5.0, [0.0, 0.0, 1280.0, 800.0]);
        }
        m.add(DrawNote { id: 9, shape: Shape::Path { steps: vec![1, 2, 3] }, style: Style::Marker, ttl: Some(600), guide: true }, 5.0, [0.0, 0.0, 1280.0, 800.0]);
        super::demo_draw::draw_marks(p, &m, 10.0, false)?;
    }
    card(
        p,
        "1. Click Share (top right).\n2. Choose who can see it: anyone with the link, or only the people you add by name.\n3. Copy the link and paste it in your message.",
        Tone::Working.gradient(anim::warm())[1],
    )
}

fn box_frame(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Idle,
            stop: false,
            ..Default::default()
        },
    )?;
    boxed(p, "", "gemini-4-live · Drive · Ctrl+Space, type, Enter. Esc twice stops.", 0.0)?;
    boxed(
        p,
        "rename the three screenshots on my desktop by date",
        "gemini-4-live · Drive · turn 2 · 3.1k in / 120 out tokens · > click #7",
        -140.0,
    )
}

/// Every orb state, on light and dark (the pointer has its own sheet).
fn sheet(p: &Pen) -> Result<()> {
    p.fill_rect(RectF::new(0.0, 0.0, 640.0, 800.0), Color(0xF4F5F7, 1.0));
    p.fill_rect(RectF::new(640.0, 0.0, 640.0, 800.0), Color(0x16181D, 1.0));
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
    for (dark, x0) in [(false, 0.0f32), (true, 640.0)] {
        let ink = if dark { 0xE8EAF0 } else { 0x30343C };
        for (i, st) in states.iter().enumerate() {
            let (col, row) = (i % 4, i / 4);
            let (cx, cy) = (x0 + 90.0 + col as f32 * 150.0, 90.0 + row as f32 * 150.0);
            let pose = anim::orb_pose(*st, 0.45, 0.0, 0.6, false);
            render::draw_orb(p, cx, cy, &OrbView { state: *st, pose })?;
            let t = p.g.text(st.word(), 12.0, render::MEDIUM, 140.0, false, 30.0)?;
            p.text(&t, cx - t.w / 2.0, cy + 42.0, Color(ink, 1.0));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ pointer v4

/// One pointer state for the sheet.
struct PtrState {
    name: &'static str,
    tone: Tone,
    label: &'static str,
    edit: fn(&mut CursorView),
}

/// A trail as the overlay draws it, for a drop flying in from the upper left.
fn sheet_trail(v: &mut CursorView) {
    let (t, k) = anim::fly_pose((900.0, 330.0), 0.55);
    v.tilt = t as f32;
    v.fly = k as f32;
    let n = anim::TRAIL_N;
    let len = (900.0f32).hypot(330.0);
    let dir = (-900.0 / len, -330.0 / len);
    v.trail = (0..n)
        .map(|i| {
            let (d, a) = anim::trail_dot(i, n);
            let s = (i + 1) as f32 * anim::TRAIL_GAP as f32;
            (v.tip.0 + dir.0 * s, v.tip.1 + dir.1 * s, d as f32, a as f32)
        })
        .collect();
}

const PTR_STATES: [PtrState; 8] = [
    PtrState { name: "Idle", tone: Tone::Working, label: "", edit: |_| {} },
    PtrState { name: "Listening", tone: Tone::Working, label: "", edit: |v| v.rings = Some(0.55) },
    PtrState { name: "Thinking", tone: Tone::Working, label: "", edit: |v| v.shimmer = Some(0.45) },
    PtrState { name: "Working", tone: Tone::Working, label: "", edit: sheet_trail },
    PtrState {
        name: "Acting",
        tone: Tone::Working,
        label: "Click Save",
        edit: |v| {
            let (s, o) = anim::ripple(0.10).unwrap_or((1.0, 0.0));
            v.ripple = Some((v.tip.0, v.tip.1, s as f32, o as f32));
            v.squish = anim::squish(0.07, false) as f32;
        },
    },
    PtrState { name: "Asking", tone: Tone::Waiting, label: "Click Send", edit: |_| {} },
    PtrState { name: "Error", tone: Tone::Error, label: "", edit: |_| {} },
    PtrState {
        name: "Done",
        tone: Tone::Done,
        label: "",
        edit: |v| v.burst = anim::burst(0.22, false).map(|(k, o)| (k as f32, o as f32)),
    },
];

const SHEET: (f32, f32) = (1160.0, 520.0);

/// The pointer in every state on four backgrounds (white page, light UI,
/// dark UI, black), corners on the half-DIP grid as the overlay snaps them.
fn pointer_sheet(p: &Pen, warm: bool) -> Result<()> {
    let bands: [(u32, u32); 4] = [(0xFFFFFF, 0x30343C), (0xEEF0F3, 0x30343C), (0x202329, 0xE8EAF0), (0x0B0B0C, 0xE8EAF0)];
    let bh = SHEET.1 / 4.0;
    for (i, (bg, ink)) in bands.iter().enumerate() {
        let y0 = i as f32 * bh;
        p.fill_rect(RectF::new(0.0, y0, SHEET.0, bh), Color(*bg, 1.0));
        for (j, st) in PTR_STATES.iter().enumerate() {
            let x0 = 20.0 + j as f32 * 142.0;
            let tip = (x0 + 58.5, y0 + 40.5);
            let mut v = CursorView::new(tip, st.tone, warm);
            if !st.label.is_empty() {
                let text = anim::label_cut(st.label);
                let (lw, lh) = render::label_size(p.g, &text)?;
                let ((lx, ly), _) =
                    anim::label_place((tip.0 as f64, tip.1 as f64), (lw as f64, lh as f64), (0.0, 0.0, 9999.0, 9999.0));
                v.label = Some((text, (lx as f32, ly as f32), 1.0));
            }
            (st.edit)(&mut v);
            render::draw_cursor(p, &v)?;
            if i == 0 {
                let t = p.g.text(st.name, 11.0, render::MEDIUM, 120.0, false, 20.0)?;
                p.text(&t, x0, y0 + 4.0, Color(*ink, 0.55));
            }
        }
    }
    Ok(())
}

/// Freefall's README states strip, redrawn with Updraft's drop: the same
/// seven states, cards and scale (the drop at 1.5x, as Freefall's demo stage
/// draws it), for a side-by-side with `freefall-app-states-dark.png`.
const CARDS: (f32, f32) = (1154.0, 212.0);
/// A card: title, caption, tone, label word, state.
type Card = (&'static str, &'static str, Tone, &'static str, fn(&mut CursorView));
fn freefall_cards(p: &Pen, warm: bool) -> Result<()> {
    p.fill_rect(RectF::new(0.0, 0.0, CARDS.0, CARDS.1), Color(0x17181C, 1.0));
    let cards: [Card; 7] = [
        ("Idle", "Follows your cursor", Tone::Working, "", |_| {}),
        ("Listening", "Rings follow your voice", Tone::Working, "Listening", |v| v.rings = Some(0.6)),
        ("Thinking", "A light shimmer", Tone::Working, "Thinking", |v| v.shimmer = Some(0.62)),
        ("Working", "Flies, leaves a trail", Tone::Working, "Working", sheet_trail),
        ("Paused", "Amber and still", Tone::Waiting, "Paused", |_| {}),
        ("Error", "One shake, plain words", Tone::Error, "Can't find Search", |_| {}),
        ("Done", "Landed, verified", Tone::Done, "Done", |v| {
            v.burst = anim::burst(0.18, false).map(|(k, o)| (k as f32, o as f32))
        }),
    ];
    for (i, (title, sub, tone, word, edit)) in cards.iter().enumerate() {
        let x = 16.0 + i as f32 * 162.0;
        let r = RectF::new(x, 16.0, 150.0, 180.0);
        p.fill_round(r, 12.0, Color(0x1C1D22, 1.0));
        p.fill_round(RectF::new(x, 136.0, 150.0, 60.0), 12.0, Color(0x222328, 1.0));
        p.fill_rect(RectF::new(x, 136.0, 150.0, 14.0), Color(0x222328, 1.0));
        p.stroke_round(r.inflate(-0.5), 11.5, Color(0xFFFFFF, 0.06), 1.0);
        let q = p.sub(1.0, x + 57.5, 38.5, 1.5);
        let mut v = CursorView::new((0.0, 0.0), *tone, warm);
        edit(&mut v);
        render::draw_cursor(&q, &v)?;
        p.reset();
        if !word.is_empty() {
            let (lw, _) = render::label_size(p.g, word)?;
            let cx = x + 57.5 + 1.5 * render::DROP_C;
            render::draw_label(p, word, (cx - lw / 2.0).max(x - 2.0), 97.0, v.dot())?;
        }
        let t = p.g.text(title, 13.5, render::SEMIBOLD, 140.0, false, 24.0)?;
        p.text(&t, x + 10.0, 146.0, Color(0xF3F4F7, 1.0));
        let t = p.g.text(sub, 12.0, render::REGULAR, 140.0, false, 24.0)?;
        p.text(&t, x + 10.0, 166.0, Color(0xA4A9B5, 1.0));
    }
    Ok(())
}

/// The drop enlarged on light and dark, every state, for a close look at
/// the curves, the outline and the glow.
fn pointer_zoom(p: &Pen, warm: bool) -> Result<()> {
    p.fill_rect(RectF::new(0.0, 0.0, 600.0, 90.0), Color(0xFFFFFF, 1.0));
    p.fill_rect(RectF::new(0.0, 90.0, 600.0, 90.0), Color(0x15161A, 1.0));
    for (row, y0) in [0.0f32, 90.0].iter().enumerate() {
        let _ = row;
        for (j, st) in PTR_STATES.iter().enumerate() {
            let mut v = CursorView::new((0.0, 0.0), st.tone, warm);
            (st.edit)(&mut v);
            v.label = None;
            v.ripple = None;
            v.trail.clear();
            let q = p.sub(1.0, 18.0 + j as f32 * 72.0, y0 + 22.0, 1.0);
            render::draw_cursor(&q, &v)?;
            p.reset();
        }
    }
    Ok(())
}

/// The pointer in context: a light window, the agent about to click Save.
fn pointer_context(p: &Pen) -> Result<()> {
    top(
        p,
        Top {
            orb: OrbState::Working,
            title: "Save the quarterly plan",
            step: "Clicking Save",
            ..Default::default()
        },
    )?;
    let tip = (950.5, 350.5);
    cursor_at(p, tip, "Click Save", Tone::Working, |_| {})?;
    let g = anim::Glide::new((150.0, 300.0), (520.5, 560.5), 0.0, 300, false);
    let at = g.pos(0.17);
    cursor_at(p, (at.0 as f32, at.1 as f32), "", Tone::Working, |v| fly(v, &g, 0.17))?;
    cursor_at(p, (300.5, 640.5), "", Tone::Working, |v| v.shimmer = Some(0.5))
}

/// Each state drawn into exactly the rect the overlay would give its window
/// (`render::cursor_bounds`), on a flat backing: anything clipped shows as a
/// hard edge.
fn pointer_tight(dir: &Path, warm: bool) -> Result<Vec<String>> {
    let mut out = Vec::new();
    // The sheet's states plus the worst cases: rings at full voice, the
    // burst at its widest, the shake at its peak, the fullest lean.
    let extra: [PtrState; 4] = [
        PtrState { name: "Listening-loud", tone: Tone::Working, label: "", edit: |v| v.rings = Some(1.0) },
        PtrState {
            name: "Done-burst-end",
            tone: Tone::Done,
            label: "",
            edit: |v| v.burst = Some((2.2, 0.05)),
        },
        PtrState { name: "Error-shake", tone: Tone::Error, label: "", edit: |v| v.shake = -6.0 },
        PtrState {
            name: "Lean-max",
            tone: Tone::Working,
            label: "Click Save",
            edit: |v| {
                sheet_trail(v);
                v.tilt = 40.0;
                v.fly = 1.12;
            },
        },
    ];
    for st in PTR_STATES.iter().chain(extra.iter()) {
        let mut v = CursorView::new((0.5, 0.5), st.tone, warm);
        let mut lw = (0.0, 0.0);
        if !st.label.is_empty() {
            let g = render::Gfx::new()?;
            let text = anim::label_cut(st.label);
            lw = render::label_size(&g, &text)?;
            let ((lx, ly), _) = anim::label_place((0.5, 0.5), (lw.0 as f64, lw.1 as f64), (-999.0, -999.0, 999.0, 999.0));
            v.label = Some((text, (lx as f32, ly as f32), 1.0));
        }
        (st.edit)(&mut v);
        let b = render::cursor_bounds(&v, lw);
        let path = dir.join(format!("tight-{}-1x.png", st.name.to_lowercase()));
        render::png(&path, b.w.ceil(), b.h.ceil(), 1.0, |p| {
            p.fill_rect(RectF::new(0.0, 0.0, b.w.ceil(), b.h.ceil()), Color(0x9AA3AF, 1.0));
            let q = p.sub(1.0, -b.x, -b.y, 1.0);
            render::draw_cursor(&q, &v)
        })?;
        out.push(path.to_string_lossy().into_owned());
    }
    Ok(out)
}

/// `--ui-demo-png DIR pointer`: the pointer sheets (blue and warm, 1x, 1.5x
/// and 2x), the Freefall-style states strip, close-ups, two in-context
/// frames and the tight-rect checks.
pub fn png_pointer(dir: &str) -> i32 {
    let dir = Path::new(dir);
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("{}: {e}", dir.display());
        return 1;
    }
    if let Err(e) = freefall_windows::win::init() {
        eprintln!("{e}");
        return 1;
    }
    let mut failed = 0;
    let mut done = |r: Result<String>, name: &str| match r {
        Ok(p) => println!("{p}"),
        Err(e) => {
            eprintln!("{name}: {e}");
            failed += 1;
        }
    };
    for (warm, word) in [(false, "blue"), (true, "warm")] {
        for (scale, sx) in [(1.0, "1x"), (1.5, "1_5x"), (2.0, "2x")] {
            let name = format!("pointer-sheet-{word}-{sx}.png");
            let path = dir.join(&name);
            let r = render::png(&path, SHEET.0, SHEET.1, scale, |p| pointer_sheet(p, warm))
                .map(|_| path.to_string_lossy().into_owned());
            done(r, &name);
        }
        let name = format!("pointer-states-{word}-2x.png");
        let path = dir.join(&name);
        let r = render::png(&path, CARDS.0, CARDS.1, 2.0, |p| freefall_cards(p, warm))
            .map(|_| path.to_string_lossy().into_owned());
        done(r, &name);
        let name = format!("pointer-zoom-{word}-6x.png");
        let path = dir.join(&name);
        let r = render::png(&path, 600.0, 180.0, 6.0, |p| pointer_zoom(p, warm)).map(|_| path.to_string_lossy().into_owned());
        done(r, &name);
    }
    done(frame(dir, "pointer-context-light-1x.png", 1.0, false, pointer_context), "context light");
    done(frame(dir, "pointer-context-dark-2x.png", 2.0, true, pointer_context), "context dark");
    match pointer_tight(dir, false) {
        Ok(v) => v.iter().for_each(|p| println!("{p}")),
        Err(e) => {
            eprintln!("tight: {e}");
            failed += 1;
        }
    }
    i32::from(failed > 0)
}

/// Render every demo frame into `dir`; prints the files.
pub fn png_demo(dir: &str) -> i32 {
    let dir = Path::new(dir);
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("{}: {e}", dir.display());
        return 1;
    }
    if let Err(e) = freefall_windows::win::init() {
        eprintln!("{e}");
        return 1;
    }
    type Draw = fn(&Pen) -> Result<()>;
    let frames: Vec<(&str, f32, bool, Draw)> = vec![
        ("01-working-light-1x.png", 1.0, false, working),
        ("02-working-dark-1x.png", 1.0, true, working),
        ("03-thinking-light-1x.png", 1.0, false, thinking),
        ("04-click-dark-1x.png", 1.0, true, click),
        ("05-live-listening-dark-1x.png", 1.0, true, live),
        ("06-live-listening-light-1x.png", 1.0, false, live),
        ("07-confirm-light-1x.png", 1.0, false, confirm),
        ("08-warnings-dark-1x.png", 1.0, true, warnings),
        ("09-guide-marks-light-1x.png", 1.0, false, marks),
        ("10-command-box-dark-1x.png", 1.0, true, box_frame),
        ("11-orb-pointer-sheet-1x.png", 1.0, false, sheet),
        ("12-orb-pointer-sheet-2x.png", 2.0, false, sheet),
        ("13-working-light-1_5x.png", 1.5, false, working),
        ("14-working-light-2x.png", 2.0, false, working),
        ("15-confirm-dark-2x.png", 2.0, true, confirm),
        ("16-click-light-1_5x.png", 1.5, false, click),
    ];
    let mut failed = 0;
    for (name, scale, dark, f) in frames {
        match frame(dir, name, scale, dark, f) {
            Ok(path) => println!("{path}"),
            Err(e) => {
                eprintln!("{name}: {e}");
                failed += 1;
            }
        }
    }
    let (drawn, draw_failed) = super::demo_draw::write(dir);
    for path in drawn {
        println!("{path}");
    }
    let (taught, teach_failed) = super::demo_teach::write(dir);
    for path in taught {
        println!("{path}");
    }
    let (futur, futur_failed) = super::demo_fx::write(dir);
    for path in futur.iter().filter(|p| !p.contains("\\gif\\")) {
        println!("{path}");
    }
    let pointer = png_pointer(&dir.to_string_lossy());
    i32::from(failed > 0 || draw_failed > 0 || teach_failed > 0 || futur_failed > 0 || pointer != 0)
}

/// `--ui-demo`: the real overlay windows playing a scripted story.
pub fn run_demo() -> i32 {
    println!("Updraft UI demo: about 14 s; nothing is captured, sent or clicked.");
    super::run_demo(story)
}

fn wait(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

fn post(msg: u32, wp: usize) {
    // SAFETY: posting to our own main window.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(super::hwnd(&super::MAIN)),
            msg,
            windows::Win32::Foundation::WPARAM(wp),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
}

fn with(f: impl FnOnce(&mut super::State)) {
    f(&mut super::state());
    super::refresh();
}

fn note(n: crate::task::Note) {
    super::apply_note(n);
}

/// One step of the pointer: glide to (x, y) saying `doing`, then (if
/// `click`) the ripple as the click would land.
fn step(x: f64, y: f64, doing: &str, click: bool) {
    use crate::task::Note;
    with(|st| st.doing = doing.to_string());
    note(Note::Step(doing.to_string()));
    note(Note::Ring { x, y });
    wait(320);
    if click {
        note(Note::Acting(true));
        wait(140);
        note(Note::Acting(false));
    }
}

/// The scripted story (runs on its own thread; the UI thread draws).
fn story() {
    use crate::config::Mode;
    use crate::task::Note;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    let mon = super::overlay::primary();
    let r = mon.work;
    let (w, h) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
    let at = |fx: f64, fy: f64| (r.left as f64 + w * fx, r.top as f64 + h * fy);
    // The command box opens (without taking focus) and closes.
    post(super::WM_SHOW_BOX, 0);
    wait(1400);
    post(windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY, super::HOTKEY_ID as usize);
    wait(300);
    // A typed task: the orb and the task pill come in; Claude thinks.
    with(|st| {
        st.running = true;
        st.title = "Calculate 12+30 in the calculator".into();
        st.step = "starting".into();
        st.mode = Mode::Drive;
    });
    note(Note::Thinking(true));
    wait(1300);
    note(Note::Thinking(false));
    note(Note::Say("Typing 12 + 30 on the keypad.".into()));
    for (i, (fx, fy, d)) in [
        (0.30, 0.55, "Press 1"),
        (0.36, 0.55, "Press 2"),
        (0.48, 0.45, "Press +"),
        (0.42, 0.50, "Press 3"),
        (0.36, 0.62, "Press 0"),
        (0.54, 0.66, "Press ="),
    ]
    .iter()
    .enumerate()
    {
        let (x, y) = at(*fx, *fy);
        step(x, y, d, true);
        wait(if i == 5 { 300 } else { 120 });
    }
    note(Note::Done("12 + 30 = 42.".into()));
    with(|st| {
        st.running = false;
        st.step.clear();
    });
    wait(1600);
    // Live: the orb listens (breathing with a fake mic level), then speaks.
    let flags = Arc::new(crate::live::agent::Flags::default());
    with(|st| {
        st.live = Some(flags.clone());
        st.live_running_mode = Mode::Drive;
        st.running = true;
        st.live_line = "connecting\u{2026}".into();
        st.flash = None;
    });
    for i in 0..20 {
        let lv = (i as f32 * 0.7).sin().abs() * 0.8;
        flags.mic_level.store(lv.to_bits(), Ordering::Relaxed);
        if i == 6 {
            super::live_show_user("where is the export button?");
        }
        wait(80);
    }
    flags.mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    super::live_show_agent("It is marked 1, top right.");
    // Guide: a numbered mark, no click.
    with(|st| st.live_running_mode = Mode::Guide);
    let (x, y) = at(0.62, 0.30);
    step(x, y, "Point at Export", false);
    note(Note::Draw(Box::new(crate::drawline::DrawNote {
        id: crate::drawline::next_id(),
        shape: crate::drawline::Shape::Step {
            at: crate::drawline::Anchor { rect: [x - 40.0, y - 14.0, 80.0, 28.0], hwnd: 0, win: [0.0; 4], sel: None },
            n: 1,
            label: "Export is here".into(),
        },
        style: crate::drawline::Style::Marker,
        ttl: Some(20),
        guide: true,
    })));
    wait(1400);
    // Drive again, then the confirm pill (amber orb and pointer), which times out.
    with(|st| {
        st.live_running_mode = Mode::Drive;
        st.draw_q.push(super::DrawEv::Clear(crate::drawline::Clear::All));
    });
    flags.busy.store(true, Ordering::SeqCst);
    let (x, y) = at(0.42, 0.62);
    step(x, y, "Click Send", false);
    let (tx, _rx) = std::sync::mpsc::channel();
    with(|st| {
        st.pill = Some(super::Pill {
            line: "click #14 \u{201C}Send\u{201D}".into(),
            reason: "the button says Send".into(),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(3),
            total: std::time::Duration::from_secs(3),
            tx,
        });
    });
    wait(3000);
    with(|st| st.pill = None);
    flags.busy.store(false, Ordering::SeqCst);
    super::live_show_agent("Not sent: no answer.");
    wait(1200);
    // The quota warning as Live would show it, then Live ends.
    with(|st| {
        st.warning = Some((
            "Gemini limit reached for now \u{2013} wait a minute and try again".into(),
            Some(std::time::Instant::now() + std::time::Duration::from_secs(3)),
        ));
    });
    wait(1800);
    with(|st| {
        st.live = None;
        st.running = false;
        st.flash = Some((super::Tone::Done, std::time::Instant::now()));
    });
    wait(2600);
}

#[cfg(test)]
mod tests {
    /// Renders the PNG frames when UPDRAFT_UI_PNG names a folder (a dev aid:
    /// the release exe's `--ui-demo-png` does the same).
    #[test]
    fn png_frames_render_when_asked() {
        if let Ok(dir) = std::env::var("UPDRAFT_UI_PNG") {
            assert_eq!(super::png_demo(&dir), 0);
        }
    }
}
