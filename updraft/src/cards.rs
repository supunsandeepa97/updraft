//! Answer cards (Skydive brain, phase 1): light rounded cards stacked
//! beside the target window, one per item ("Leah · Oregon hike: reply about
//! the dates"), newest on top and marked with a dot. They follow the window,
//! and go on Esc or after 60 s. Claude writes `card "title" "text"` (one
//! line per card); Live has the `cards` tool. Pure layout here; drawing is
//! in `ui::render_marks`.

/// Seconds a card stays.
pub const TTL: u32 = 60;
/// Cards shown at once (older ones leave).
pub const MAX: usize = 6;
/// Longest card text (title or body).
pub const MAX_TEXT: usize = 300;
pub const WIDTH: f64 = 300.0;
pub const GAP: f64 = 10.0;
/// From the window's top edge to the first card (below its title bar).
pub const TOP: f64 = 44.0;

/// Which side of the window the stack sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
    /// No room outside: along the window's own right edge, inside it.
    Inside,
}

/// Rects (x, y, w, h) for cards of `heights`, given newest first, beside
/// `win` within `bounds` (all in the same units, DIPs). A card that does
/// not fit below the others gets None (the oldest go first).
pub fn layout(win: [f64; 4], bounds: [f64; 4], heights: &[f64]) -> (Side, Vec<Option<[f64; 4]>>) {
    let [wx, wy, ww, _] = win;
    let [bx, by, bw, bh] = bounds;
    let w = WIDTH.min(bw - 2.0 * GAP).max(80.0);
    let right_room = (bx + bw) - (wx + ww);
    let left_room = wx - bx;
    let (side, x) = if right_room >= w + 2.0 * GAP {
        (Side::Right, wx + ww + GAP)
    } else if left_room >= w + 2.0 * GAP {
        (Side::Left, wx - GAP - w)
    } else {
        (Side::Inside, (wx + ww - GAP - w).max(bx + GAP))
    };
    let top = (wy + TOP).max(by + GAP);
    let bottom = by + bh - GAP;
    let mut y = top;
    let mut out = Vec::with_capacity(heights.len());
    for &h in heights {
        if y + h <= bottom {
            out.push(Some([x, y, w, h]));
            y += h + GAP;
        } else {
            out.push(None);
        }
    }
    (side, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: [f64; 4] = [0.0, 0.0, 1920.0, 1080.0];

    #[test]
    fn cards_stack_to_the_right_of_the_window_newest_first() {
        let (side, r) = layout([100.0, 100.0, 900.0, 700.0], SCREEN, &[80.0, 60.0]);
        assert_eq!(side, Side::Right);
        assert_eq!(r[0], Some([1010.0, 144.0, WIDTH, 80.0]));
        assert_eq!(r[1], Some([1010.0, 234.0, WIDTH, 60.0]));
    }

    #[test]
    fn left_when_the_right_is_full_inside_when_both_are() {
        let (side, r) = layout([700.0, 50.0, 1200.0, 900.0], SCREEN, &[80.0]);
        assert_eq!(side, Side::Left);
        assert_eq!(r[0].unwrap()[0], 700.0 - GAP - WIDTH);
        let (side, r) = layout([0.0, 0.0, 1920.0, 1040.0], SCREEN, &[80.0]);
        assert_eq!(side, Side::Inside);
        assert_eq!(r[0].unwrap()[0], 1920.0 - GAP - WIDTH);
        assert_eq!(r[0].unwrap()[1], TOP);
    }

    #[test]
    fn cards_that_do_not_fit_are_left_out_oldest_first() {
        let (_, r) = layout([100.0, 100.0, 900.0, 700.0], [0.0, 0.0, 1920.0, 400.0], &[100.0, 100.0, 100.0]);
        assert!(r[0].is_some() && r[1].is_some());
        assert!(r[2].is_none());
    }

    #[test]
    fn a_window_above_the_screen_top_still_starts_on_screen() {
        let (_, r) = layout([100.0, -500.0, 900.0, 700.0], SCREEN, &[50.0]);
        assert_eq!(r[0].unwrap()[1], GAP);
    }
}
