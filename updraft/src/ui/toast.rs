//! Job toasts (decision 7, 21 Dec 2026): small cards for a job Gemini
//! handed to Claude, stacked under each other beside the task pill. Pure:
//! the stack, its enter / shift / exit motion and when each card goes.

use super::anim::{self, Motion};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Working,
    NeedsYou,
    Done,
    Failed,
}

impl Tone {
    /// The dot: blue working, violet needs you, teal done, rose failed.
    pub fn dot(self, warm: bool) -> u32 {
        use super::anim::blue;
        match (self, warm) {
            (Tone::Working, false) => blue::MID,
            (Tone::Working, true) => 0xEE5A2B,
            (Tone::NeedsYou, _) => blue::VIOLET,
            (Tone::Done, _) => blue::TEAL,
            (Tone::Failed, _) => blue::ROSE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u32,
    pub tone: Tone,
    pub title: String,
    pub line: String,
    pub born: f64,
    /// When it leaves by itself (None: it stays, "needs you").
    pub until: Option<f64>,
    pub exit: Option<f64>,
    /// Its slot changed at this time (older cards move down).
    pub moved: Option<(usize, f64)>,
}

pub const MAX: usize = 3;
pub const W: f64 = 260.0;
pub const GAP: f64 = 8.0;

#[derive(Clone, Debug, Default)]
pub struct Toasts {
    pub list: Vec<Toast>,
    next: u32,
}

/// One card as drawn: its slot offset (DIP), scale, opacity and x slide.
#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    pub y: f64,
    pub dx: f64,
    pub scale: f64,
    pub alpha: f64,
    /// The glass sheen on appear (phase 0..1), None after it or when calm.
    pub sheen: Option<f64>,
}

fn slot_pose(slot: usize) -> (f64, f64) {
    match slot {
        0 => (1.0, 1.0),
        1 => (0.96, 0.70),
        _ => (0.92, 0.45),
    }
}

impl Toasts {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn live(&self) -> Vec<usize> {
        (0..self.list.len()).filter(|&i| self.list[i].exit.is_none()).collect()
    }

    /// The slot (0 = top, newest) of a live card.
    fn slot(&self, i: usize) -> usize {
        self.live().iter().rev().position(|&j| j == i).unwrap_or(0)
    }

    /// A job update. A step replaces the line of the top working card.
    pub fn add(&mut self, tone: Tone, title: &str, line: &str, now: f64, stay: f64) {
        let until = (tone != Tone::NeedsYou).then_some(now + stay);
        // "Needs you" ends when anything else arrives.
        if tone != Tone::NeedsYou {
            for t in self.list.iter_mut() {
                if t.exit.is_none() && t.tone == Tone::NeedsYou {
                    t.exit = Some(now);
                }
            }
        }
        if tone == Tone::Working
            && let Some(&top) = self.live().last()
            && self.list[top].tone == Tone::Working
        {
            let t = &mut self.list[top];
            t.line = line.to_string();
            t.until = until;
            return;
        }
        let before: Vec<(usize, usize)> = self.live().into_iter().map(|i| (i, self.slot(i))).collect();
        let live = self.live();
        if live.len() >= MAX {
            self.list[live[0]].exit = Some(now);
        }
        self.next += 1;
        self.list.push(Toast {
            id: self.next,
            tone,
            title: title.to_string(),
            line: line.to_string(),
            born: now,
            until,
            exit: None,
            moved: None,
        });
        for (i, old) in before {
            if self.list[i].exit.is_none() {
                self.list[i].moved = Some((old, now));
            }
        }
    }

    /// Time passes: cards past their time start leaving; gone ones go.
    pub fn tick(&mut self, now: f64, reduce: bool) -> bool {
        let mut changed = false;
        for t in self.list.iter_mut() {
            if t.exit.is_none() && t.until.is_some_and(|u| now >= u) {
                t.exit = Some(now);
                changed = true;
            }
        }
        let n = self.list.len();
        let out = if reduce { Motion::REDUCED } else { Motion::TOAST_OUT };
        self.list.retain(|t| t.exit.is_none_or(|e| now - e < out));
        changed || n != self.list.len()
    }

