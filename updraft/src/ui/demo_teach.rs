//! PNG frames of Watch and teach (`--ui-demo-png`): the recording
//! indicator (task pill with the dot and Pause, the orb's dot), the step
//! rail, a private-window pause, and the review card. Synthetic renders
//! over a mock Calculator, never a screenshot.

use std::path::Path;

use windows::core::Result;

use super::anim::{self, OrbState};
use super::render::{self, BarMotion, BarView, Color, OrbMotion, OrbView, Pen, RecChip, RectF};
use super::teach_ui;
use crate::teach::{Action, Chip, Elem, Review, TStep};

const SCREEN: (f32, f32) = (1280.0, 800.0);

fn calc(p: &Pen, dark: bool) -> Result<()> {
    let (bg, win, key, ink) = if dark {
        (0x1B2029, 0x202228, 0x2D3038, 0xE6E8EC)
    } else {
        (0xDCE3EB, 0xF3F3F3, 0xFFFFFF, 0x1B1F27)
    };
    p.fill_rect(RectF::new(0.0, 0.0, SCREEN.0, SCREEN.1), Color(bg, 1.0));
    let r = RectF::new(150.0, 130.0, 340.0, 520.0);
    p.fill_round(r.offset(0.0, 8.0).inflate(4.0), 12.0, Color(0, 0.12));
    p.fill_round(r, 9.0, Color(win, 1.0));
    let t = p.g.text("Calculator", 12.0, render::MEDIUM, 200.0, false, 20.0)?;
    p.text(&t, r.x + 14.0, r.y + 10.0, Color(ink, 0.8));
    let d = p.g.text("3", 40.0, render::SEMIBOLD, 300.0, false, 60.0)?;
    p.text(&d, r.x + r.w - 20.0 - d.w, r.y + 70.0, Color(ink, 1.0));
    let keys = ["7", "8", "9", "\u{00D7}", "4", "5", "6", "\u{2212}", "1", "2", "3", "+", "\u{00B1}", "0", ".", "="];
    for (i, k) in keys.iter().enumerate() {
        let (cx, cy) = ((i % 4) as f32, (i / 4) as f32);
        let b = RectF::new(r.x + 10.0 + cx * 80.0, r.y + 170.0 + cy * 84.0, 76.0, 80.0);
        let accent = *k == "=";
        p.fill_round(b, 6.0, Color(if accent { 0x2F6FDF } else { key }, 1.0));
        let kt = p.g.text(k, 18.0, render::MEDIUM, 60.0, false, 30.0)?;
        p.text(&kt, b.x + (b.w - kt.w) / 2.0, b.y + (b.h - kt.h) / 2.0, Color(if accent { 0xFFFFFF } else { ink }, 1.0));
    }
    Ok(())
}

fn elem(role: &str, id: &str, name: &str, password: bool) -> Option<Elem> {
    Some(Elem {
        exe: "CalculatorApp.exe".into(),
        role: role.into(),
        id: id.into(),
        name: name.into(),
        password,
        own: false,
        private: None,
    })
}

fn step(action: Action, el: Option<Elem>, text: &str, keep: bool) -> TStep {
    TStep { action, el, exe: "CalculatorApp.exe".into(), text: text.into(), keep, t: 0.0 }
}

/// A sample: 1 + 2 =, a typed note, a password field, a shortcut.
fn sample() -> Review {
    let steps = vec![
        step(Action::Click, elem("button", "num1Button", "One", false), "", false),
        step(Action::Click, elem("button", "plusButton", "Plus", false), "", false),
        step(Action::Click, elem("button", "num2Button", "Two", false), "", false),
        step(Action::Type { chars: 12, secret: false }, elem("field", "memo", "Memo", false), "monthly total", true),
        step(Action::Type { chars: 8, secret: true }, elem("field", "pin", "PIN", true), "", false),
        step(Action::Key("ctrl+c".into()), elem("button", "equalButton", "Equals", false), "", false),
        step(Action::Click, elem("button", "equalButton", "Equals", false), "", false),
    ];
    let mut rv = Review { name: String::new(), steps, check: None, check_on: true, paused_secs: 40.0 };
    rv.infer_check();
    rv.name = "add one and two".into();
    rv
}

