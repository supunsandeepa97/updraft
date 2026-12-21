//! `--ui-demo-png`: key frames of the futuristic motion (21 Dec 2026): the
//! orb's birth at 0/150/300/500/700/900 ms, listening, dismiss, the hand-off
//! trail and the holo glass; a contact sheet of the birth (`futur-sheet.png`)
//! and a 30 ms frame sequence (`gif\`) for an animated GIF.
//!
//! Everything is drawn by the overlay's own `render` functions at the
//! orb's real place (40 DIP under the top of the screen), over a mock app
//! window top: light (most everyday apps) and dark.

use std::path::Path;

use windows::core::Result;

use super::anim::{self, OrbState};
use super::fx::{self, Fx, Timing};
use super::render::{self, BarMotion, BarView, Color, OrbMotion, OrbView, Pen, RectF, place};

/// One cell: a strip of screen top around the orb.
const CELL: (f32, f32) = (300.0, 150.0);

/// A mock app top: title bar, toolbar, a few lines (light or dark).
fn desk(p: &Pen, x: f32, y: f32, w: f32, h: f32, dark: bool) {
    let (bg, bar, line) = if dark { (0x1F232A, 0x2A2E36, 0x3A3F49) } else { (0xFFFFFF, 0xF1F3F6, 0xE4E7EC) };
    p.fill_rect(RectF::new(x, y, w, h), Color(bg, 1.0));
    p.fill_rect(RectF::new(x, y, w, 30.0), Color(bar, 1.0));
    for i in 0..4 {
        p.fill_round(RectF::new(x + 12.0 + i as f32 * 50.0, y + 10.0, 34.0, 10.0), 3.0, Color(line, 1.0));
    }
    for i in 0..5 {
        let lw = [0.7, 0.5, 0.82, 0.6, 0.4][i] * (w - 40.0);
        p.fill_round(RectF::new(x + 20.0, y + 96.0 + i as f32 * 14.0, lw, 6.0), 3.0, Color(line, 1.0));
    }
}

fn caption(p: &Pen, dark: bool, x: f32, y: f32, s: &str) -> Result<()> {
    let t = p.g.text(s, 11.0, render::MEDIUM, 280.0, false, 20.0)?;
    let c = if dark { 0x9AA3B2 } else { 0x5A6270 };
    p.fill_round(RectF::new(x - 6.0, y - 2.0, t.w + 12.0, t.h + 4.0), 6.0, Color(if dark { 0x000000 } else { 0xFFFFFF }, 0.55));
    p.text(&t, x, y, Color(c, 1.0));
    Ok(())
}

/// The orb at its real place in a cell whose top-left is (x, y).
fn orb_at(p: &Pen, x: f32, y: f32, state: OrbState, t: f64, m: &OrbMotion) -> Result<()> {
    let (cx, cy) = (x + CELL.0 / 2.0, y + place::orb(0.0).1);
    let pose = anim::orb_pose(state, t, 0.0, 0.45, false);
    render::draw_orb_m(p, cx, cy, &OrbView { state, pose }, m)
}

/// One birth frame `t` s after the summon.
fn birth_cell(p: &Pen, x: f32, y: f32, t: f64, dark: bool, label: bool) -> Result<()> {
    desk(p, x, y, CELL.0, CELL.1, dark);
    let m = OrbMotion { birth: fx::birth(t), ..Default::default() };
    orb_at(p, x, y, OrbState::Idle, 1.0 + t, &m)?;
    if label {
        caption(p, dark, x + 10.0, y + CELL.1 - 22.0, &format!("{:.0} ms", t * 1000.0))?;
    }
    Ok(())
}

pub const BIRTH_KEYS: [f64; 6] = [0.0, 0.15, 0.30, 0.50, 0.70, 0.899];

/// The contact sheet: the birth key frames, light on top, dark under it.
fn sheet(p: &Pen) -> Result<()> {
    p.fill_rect(RectF::new(0.0, 0.0, 6.0 * CELL.0 + 70.0, 2.0 * CELL.1 + 80.0), Color(0x0E1117, 1.0));
    let t = p.g.text("Updraft \u{00B7} the orb's birth on summon (900 ms)", 15.0, render::SEMIBOLD, 900.0, false, 30.0)?;
    p.text(&t, 20.0, 16.0, Color(0xE8ECF2, 1.0));
    for (row, dark) in [(0, false), (1, true)] {
        for (i, k) in BIRTH_KEYS.iter().enumerate() {
            let (x, y) = (20.0 + i as f32 * (CELL.0 + 6.0), 50.0 + row as f32 * (CELL.1 + 10.0));
            let clip = RectF::new(x, y, CELL.0, CELL.1);
            // SAFETY: a clip on our target, popped below.
            unsafe {
                p.rt.PushAxisAlignedClip(&clip.d2d(), windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED)
            };
            let r = birth_cell(p, x, y, *k, dark, true);
            // SAFETY: the clip pushed above.
            unsafe { p.rt.PopAxisAlignedClip() };
            r?;
        }
    }
    Ok(())
}

