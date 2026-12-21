//! Watch and teach on screen (teach-flow.png): the step rail (a
//! click-through layer at the right edge while recording) and the review
//! card (a real input window: name, steps with reorder / delete / "Keep
//! text", the check, Save / Discard). Layout is pure and shared by drawing
//! and hit-testing; the window glue is at the end.

use windows::core::Result;

use super::anim::{self, blue};
use super::render::{Color, MEDIUM, Pen, REGULAR, RectF, SEMIBOLD, theme::INK, theme::INK2};
use crate::teach::{Action, Chip, Review};

// ------------------------------------------------------------------ the rail

pub const RAIL_W: f32 = 300.0;
const RAIL_HEAD: f32 = 44.0;
const CHIP_H: f32 = 50.0;
const CHIP_GAP: f32 = 8.0;
const RAIL_FOOT: f32 = 34.0;
/// The rail shows the newest this many chips (it scrolls to the newest).
pub const RAIL_SHOW: usize = 8;

/// The rail's height for `n` chips.
pub fn rail_h(n: usize) -> f32 {
    let k = n.clamp(1, RAIL_SHOW) as f32;
    RAIL_HEAD + k * (CHIP_H + CHIP_GAP) + RAIL_FOOT
}

/// The rail at (x, y). `enter` is how far the newest chip has slid in
/// (0..1) and `outline` the strength of its accent outline (1.2 s).
#[allow(clippy::too_many_arguments)]
pub fn draw_rail(p: &Pen, chips: &[Chip], steps: usize, x: f32, y: f32, enter: f32, outline: f32, key_ok: bool) -> Result<()> {
    let h = rail_h(chips.len());
    let r = RectF::new(x, y, RAIL_W, h);
    p.glass(r, 16.0)?;
    let head = p.g.text("Steps so far", 13.5, SEMIBOLD, 200.0, false, 30.0)?;
    p.text(&head, x + 18.0, y + 16.0, Color(INK, 1.0));
    let count = p.g.text(&steps.to_string(), 13.0, MEDIUM, 60.0, false, 30.0)?;
    p.text(&count, x + RAIL_W - 18.0 - count.w, y + 16.0, Color(INK2, 1.0));
    let start = chips.len().saturating_sub(RAIL_SHOW);
    let shown = &chips[start..];
    for (i, c) in shown.iter().enumerate() {
        let newest = i + 1 == shown.len();
        let cy = y + RAIL_HEAD + i as f32 * (CHIP_H + CHIP_GAP);
        let (a, dx) = if newest {
            let e = anim::ease_out(enter as f64) as f32;
            (e, 12.0 * (1.0 - e))
        } else {
            (1.0, 0.0)
        };
        let q = p.sub(a, dx, 0.0, 1.0);
        let cr = RectF::new(x + 12.0, cy, RAIL_W - 24.0, CHIP_H);
        if c.paused {
            q.stroke_round(cr.inflate(-0.5), 11.0, Color(0xFFFFFF, 0.28), 1.0);
            q.fill_round(RectF::new(cr.x + 15.0, cr.y + 17.0, 3.0, 16.0), 1.0, Color(INK2, 1.0));
            q.fill_round(RectF::new(cr.x + 21.0, cr.y + 17.0, 3.0, 16.0), 1.0, Color(INK2, 1.0));
        } else {
            q.fill_round(cr, 11.0, Color(0xFFFFFF, 0.06));
            if newest && outline > 0.0 {
                q.stroke_round(cr.inflate(-0.75), 11.0, Color(blue::MID, outline), 1.5);
            }
            q.fill_circle(cr.x + 20.0, cr.y + CHIP_H / 2.0, 11.0, Color(blue::DEEP, 0.55));
            let n = p.g.text(&c.n.unwrap_or(0).to_string(), 11.5, SEMIBOLD, 30.0, false, 20.0)?;
            q.text(&n, cr.x + 20.0 - n.w / 2.0, cr.y + CHIP_H / 2.0 - n.h / 2.0, Color(INK, 1.0));
        }
        let tw = cr.w - 48.0 - if c.typing { 70.0 } else { 0.0 };
        let t = p.g.text(&c.title, 12.5, SEMIBOLD, tw, false, 20.0)?;
        q.text(&t, cr.x + 40.0, cr.y + 8.0, Color(INK, 1.0));
        let s = p.g.text(&c.sub, 11.5, REGULAR, cr.w - 48.0, false, 20.0)?;
        q.text(&s, cr.x + 40.0, cr.y + 27.0, Color(INK2, 1.0));
        if c.typing {
            // "Keep text" is answered on the card (the rail is click-through).
            let k = p.g.text("Keep text?", 11.0, MEDIUM, 80.0, false, 20.0)?;
            let kr = RectF::new(cr.x + cr.w - k.w - 22.0, cr.y + 9.0, k.w + 14.0, 20.0);
            q.fill_round(kr, 6.0, Color(0xFFFFFF, 0.10));
            q.text(&k, kr.x + 7.0, kr.y + (20.0 - k.h) / 2.0, Color(INK, 0.9));
        }
    }
    let fy = y + h - RAIL_FOOT + 8.0;
    let left = p.g.text(if key_ok { "Ctrl+Alt+Space pauses" } else { "Pause: use the tray" }, 11.0, REGULAR, 160.0, false, 20.0)?;
    p.text(&left, x + 18.0, fy, Color(INK2, 1.0));
    let right = p.g.text("Esc twice cancels", 11.0, REGULAR, 120.0, false, 20.0)?;
    p.text(&right, x + RAIL_W - 18.0 - right.w, fy, Color(INK2, 1.0));
    Ok(())
}