fn chips(paused: bool) -> Vec<Chip> {
    let mut c = vec![
        Chip { n: Some(1), title: "Click \u{201C}One\u{201D}".into(), sub: "Calculator \u{00B7} button".into(), paused: false, typing: false },
        Chip { n: Some(2), title: "Click \u{201C}Plus\u{201D}".into(), sub: "Calculator \u{00B7} button".into(), paused: false, typing: false },
        Chip { n: Some(3), title: "Type 12 characters".into(), sub: "Calculator \u{00B7} Memo".into(), paused: false, typing: true },
    ];
    if paused {
        c.push(Chip { n: None, title: "Paused 40 s".into(), sub: "Outlook is private".into(), paused: true, typing: false });
    }
    c.push(Chip { n: Some(4), title: "Click \u{201C}Equals\u{201D}".into(), sub: "Calculator \u{00B7} button".into(), paused: false, typing: false });
    c
}

fn bar(title: &str, step: &str, paused: bool) -> BarView {
    BarView {
        title: title.into(),
        step: step.into(),
        stop: true,
        stop_hover: false,
        stop_pressed: false,
        warning: None,
        rec: Some(RecChip { paused, hover: false }),
    }
}

/// The recording indicator and the rail, as on screen while watching.
fn watching(p: &Pen, dark: bool, paused: bool, enter: f32) -> Result<()> {
    calc(p, dark)?;
    let v = if paused {
        bar("Paused", "Outlook is private: nothing is recorded", true)
    } else {
        bar("Watching", "Do the job once, then say \u{201C}done\u{201D}", false)
    };
    let (w, _) = render::bar_size(p.g, &v)?;
    render::draw_bar_m(p, &v, (SCREEN.0 - w) / 2.0, 14.0, &BarMotion::default())?;
    let pose = anim::orb_pose(OrbState::Idle, 1.0, 0.0, 0.0, false);
    let m = OrbMotion { from: None, ring: None, reduce: false, rec: Some(0.0), ..Default::default() };
    render::draw_orb_m(p, 620.0, 700.0, &OrbView { state: OrbState::Idle, pose }, &m)?;
    let c = chips(paused);
    teach_ui::draw_rail(p, &c, 4, SCREEN.0 - teach_ui::RAIL_W - 16.0, 96.0, enter, if enter < 1.0 { 1.0 } else { 0.6 }, true)?;
    Ok(())
}

fn review(p: &Pen, dark: bool) -> Result<()> {
    calc(p, dark)?;
    p.fill_rect(RectF::new(0.0, 0.0, SCREEN.0, SCREEN.1), Color(0, 0.28));
    let rv = sample();
    let l = teach_ui::layout(rv.steps.len(), 0, &teach_ui::keep_flags(&rv));
    let (x, y) = ((SCREEN.0 - teach_ui::CARD_W) / 2.0, ((SCREEN.1 - l.h) / 2.0).max(8.0));
    p.shadow(RectF::new(x, y, teach_ui::CARD_W, l.h), 12.0, 1.4);
    let q = p.sub(1.0, x, y, 1.0);
    teach_ui::draw_review(&q, &rv, 0, Some(teach_ui::Hit::Save), true, "")
}

pub fn write(dir: &Path) -> (Vec<String>, usize) {
    type F = Box<dyn Fn(&Pen) -> Result<()>>;
    let frames: Vec<(&str, f32, F)> = vec![
        ("40-teach-watching-light-1x.png", 1.0, Box::new(|p| watching(p, false, false, 1.0))),
        ("41-teach-watching-dark-2x.png", 2.0, Box::new(|p| watching(p, true, false, 1.0))),
        ("42-teach-chip-enter-110ms-light-1x.png", 1.0, Box::new(|p| watching(p, false, false, 0.5))),
        ("43-teach-paused-private-dark-1x.png", 1.0, Box::new(|p| watching(p, true, true, 1.0))),
        ("44-teach-review-light-1x.png", 1.0, Box::new(|p| review(p, false))),
        ("45-teach-review-light-2x.png", 2.0, Box::new(|p| review(p, false))),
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