    pub fn animating(&self, now: f64, reduce: bool) -> bool {
        let d = if reduce { Motion::REDUCED } else { Motion::TOAST_IN };
        self.list.iter().any(|t| {
            now - t.born < d
                || (!reduce && now - t.born < super::fx::Timing::SHEEN)
                || t.exit.is_some() || t.moved.is_some_and(|(_, at)| !reduce && now - at < Motion::TOAST_SHIFT)
        })
    }

    /// Each card's pose (same order as `list`), with `h` the card height.
    pub fn poses(&self, now: f64, h: f64, reduce: bool) -> Vec<Pose> {
        self.list
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let slot = if t.exit.is_none() { self.slot(i) } else { MAX - 1 };
                let (s1, a1) = slot_pose(slot);
                let y1 = slot as f64 * (h + GAP);
                let (mut y, mut scale, mut alpha) = (y1, s1, a1);
                if let Some((old, at)) = t.moved
                    && !reduce
                {
                    let k = anim::ease_std(anim::progress(now - at, Motion::TOAST_SHIFT));
                    let (s0, a0) = slot_pose(old);
                    let y0 = old as f64 * (h + GAP);
                    y = y0 + (y1 - y0) * k;
                    scale = s0 + (s1 - s0) * k;
                    alpha = a0 + (a1 - a0) * k;
                }
                let mut dx = 0.0;
                // Enter: from x+12, y-8.
                let k_in = if reduce {
                    anim::progress(now - t.born, Motion::REDUCED)
                } else {
                    anim::ease_out(anim::progress(now - t.born, Motion::TOAST_IN))
                };
                if !reduce {
                    dx += 12.0 * (1.0 - k_in);
                    y -= 8.0 * (1.0 - k_in);
                }
                alpha *= k_in;
                if let Some(e) = t.exit {
                    let d = if reduce { Motion::REDUCED } else { Motion::TOAST_OUT };
                    let k = anim::ease_in(anim::progress(now - e, d));
                    if !reduce {
                        dx += 12.0 * k;
                    }
                    alpha *= 1.0 - k;
                }
                Pose { y, dx, scale, alpha, sheen: super::fx::sheen(now - t.born, reduce) }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_stack_three_and_steps_update_the_top_card() {
        let mut t = Toasts::default();
        t.add(Tone::Working, "Sales report", "opening Excel", 0.0, 6.0);
        t.add(Tone::Working, "Sales report", "typing the totals", 0.5, 6.0);
        assert_eq!(t.list.len(), 1, "a step updates the working card");
        assert_eq!(t.list[0].line, "typing the totals");
        t.add(Tone::NeedsYou, "Sales report", "click Yes to send", 1.0, 6.0);
        assert!(t.list[1].until.is_none(), "needs-you stays");
        t.add(Tone::Done, "Sales report", "sent", 2.0, 6.0);
        assert!(t.list[1].exit.is_some(), "needs-you goes when the job moves on");
        t.add(Tone::Failed, "Other", "x", 3.0, 6.0);
        t.add(Tone::Done, "Third", "y", 3.1, 6.0);
        assert!(t.live().len() <= MAX);
        // Auto-dismiss after 6 s, then the exit, then gone.
        t.tick(20.0, false);
        t.tick(20.0 + Motion::TOAST_OUT + 0.01, false);
        assert!(t.is_empty());
    }

    #[test]
    fn older_cards_move_down_and_shrink() {
        let mut t = Toasts::default();
        t.add(Tone::Done, "A", "a", 0.0, 6.0);
        t.add(Tone::Failed, "B", "b", 1.0, 6.0);
        let p = t.poses(2.0, 50.0, false);
        assert!((p[0].y - 58.0).abs() < 1e-9 && (p[0].scale - 0.96).abs() < 1e-9 && (p[0].alpha - 0.70).abs() < 1e-9);
        assert_eq!((p[1].y, p[1].scale, p[1].alpha), (0.0, 1.0, 1.0));
        // Entering: offset right and up, fading in.
        let p = t.poses(1.05, 50.0, false);
        assert!(p[1].dx > 0.0 && p[1].y < 0.0 && p[1].alpha < 1.0);
        // Reduce-motion: no slide.
        let p = t.poses(1.05, 50.0, true);
        assert_eq!(p[1].dx, 0.0);
        assert!(!t.animating(5.0, false));
    }
}