// ------------------------------------------------------------------ the review card

pub const CARD_W: f32 = 468.0;
const PAD: f32 = 24.0;
const ROW_H: f32 = 44.0;
/// Rows shown at once (the list scrolls with the wheel).
pub const ROWS_SHOWN: usize = 7;

const CARD_INK: u32 = 0x1B1F27;
const CARD_INK2: u32 = 0x5B6270;
const CARD_LINE: u32 = 0xE3E6EC;
const SAVE_BLUE: u32 = 0x1E6FE8;
const AMBER_BG: u32 = 0xFFF1CC;
const AMBER_INK: u32 = 0x7A4E00;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Name,
    Up(usize),
    Down(usize),
    Delete(usize),
    Keep(usize),
    Check,
    Save,
    Discard,
}

/// Where everything is on the card (DIPs from its top-left).
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub h: f32,
    pub name: RectF,
    pub rows_top: f32,
    pub check: RectF,
    pub hits: Vec<(Hit, RectF)>,
}

/// The card's layout for `n` steps, scrolled to `scroll`; `keep` says which
/// steps offer "Keep text".
pub fn layout(n: usize, scroll: usize, keep: &[bool]) -> Layout {
    let name = RectF::new(PAD, 124.0, CARD_W - 2.0 * PAD, 38.0);
    let rows_top = name.y + name.h + 14.0;
    let shown = n.saturating_sub(scroll).min(ROWS_SHOWN);
    let mut hits = vec![(Hit::Name, name)];
    for k in 0..shown {
        let i = scroll + k;
        let y = rows_top + k as f32 * ROW_H;
        let right = CARD_W - PAD;
        hits.push((Hit::Delete(i), RectF::new(right - 24.0, y + 10.0, 24.0, 24.0)));
        hits.push((Hit::Down(i), RectF::new(right - 52.0, y + 10.0, 24.0, 24.0)));
        hits.push((Hit::Up(i), RectF::new(right - 80.0, y + 10.0, 24.0, 24.0)));
        if keep.get(i).copied().unwrap_or(false) {
            hits.push((Hit::Keep(i), RectF::new(right - 176.0, y + 11.0, 90.0, 22.0)));
        }
    }
    let list_h = shown.max(1) as f32 * ROW_H;
    let check = RectF::new(PAD, rows_top + list_h + 34.0, CARD_W - 2.0 * PAD, 40.0);
    hits.push((Hit::Check, check));
    let by = check.y + check.h + 22.0;
    hits.push((Hit::Save, RectF::new(CARD_W - PAD - 132.0, by, 132.0, 38.0)));
    hits.push((Hit::Discard, RectF::new(CARD_W - PAD - 132.0 - 12.0 - 96.0, by, 96.0, 38.0)));
    Layout { h: by + 38.0 + PAD, name, rows_top, check, hits }
}

/// What is under a point (DIPs from the card's top-left).
pub fn hit(l: &Layout, x: f32, y: f32) -> Option<Hit> {
    l.hits.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h)
}

pub fn keep_flags(rv: &Review) -> Vec<bool> {
    rv.steps.iter().map(|s| s.can_keep()).collect()
}

