//! Screen frames for the live model: how often, which ones, and when none.
//! Port of Freefall's `LiveAgent.frame_gap` / `diff_box` and the 1 fps cap
//! of `providers/gemini_live.py`.
//!
//! - The backend's fps while the user talks, a tool runs or a little after
//!   either; one frame per `idle_gap_s` otherwise.
//! - For `burst_s` after an action, changed frames go out at the backend's
//!   `burst_fps` (the next step usually depends on what just changed). Gemini
//!   Live has no burst rate, so it never goes over 1 fps; only the fake bursts.
//! - A frame that did not change is never sent.
//! - A block-listed window anywhere on the captured monitor: no frame at all.

/// Seconds since the session started (a plain clock keeps this testable).
pub type Secs = f64;

#[derive(Debug, Clone)]
pub struct Pacer {
    pub max_fps: f64,
    pub burst_fps: f64,
    pub idle_gap_s: f64,
    pub busy_hold_s: f64,
    pub burst_s: f64,
    pub last_voice: Option<Secs>,
    pub last_tool: Option<Secs>,
    pub last_act: Option<Secs>,
    pub tools_running: bool,
}

impl Pacer {
    pub fn new(max_fps: f64, burst_fps: f64) -> Pacer {
        Pacer {
            max_fps,
            burst_fps,
            idle_gap_s: 3.0,
            busy_hold_s: 4.0,
            burst_s: 2.0,
            last_voice: None,
            last_tool: None,
            last_act: None,
            tools_running: false,
        }
    }

    /// Seconds between frames right now.
    pub fn gap(&self, now: Secs) -> f64 {
        let fast = 1.0 / self.max_fps.max(0.05);
        let within = |t: Option<Secs>, s: f64| t.is_some_and(|t| now - t < s);
        if within(self.last_act, self.burst_s) {
            return fast.min(1.0 / self.burst_fps.max(0.05));
        }
        let busy = within(self.last_voice, 1.0) || within(self.last_tool, self.busy_hold_s) || self.tools_running;
        if busy { fast } else { fast.max(self.idle_gap_s) }
    }

    /// Whether a frame may go now, given when the last one went.
    pub fn due(&self, now: Secs, last_sent: Option<Secs>) -> bool {
        last_sent.is_none_or(|t| now - t >= self.gap(now) - 1e-9)
    }
}

/// A 160-pixel-wide grayscale thumbnail of a packed BGRA image.
pub fn thumb(width: u32, height: u32, bgra: &[u8]) -> (u32, u32, Vec<u8>) {
    let tw = 160u32.min(width.max(1));
    let th = ((height as u64 * tw as u64) / width.max(1) as u64).max(1) as u32;
    let mut out = Vec::with_capacity((tw * th) as usize);
    for ty in 0..th {
        let y = (ty as u64 * height as u64 / th as u64) as usize;
        for tx in 0..tw {
            let x = (tx as u64 * width as u64 / tw as u64) as usize;
            let i = (y * width as usize + x) * 4;
            let (b, g, r) = (
                *bgra.get(i).unwrap_or(&0) as u32,
                *bgra.get(i + 1).unwrap_or(&0) as u32,
                *bgra.get(i + 2).unwrap_or(&0) as u32,
            );
            out.push(((r * 299 + g * 587 + b * 114) / 1000) as u8);
        }
    }
    (tw, th, out)
}

/// The changed fraction (0..1) between two thumbnails; 1.0 when the size changed.
pub fn changed(prev: Option<&(u32, u32, Vec<u8>)>, cur: &(u32, u32, Vec<u8>), threshold: u8) -> f64 {
    let Some(p) = prev else { return 1.0 };
    if p.0 != cur.0 || p.1 != cur.1 {
        return 1.0;
    }
    let n = cur.2.len().max(1);
    let diff =
        p.2.iter()
            .zip(&cur.2)
            .filter(|(a, b)| a.abs_diff(**b) > threshold)
            .count();
    diff as f64 / n as f64
}