/// Listening: the orbit at three angles, ripples from two peaks.
fn listening(p: &Pen, dark: bool) -> Result<()> {
    let mut fx = Fx::default();
    fx.voice(0.8, 0.2, 0.0);
    fx.voice(0.9, 0.3, 0.35);
    for (i, (t, lv)) in [(0.2f64, 0.25f32), (0.55, 0.7), (1.2, 0.45)].iter().enumerate() {
        let x = i as f32 * CELL.0;
        desk(p, x, 0.0, CELL.0, CELL.1, dark);
        let m = OrbMotion {
            ring: Some((*lv, *t as f32)),
            orbit: Some(fx::orbit(*t, false) as f32),
            ripples: fx.ripples(*t),
            ..Default::default()
        };
        let (cx, cy) = (x + CELL.0 / 2.0, place::orb(0.0).1);
        let pose = anim::orb_pose(OrbState::Listening, *t, 0.0, *lv as f64, false);
        render::draw_orb_m(p, cx, cy, &OrbView { state: OrbState::Listening, pose }, &m)?;
        caption(p, dark, x + 10.0, CELL.1 - 22.0, &format!("listening \u{00B7} {:.0} ms", t * 1000.0))?;
    }
    Ok(())
}

pub const DISMISS_KEYS: [f64; 5] = [0.0, 0.12, 0.20, 0.26, 0.36];

fn dismiss(p: &Pen, dark: bool) -> Result<()> {
    for (i, t) in DISMISS_KEYS.iter().enumerate() {
        let x = i as f32 * CELL.0;
        desk(p, x, 0.0, CELL.0, CELL.1, dark);
        let m = OrbMotion { dismiss: fx::dismiss(*t), ..Default::default() };
        orb_at(p, x, 0.0, OrbState::Done, 3.0, &m)?;
        caption(p, dark, x + 10.0, CELL.1 - 22.0, &format!("dismiss \u{00B7} {:.0} ms", t * 1000.0))?;
    }
    Ok(())
}

fn job_bar() -> BarView {
    BarView {
        title: "Job: monthly report".into(),
        step: "opening Excel".into(),
        stop: true,
        stop_hover: false,
        stop_pressed: false,
        warning: None,
        rec: None,
    }
}

/// The orb and the task pill at their real places, the hand-off at `t`.
fn handoff_cell(p: &Pen, x: f32, w: f32, t: f64, dark: bool, sheen: Option<f32>) -> Result<()> {
    desk(p, x, 0.0, w, CELL.1, dark);
    let m = OrbMotion::default();
    let (cx, cy) = (x + w / 2.0, place::orb(0.0).1);
    let pose = anim::orb_pose(OrbState::Working, 2.0 + t, 0.0, 0.0, false);
    render::draw_orb_m(p, cx, cy, &OrbView { state: OrbState::Working, pose }, &m)?;
    let v = job_bar();
    let (bw, _) = render::bar_size(p.g, &v)?;
    let bm = BarMotion { handoff: fx::handoff(t, false), sheen, ..Default::default() };
    render::draw_bar_m(p, &v, cx - bw / 2.0, place::bar_top(), &bm)
}

pub const HANDOFF_KEYS: [f64; 5] = [0.06, 0.18, 0.32, 0.46, 0.60];

fn handoff(p: &Pen, dark: bool) -> Result<()> {
    let w = 380.0;
    for (i, t) in HANDOFF_KEYS.iter().enumerate() {
        let x = i as f32 * w;
        handoff_cell(p, x, w, *t, dark, None)?;
        caption(p, dark, x + 10.0, CELL.1 - 22.0, &format!("hand-off \u{00B7} {:.0} ms", t * 1000.0))?;
    }
    Ok(())
}

/// The holo glass: the task pill settled and mid-sheen, a toast stack, the
/// confirm pill and the command box.
fn glass(p: &Pen, dark: bool) -> Result<()> {
    let (bg, _, _) = if dark { (0x1F232A, 0, 0) } else { (0xF4F6F9, 0, 0) };
    p.fill_rect(RectF::new(0.0, 0.0, 1180.0, 420.0), Color(bg, 1.0));
    let v = job_bar();
    caption(p, dark, 30.0, 16.0, "Task pill: settled, and the sheen on appear (300 ms of 600)")?;
    render::draw_bar_m(p, &v, 30.0, 44.0, &BarMotion { progress: Some(3.0 / 7.0), ..Default::default() })?;
    render::draw_bar_m(p, &v, 30.0, 92.0, &BarMotion { sheen: fx::sheen(0.3, false).map(|k| k as f32), ..Default::default() })?;
    caption(p, dark, 30.0, 150.0, "Confirm pill")?;
    let pv = render::PillView {
        line: "click #14 \u{201C}Send\u{201D}".into(),
        reason: "the button says Send".into(),
        secs: 8,
        left: 0.8,
        hover: None,
        pressed: None,
    };
    render::draw_pill(p, &pv, 30.0, 176.0)?;
    caption(p, dark, 30.0, 262.0, "Command box")?;
    let bv = render::BoxView { status: "Ctrl+Space types, Ctrl+Shift+Space talks. Esc twice stops.".into(), typed: Some(String::new()) };
    let q = p.sub(1.0, 30.0, 288.0, 1.0);
    render::draw_box(&q, &bv, render::theme::BOX_W, render::theme::BOX_H)?;
    p.reset();
    caption(p, dark, 700.0, 16.0, "Job toasts (newest: sheen on appear)")?;
    use super::toast::{Tone, Toasts};
    let mut t = Toasts::default();
    t.add(Tone::Done, "Job: tidy the Downloads folder", "Done: 14 files moved", 0.0, 60.0);
    t.add(Tone::Working, "Job: monthly report", "typing the November totals", 2.0, 60.0);
    let poses = t.poses(2.3, render::TOAST_H as f64, false);
    for (x, pose) in t.list.iter().zip(&poses).rev() {
        render::draw_toast(p, x, pose, 700.0, 44.0, false)?;
    }
    Ok(())
}