fn tag(p: &Pen, text: &str, x: f32, y: f32, bg: u32, ink: u32) -> Result<f32> {
    let t = p.g.text(text, 11.5, MEDIUM, 200.0, false, 20.0)?;
    let r = RectF::new(x, y, t.w + 14.0, 22.0);
    p.fill_round(r, 6.0, Color(bg, 1.0));
    p.text(&t, x + 7.0, y + (22.0 - t.h) / 2.0, Color(ink, 1.0));
    Ok(r.w)
}

/// A white check mark centred in a ticked box.
fn tick(p: &Pen, b: RectF) -> Result<()> {
    let t = p.g.text("\u{2713}", b.h * 0.8, SEMIBOLD, b.w * 2.0, false, b.h * 2.0)?;
    p.text(&t, b.x + (b.w - t.w) / 2.0, b.y + (b.h - t.h) / 2.0, Color(0xFFFFFF, 1.0));
    Ok(())
}

/// The card at its own (0, 0): white, as in the mockup.
pub fn draw_review(p: &Pen, rv: &Review, scroll: usize, hover: Option<Hit>, caret: bool, note: &str) -> Result<()> {
    let l = layout(rv.steps.len(), scroll, &keep_flags(rv));
    let card = RectF::new(0.0, 0.0, CARD_W, l.h);
    p.fill_rect(card, Color(0xFFFFFF, 1.0));
    let title = p.g.text("Save what you showed me", 18.0, SEMIBOLD, CARD_W - 2.0 * PAD, false, 30.0)?;
    p.text(&title, PAD, PAD, Color(CARD_INK, 1.0));
    let app = crate::memory::friendly_app(&rv.app());
    let mut sub = format!(
        "{} step{} in {}. Remove anything you don\u{2019}t want me to repeat.",
        rv.steps.len(),
        if rv.steps.len() == 1 { "" } else { "s" },
        if app.is_empty() { "your apps".to_string() } else { app }
    );
    if rv.paused_secs >= 1.0 {
        sub += &format!(" Paused {:.0} s on a private window.", rv.paused_secs);
    }
    let st = p.g.text(&sub, 12.5, REGULAR, CARD_W - 2.0 * PAD, true, 40.0)?;
    p.text(&st, PAD, PAD + 30.0, Color(CARD_INK2, 1.0));
    let nl = p.g.text("Name", 12.5, MEDIUM, 100.0, false, 20.0)?;
    p.text(&nl, PAD, l.name.y - 22.0, Color(CARD_INK, 1.0));
    // The name field: a blue focus ring, the text and a caret.
    p.fill_round(l.name, 7.0, Color(0xFFFFFF, 1.0));
    p.stroke_round(l.name.inflate(-1.0), 6.0, Color(blue::MID, 1.0), 2.0);
    let shown_name = if rv.name.is_empty() { "Name this job" } else { rv.name.as_str() };
    let nt = p.g.text(shown_name, 14.0, REGULAR, l.name.w - 24.0, false, 24.0)?;
    let ink = if rv.name.is_empty() { CARD_INK2 } else { CARD_INK };
    p.text(&nt, l.name.x + 12.0, l.name.y + (l.name.h - nt.h) / 2.0, Color(ink, 1.0));
    if caret {
        let cx = l.name.x + 12.0 + if rv.name.is_empty() { 0.0 } else { nt.w } + 1.0;
        p.fill_rect(RectF::new(cx, l.name.y + 9.0, 1.5, l.name.h - 18.0), Color(CARD_INK, 1.0));
    }
    let shown = rv.steps.len().saturating_sub(scroll).min(ROWS_SHOWN);
    for k in 0..shown {
        let i = scroll + k;
        let s = &rv.steps[i];
        let y = l.rows_top + k as f32 * ROW_H;
        if k > 0 {
            p.fill_rect(RectF::new(PAD, y, CARD_W - 2.0 * PAD, 1.0), Color(CARD_LINE, 1.0));
        }
        // Grip, number, the step.
        for dy in [0.0, 6.0, 12.0] {
            p.fill_circle(PAD + 3.0, y + 16.0 + dy, 1.4, Color(CARD_INK2, 0.6));
            p.fill_circle(PAD + 8.0, y + 16.0 + dy, 1.4, Color(CARD_INK2, 0.6));
        }
        p.stroke_circle(PAD + 30.0, y + ROW_H / 2.0, 11.0, Color(CARD_LINE, 1.0), 1.5);
        let n = p.g.text(&(i + 1).to_string(), 12.0, SEMIBOLD, 30.0, false, 20.0)?;
        p.text(&n, PAD + 30.0 - n.w / 2.0, y + ROW_H / 2.0 - n.h / 2.0, Color(blue::DEEP, 1.0));
        let keep_here = s.can_keep();
        let room = CARD_W - 2.0 * PAD - 52.0 - 90.0 - if keep_here || matches!(s.action, Action::Type { .. }) { 96.0 } else { 0.0 };
        let t = p.g.text(&s.title(), 13.5, REGULAR, room, false, 22.0)?;
        p.text(&t, PAD + 50.0, y + (ROW_H - t.h) / 2.0, Color(CARD_INK, if s.replayable() { 1.0 } else { 0.5 }));
        let right = CARD_W - PAD;
        let tx = right - 176.0;
        match &s.action {
            Action::Type { secret: true, .. } => {
                tag(p, "password \u{00B7} you type it", tx - 40.0, y + 11.0, AMBER_BG, AMBER_INK)?;
            }
            Action::Type { .. } if keep_here => {
                let kr = RectF::new(tx, y + 11.0, 90.0, 22.0);
                let hov = hover == Some(Hit::Keep(i));
                p.fill_round(kr, 6.0, Color(if s.keep { 0xE6F0FF } else { 0xF2F4F7 }, 1.0));
                if hov {
                    p.stroke_round(kr.inflate(-0.5), 6.0, Color(blue::MID, 0.6), 1.0);
                }
                let bx = RectF::new(kr.x + 7.0, kr.y + 5.0, 12.0, 12.0);
                if s.keep {
                    p.fill_round(bx, 3.0, Color(blue::MID, 1.0));
                    tick(p, bx)?;
                } else {
                    p.stroke_round(bx, 3.0, Color(CARD_INK2, 0.8), 1.2);
                }
                let kt = p.g.text("Keep text", 11.5, MEDIUM, 70.0, false, 20.0)?;
                p.text(&kt, bx.x + 17.0, kr.y + (22.0 - kt.h) / 2.0, Color(CARD_INK, 1.0));
            }
            Action::Type { .. } => {
                tag(p, "asked each time", tx - 10.0, y + 11.0, AMBER_BG, AMBER_INK)?;
            }
            _ if !s.replayable() => {
                tag(p, "cannot repeat", tx, y + 11.0, 0xF2F4F7, CARD_INK2)?;
            }
            _ => {
                let role = s.el.as_ref().map(|e| e.role.clone()).unwrap_or_default();
                if !role.is_empty() && !matches!(s.action, Action::Key(_)) {
                    tag(p, &role, tx + 20.0, y + 11.0, 0xF2F4F7, CARD_INK2)?;
                }
            }
        }
        // Up, down, delete.
        for (h, glyph) in [(Hit::Up(i), "\u{25B2}"), (Hit::Down(i), "\u{25BC}"), (Hit::Delete(i), "\u{2715}")] {
            let Some((_, r)) = l.hits.iter().find(|(x, _)| *x == h) else { continue };
            if hover == Some(h) {
                p.fill_round(*r, 6.0, Color(0xF2F4F7, 1.0));
            }
            let g = p.g.text(glyph, if matches!(h, Hit::Delete(_)) { 13.0 } else { 10.0 }, REGULAR, 24.0, false, 24.0)?;
            p.text(&g, r.x + (r.w - g.w) / 2.0, r.y + (r.h - g.h) / 2.0, Color(CARD_INK2, 1.0));
        }
    }
    if rv.steps.len() > ROWS_SHOWN {
        let more = format!("steps {}-{} of {} (scroll for more)", scroll + 1, scroll + shown, rv.steps.len());
        let m = p.g.text(&more, 11.0, REGULAR, 300.0, false, 20.0)?;
        p.text(&m, PAD + 50.0, l.rows_top + shown as f32 * ROW_H + 2.0, Color(CARD_INK2, 1.0));
    }
    // How do I know it worked?
    let q = p.g.text("How do I know it worked?", 13.0, MEDIUM, 300.0, false, 20.0)?;
    p.text(&q, PAD, l.check.y - 24.0, Color(CARD_INK, 1.0));
    p.stroke_round(l.check.inflate(-0.5), 8.0, Color(CARD_LINE, 1.0), 1.0);
    let bx = RectF::new(l.check.x + 14.0, l.check.y + 11.0, 18.0, 18.0);
    let (line, after) = match &rv.check {
        Some(c) => (
            format!("\u{201C}{}\u{201D} still shows at the end", c.label),
            format!("after step {}", c.after + 1),
        ),
        None => ("No check found: it will only show the steps".to_string(), String::new()),
    };
    if rv.has_check() {
        p.fill_round(bx, 4.0, Color(blue::MID, 1.0));
        tick(p, bx)?;
    } else {
        p.stroke_round(bx, 4.0, Color(CARD_INK2, 0.8), 1.4);
    }
    let after_t = p.g.text(&after, 11.5, REGULAR, 100.0, false, 20.0)?;
    let lt = p.g.text(&line, 13.0, REGULAR, l.check.w - 60.0 - after_t.w, false, 20.0)?;
    p.text(&lt, bx.x + 28.0, l.check.y + (40.0 - lt.h) / 2.0, Color(CARD_INK, 1.0));
    p.text(&after_t, l.check.x + l.check.w - 14.0 - after_t.w, l.check.y + (40.0 - after_t.h) / 2.0, Color(CARD_INK2, 1.0));
    // Footer: the note (or "Kept on this PC only"), Discard, Save routine.
    let (_, save) = l.hits.iter().find(|(h, _)| *h == Hit::Save).copied().unwrap_or((Hit::Save, RectF::default()));
    let (_, discard) = l.hits.iter().find(|(h, _)| *h == Hit::Discard).copied().unwrap_or((Hit::Discard, RectF::default()));
    let foot = if note.is_empty() { "\u{1F512} Kept on this PC only" } else { note };
    let ft = p.g.text(foot, 12.0, REGULAR, discard.x - PAD - 8.0, true, 40.0)?;
    p.text(&ft, PAD, save.y + (save.h - ft.h) / 2.0, Color(if note.is_empty() { CARD_INK2 } else { 0xB42318 }, 1.0));
    p.fill_round(discard, 8.0, Color(if hover == Some(Hit::Discard) { 0xF2F4F7 } else { 0xFFFFFF }, 1.0));
    p.stroke_round(discard.inflate(-0.5), 8.0, Color(0xC9CED8, 1.0), 1.0);
    let dt = p.g.text("Discard", 13.5, MEDIUM, 90.0, false, 24.0)?;
    p.text(&dt, discard.x + (discard.w - dt.w) / 2.0, discard.y + (discard.h - dt.h) / 2.0, Color(CARD_INK, 1.0));
    let sb = if hover == Some(Hit::Save) { 0x185FCC } else { SAVE_BLUE };
    p.fill_round(save, 8.0, Color(sb, 1.0));
    let stx = p.g.text("Save routine", 13.5, SEMIBOLD, 130.0, false, 24.0)?;
    p.text(&stx, save.x + (save.w - stx.w) / 2.0, save.y + (save.h - stx.h) / 2.0, Color(0xFFFFFF, 1.0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_layout_hits_rows_buttons_and_scrolls() {
        let l = layout(3, 0, &[false, true, false]);
        assert_eq!(hit(&l, l.name.x + 5.0, l.name.y + 5.0), Some(Hit::Name));
        let del = l.hits.iter().find(|(h, _)| *h == Hit::Delete(2)).unwrap().1;
        assert_eq!(hit(&l, del.x + 2.0, del.y + 2.0), Some(Hit::Delete(2)));
        assert!(l.hits.iter().any(|(h, _)| *h == Hit::Keep(1)));
        assert!(!l.hits.iter().any(|(h, _)| *h == Hit::Keep(0)));
        let save = l.hits.iter().find(|(h, _)| *h == Hit::Save).unwrap().1;
        assert!(save.y + save.h < l.h);
        // Scrolled: the first row shown is step 10.
        let l = layout(20, 10, &[]);
        assert!(l.hits.iter().any(|(h, _)| *h == Hit::Up(10)));
        assert!(!l.hits.iter().any(|(h, _)| *h == Hit::Up(9)));
        assert!(!l.hits.iter().any(|(h, _)| *h == Hit::Up(10 + ROWS_SHOWN)));
        assert_eq!(rail_h(50), rail_h(RAIL_SHOW));
    }
}