/// Live video frames (speed + stability, 21 Dec 2026): long edge in pixels.
/// Gemini's MEDIA_RESOLUTION_LOW bills a fixed count per frame, so a smaller
/// frame saves upload bytes and time on a slow link, not tokens; fewer frames
/// save tokens. Grounding and `check` keep their own `MAX_EDGE` capture.
pub const VIDEO_EDGE: u32 = 768;
/// JPEG quality of a video frame.
pub const VIDEO_QUALITY: f32 = 0.6;
/// The changed share of the thumbnail below which a frame counts as the
/// same screen (a blinking caret, a clock tick): about 64 of 14,400 pixels.
pub const MIN_CHANGE: f64 = 0.004;
/// Never more than one frame a second.
pub const MIN_GAP_S: f64 = 1.0;

/// Sends a frame only when the screen changed (or one is owed: the user
/// started talking, an action finished), never above 1 fps.
#[derive(Debug, Default, Clone)]
pub struct VideoGate {
    last_sent: Option<Secs>,
    owed: bool,
    pub sent: u32,
    pub same: u32,
}

impl VideoGate {
    /// One fresh frame is owed, changed or not.
    pub fn owe(&mut self) {
        self.owed = true;
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn owed(&self) -> bool {
        self.owed
    }
    fn gap_ok(&self, now: Secs) -> bool {
        self.last_sent.is_none_or(|t| now - t >= MIN_GAP_S - 1e-9)
    }
    /// Whether to capture now: the pacer says a frame is due, or one is owed.
    pub fn want(&self, now: Secs, due: bool) -> bool {
        self.gap_ok(now) && (due || self.owed)
    }
    /// A captured frame whose thumbnail changed by `change` (0..1): send it?
    pub fn decide(&mut self, now: Secs, change: f64) -> bool {
        if !self.gap_ok(now) {
            return false;
        }
        if change >= MIN_CHANGE || self.owed {
            return true;
        }
        self.same += 1;
        false
    }
    /// The frame went out.
    pub fn mark_sent(&mut self, now: Secs) {
        self.last_sent = Some(now);
        self.owed = false;
        self.sent += 1;
    }
    pub fn last_sent(&self) -> Option<Secs> {
        self.last_sent
    }
}

/// What to do with the next capture.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameGate {
    /// Capture and (if changed) send.
    Send,
    /// A block-listed window is on screen: capture nothing, send nothing.
    /// `announce` is true the first time (tell the model the screen is hidden).
    Hidden { why: String, announce: bool },
}

/// The block-list check, run before every capture and again before every send.
pub fn frame_gate(blocked: Option<String>, was_hidden: bool) -> FrameGate {
    match blocked {
        Some(why) => FrameGate::Hidden {
            why,
            announce: !was_hidden,
        },
        None => FrameGate::Send,
    }
}