/// The GIF's frames: the birth every 30 ms, a hold, the collapse, a hold.
fn gif_frames(dir: &Path) -> Result<Vec<String>> {
    let gif = dir.join("gif");
    let _ = std::fs::create_dir_all(&gif);
    let mut out = Vec::new();
    let mut n = 0;
    let mut put = |draw: &dyn Fn(&Pen) -> Result<()>| -> Result<()> {
        let path = gif.join(format!("f{n:03}.png"));
        render::png(&path, CELL.0, CELL.1, 2.0, |p| draw(p))?;
        out.push(path.to_string_lossy().into_owned());
        n += 1;
        Ok(())
    };
    for _ in 0..8 {
        put(&|p| {
            desk(p, 0.0, 0.0, CELL.0, CELL.1, false);
            Ok(())
        })?;
    }
    let mut t = 0.0;
    while t < Timing::BIRTH {
        put(&|p| birth_cell(p, 0.0, 0.0, t, false, false))?;
        t += 0.03;
    }
    for _ in 0..20 {
        put(&|p| birth_cell(p, 0.0, 0.0, 2.0, false, false))?;
    }
    let mut t = 0.0;
    while t < Timing::DISMISS {
        put(&|p| {
            desk(p, 0.0, 0.0, CELL.0, CELL.1, false);
            orb_at(p, 0.0, 0.0, OrbState::Idle, 3.0, &OrbMotion { dismiss: fx::dismiss(t), ..Default::default() })
        })?;
        t += 0.03;
    }
    Ok(out)
}

/// Write every futuristic frame into `dir`; the paths and the failures.
pub fn write(dir: &Path) -> (Vec<String>, usize) {
    let _ = std::fs::create_dir_all(dir);
    let mut out = Vec::new();
    let mut failed = 0;
    let mut done = |r: Result<()>, path: std::path::PathBuf| match r {
        Ok(()) => out.push(path.to_string_lossy().into_owned()),
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            failed += 1;
        }
    };
    for (dark, word) in [(false, "light"), (true, "dark")] {
        for (scale, sx) in [(1.0, "1x"), (2.0, "2x")] {
            for k in BIRTH_KEYS {
                let path = dir.join(format!("futur-birth-{:03.0}ms-{word}-{sx}.png", (k * 1000.0).round()));
                done(render::png(&path, CELL.0, CELL.1, scale, |p| birth_cell(p, 0.0, 0.0, k, dark, false)), path);
            }
        }
        let path = dir.join(format!("futur-listening-{word}-2x.png"));
        done(render::png(&path, CELL.0 * 3.0, CELL.1, 2.0, |p| listening(p, dark)), path);
        let path = dir.join(format!("futur-dismiss-{word}-2x.png"));
        done(render::png(&path, CELL.0 * 5.0, CELL.1, 2.0, |p| dismiss(p, dark)), path);
        let path = dir.join(format!("futur-handoff-{word}-2x.png"));
        done(render::png(&path, 380.0 * 5.0, CELL.1, 2.0, |p| handoff(p, dark)), path);
        let path = dir.join(format!("futur-glass-{word}-2x.png"));
        done(render::png(&path, 1180.0, 420.0, 2.0, |p| glass(p, dark)), path);
        let path = dir.join(format!("futur-glass-{word}-1x.png"));
        done(render::png(&path, 1180.0, 420.0, 1.0, |p| glass(p, dark)), path);
    }
    let path = dir.join("futur-sheet.png");
    done(render::png(&path, 6.0 * (CELL.0 + 6.0) + 34.0, 2.0 * CELL.1 + 80.0, 2.0, sheet), path);
    match gif_frames(dir) {
        Ok(v) => out.extend(v),
        Err(e) => {
            eprintln!("gif frames: {e}");
            failed += 1;
        }
    }
    (out, failed)
}

#[cfg(test)]
mod tests {
    /// `UPDRAFT_FUTUR_PNG=<dir>` renders the futuristic frames only (fast to iterate).
    #[test]
    fn futur_frames_render_when_asked() {
        if let Ok(dir) = std::env::var("UPDRAFT_FUTUR_PNG") {
            let _ = freefall_windows::win::init();
            let (out, failed) = super::write(std::path::Path::new(&dir));
            assert_eq!(failed, 0);
            assert!(out.len() > 30);
        }
    }
}