/// The note for the model while the screen is hidden.
pub fn hidden_note(why: &str) -> String {
    format!(
        "[Updraft] The screen is hidden from you: a private window is showing ({why}). \
         You get no frames and no action runs until it is gone. Tell the user in a few words."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_follows_activity() {
        let mut p = Pacer::new(1.0, 1.0);
        assert_eq!(p.gap(100.0), 3.0, "idle: one frame per 3 s");
        p.last_voice = Some(99.5);
        assert_eq!(p.gap(100.0), 1.0, "the user is talking: 1 fps");
        assert_eq!(p.gap(101.0), 3.0);
        p.last_tool = Some(100.0);
        assert_eq!(p.gap(103.0), 1.0, "a tool ran in the last 4 s");
        assert_eq!(p.gap(104.5), 3.0);
        p.tools_running = true;
        assert_eq!(p.gap(200.0), 1.0);
        p.tools_running = false;
        p.last_act = Some(200.0);
        assert_eq!(p.gap(201.0), 1.0, "Gemini has no burst rate: never over 1 fps");
        let mut f = Pacer::new(1.0, 2.5);
        f.last_act = Some(10.0);
        assert!((f.gap(11.0) - 0.4).abs() < 1e-9, "the fake bursts at 2.5 fps");
        assert_eq!(f.gap(12.5), 3.0);
        assert!(f.due(13.0, None));
        assert!(!f.due(13.0, Some(12.0)));
        assert!(f.due(15.0, Some(12.0)));
    }

    fn img(w: u32, h: u32, v: u8) -> Vec<u8> {
        let mut d = vec![v; (w * h * 4) as usize];
        for px in d.chunks_mut(4) {
            px[3] = 255;
        }
        d
    }

    #[test]
    fn only_changed_frames_count() {
        let a = thumb(320, 180, &img(320, 180, 10));
        assert_eq!((a.0, a.1, a.2.len()), (160, 90, 160 * 90));
        let same = thumb(320, 180, &img(320, 180, 10));
        assert_eq!(changed(Some(&a), &same, 24), 0.0);
        let slight = thumb(320, 180, &img(320, 180, 30));
        assert_eq!(
            changed(Some(&a), &slight, 24),
            0.0,
            "below the threshold (noise, compression)"
        );
        let mut d = img(320, 180, 10);
        for y in 0..90 {
            for x in 0..160 {
                d[((y * 320 + x) * 4) as usize] = 250;
                d[((y * 320 + x) * 4 + 1) as usize] = 250;
                d[((y * 320 + x) * 4 + 2) as usize] = 250;
            }
        }
        let quarter = thumb(320, 180, &d);
        let f = changed(Some(&a), &quarter, 24);
        assert!((f - 0.25).abs() < 0.02, "{f}");
        assert_eq!(changed(None, &a, 24), 1.0);
        assert_eq!(changed(Some(&thumb(100, 100, &img(100, 100, 0))), &a, 24), 1.0);
    }

    #[test]
    fn the_video_gate_sends_changes_and_owed_frames_at_most_1fps() {
        let mut g = VideoGate::default();
        assert!(g.want(0.0, true));
        assert!(g.decide(0.0, 1.0), "the first frame always goes");
        g.mark_sent(0.0);
        assert!(!g.want(0.5, true), "never above 1 fps");
        assert!(!g.decide(0.5, 1.0));
        assert!(!g.decide(1.2, 0.0), "the same screen is not sent again");
        assert!(!g.decide(1.3, 0.003), "a caret blink is the same screen");
        assert_eq!(g.same, 2);
        assert!(g.decide(1.4, 0.02), "a real change goes");
        g.mark_sent(1.4);
        // The user started talking: one fresh frame even though nothing changed.
        g.owe();
        assert!(!g.want(1.9, false), "owed, but still 1 fps");
        assert!(g.want(2.4, false));
        assert!(g.decide(2.4, 0.0));
        g.mark_sent(2.4);
        assert!(!g.owed(), "the owed frame is paid");
        assert!(!g.decide(9.0, 0.0), "a still screen sends nothing more");
        assert_eq!(g.sent, 3);
        const { assert!(VIDEO_EDGE <= 768 && VIDEO_QUALITY <= 0.6) };
    }

    #[test]
    fn block_listed_windows_hide_the_screen() {
        assert_eq!(frame_gate(None, true), FrameGate::Send);
        assert_eq!(
            frame_gate(Some("KeePass.exe".into()), false),
            FrameGate::Hidden {
                why: "KeePass.exe".into(),
                announce: true
            }
        );
        assert_eq!(
            frame_gate(Some("KeePass.exe".into()), true),
            FrameGate::Hidden {
                why: "KeePass.exe".into(),
                announce: false
            }
        );
        assert!(hidden_note("x").contains("hidden"));
    }
}
