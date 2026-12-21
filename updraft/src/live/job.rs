//! "Gemini talks, Claude works": a job Gemini Live hands to Claude.
//!
//! Gemini calls `delegate {task, app?}`; the job runs Updraft's typed-task
//! pipeline (the same `task::run_request` the command box uses: gate, risk
//! floor, confirm pill, memory recall and replay, own pointer) on a thread of
//! its own while Gemini keeps talking. Its progress comes back to Gemini as
//! "[job update] ..." context, throttled by `Throttle`. `job_say` passes the
//! user's corrections to it; `job_stop`, a spoken stop, Esc twice, the pill's
//! stop button and the end of Live stop it.
//!
//! Pure parts (the control block, the throttle, the update texts) live here
//! so they are unit-tested; the Windows side (`session::LiveJobs`) starts
//! the thread.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Progress updates reach Gemini at most this often (done, fail and
/// confirm go at once).
pub const UPDATE_GAP: Duration = Duration::from_secs(4);
/// A progress update waits until neither the user nor Gemini has made a
/// sound for this long, so it never talks over anyone.
pub const QUIET: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A step of the job (throttled, context only).
    Step,
    /// The confirm pill waits for the user's click.
    Confirm,
    Fail,
    Done,
}

impl Kind {
    pub fn urgent(self) -> bool {
        !matches!(self, Kind::Step)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Step => "step",
            Kind::Confirm => "confirm",
            Kind::Fail => "fail",
            Kind::Done => "done",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub kind: Kind,
    pub text: String,
}

/// The running job, shared by the events thread, the job thread and the UI
/// (it sits in `Flags`). One job at a time.
#[derive(Debug, Default)]
pub struct JobCtl {
    pub running: AtomicBool,
    /// `job_stop`, a spoken stop: the job's surface reports a stop.
    pub stop: AtomicBool,
    /// Claude's lines act on the PC now (the orb shows Working).
    pub acting: AtomicBool,
    /// Claude is writing its lines (the orb shows Thinking).
    pub thinking: AtomicBool,
    /// The confirm pill waits for the job.
    pub confirming: AtomicBool,
    seq: AtomicU64,
    id: Mutex<String>,
    title: Mutex<String>,
    corrections: Mutex<Vec<String>>,
    updates: Mutex<VecDeque<Update>>,
    /// The same updates for the UI's job toasts (a separate feed: Gemini's
    /// drain never takes them).
    toasts: Mutex<Vec<Update>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl JobCtl {
    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Claim the slot for a new job; None when one already runs.
    pub fn begin(&self, title: &str) -> Option<String> {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let id = format!("job{n}");
        *lock(&self.id) = id.clone();
        *lock(&self.title) = title.to_string();
        lock(&self.corrections).clear();
        self.stop.store(false, Ordering::SeqCst);
        self.acting.store(false, Ordering::SeqCst);
        self.thinking.store(false, Ordering::SeqCst);
        self.confirming.store(false, Ordering::SeqCst);
        Some(id)
    }

    /// The job ended (or never started): the slot is free again.
    pub fn finish(&self) {
        self.acting.store(false, Ordering::SeqCst);
        self.thinking.store(false, Ordering::SeqCst);
        self.confirming.store(false, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn id(&self) -> String {
        lock(&self.id).clone()
    }
    pub fn title(&self) -> String {
        lock(&self.title).clone()
    }

    /// A correction from the user (`job_say`), for the job's next look.
    pub fn say(&self, text: &str) {
        lock(&self.corrections).push(text.to_string());
    }
    pub fn take_correction(&self) -> Option<String> {
        let mut q = lock(&self.corrections);
        (!q.is_empty()).then(|| q.remove(0))
    }

    pub fn push(&self, kind: Kind, text: &str) {
        let text = short(text.trim(), 300);
        lock(&self.toasts).push(Update { kind, text: text.clone() });
        lock(&self.updates).push_back(Update { kind, text });
    }
    /// The job toasts' feed (the UI takes them each frame).
    pub fn take_toasts(&self) -> Vec<Update> {
        std::mem::take(&mut *lock(&self.toasts))
    }
    pub fn drain(&self) -> Vec<Update> {
        lock(&self.updates).drain(..).collect()
    }
}

pub fn short(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('\u{2026}');
    }
    out
}

/// What Gemini gets for an update. Done, fail and confirm ask for a spoken
/// answer; steps are context only.
pub fn update_text(id: &str, u: &Update) -> String {
    match u.kind {
        Kind::Step => format!(
            "[job update] {id} progress: {}. (Context only: stay quiet unless the user asks how it is going.)",
            u.text
        ),
        Kind::Confirm => format!(
            "[job update] {id} is waiting: {}. Tell the user in one short sentence to click Yes on the pill if they want it (a spoken yes does not count).",
            u.text
        ),
        Kind::Fail => format!(
            "[job update] {id} failed: {}. Tell the user plainly in one short sentence.",
            u.text
        ),
        Kind::Done => format!(
            "[job update] {id} done: {}. Tell the user the result in one short sentence.",
            u.text
        ),
    }
}

/// Progress for Gemini at most once per `UPDATE_GAP`, never while someone
/// talks; done, fail and confirm at once. A newer step replaces a waiting one.
#[derive(Debug, Default)]
pub struct Throttle {
    last: Option<Instant>,
    pending: Option<Update>,
}

impl Throttle {
    /// A new update; Some when it should go now.
    pub fn push(&mut self, u: Update, now: Instant, quiet: bool) -> Option<Update> {
        if u.kind.urgent() {
            // The end (or the pill) says more than any step still waiting.
            self.pending = None;
            self.last = Some(now);
            return Some(u);
        }
        self.pending = Some(u);
        self.tick(now, quiet)
    }

    /// Called often: the waiting step, once its time has come.
    pub fn tick(&mut self, now: Instant, quiet: bool) -> Option<Update> {
        self.pending.as_ref()?;
        if !quiet || self.last.is_some_and(|t| now.saturating_duration_since(t) < UPDATE_GAP) {
            return None;
        }
        self.last = Some(now);
        self.pending.take()
    }

    /// The job ended: a step still waiting is dropped.
    pub fn reset(&mut self) {
        self.pending = None;
    }
}

/// The request Claude gets: the user's words, and the app when Gemini named it.
pub fn request(task: &str, app: &str) -> String {
    let task = task.trim();
    let app = app.trim();
    if app.is_empty() || task.to_lowercase().contains(&app.to_lowercase()) {
        task.to_string()
    } else {
        format!("{task} (in {app})")
    }
}

/// Starts delegated jobs (Windows: `session::LiveJobs`; tests: a fake).
pub trait Jobs: Send + Sync {
    /// Err with a plain reason when Claude cannot be used (CLI missing).
    fn available(&self) -> Result<(), String>;
    /// Run `request` on a thread of its own; `ctl` (already begun) is
    /// updated as it goes and finished when it ends.
    fn start(&self, request: String) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(kind: Kind, t: &str) -> Update {
        Update { kind, text: t.into() }
    }

    #[test]
    fn one_job_at_a_time() {
        let c = JobCtl::default();
        assert_eq!(c.begin("add numbers").as_deref(), Some("job1"));
        assert!(c.running());
        assert!(c.begin("another").is_none());
        assert_eq!(c.title(), "add numbers");
        c.say("also bold");
        assert_eq!(c.take_correction().as_deref(), Some("also bold"));
        assert!(c.take_correction().is_none());
        c.finish();
        assert!(!c.running());
        assert_eq!(c.begin("next").as_deref(), Some("job2"));
    }

    #[test]
    fn steps_are_throttled_and_the_end_goes_at_once() {
        let mut th = Throttle::default();
        let t0 = Instant::now();
        // The first step goes when quiet.
        assert!(th.push(up(Kind::Step, "a"), t0, true).is_some());
        // Within 4 s: held, and a newer step replaces it.
        assert!(th.push(up(Kind::Step, "b"), t0 + Duration::from_secs(1), true).is_none());
        assert!(th.push(up(Kind::Step, "c"), t0 + Duration::from_secs(2), true).is_none());
        assert!(th.tick(t0 + Duration::from_secs(3), true).is_none());
        // After 4 s but someone talks: still held.
        assert!(th.tick(t0 + Duration::from_secs(5), false).is_none());
        assert_eq!(th.tick(t0 + Duration::from_secs(5), true).unwrap().text, "c");
        assert!(th.tick(t0 + Duration::from_secs(20), true).is_none());
        // Confirm and done are never held, even while someone talks, and
        // they drop a waiting step.
        assert!(th.push(up(Kind::Step, "d"), t0 + Duration::from_secs(6), true).is_none());
        assert_eq!(th.push(up(Kind::Confirm, "pill"), t0 + Duration::from_secs(6), false).unwrap().kind, Kind::Confirm);
        assert!(th.tick(t0 + Duration::from_secs(30), true).is_none());
        assert_eq!(th.push(up(Kind::Done, "200"), t0 + Duration::from_secs(7), false).unwrap().kind, Kind::Done);
        assert_eq!(th.push(up(Kind::Fail, "x"), t0 + Duration::from_secs(7), false).unwrap().kind, Kind::Fail);
    }

    #[test]
    fn update_texts_and_requests() {
        let d = update_text("job1", &up(Kind::Done, "Calculator shows 200"));
        assert!(d.starts_with("[job update] job1 done: Calculator shows 200"));
        assert!(d.contains("one short sentence"));
        assert!(update_text("job1", &up(Kind::Step, "typed 25")).contains("Context only"));
        assert!(update_text("job1", &up(Kind::Confirm, "send")).contains("click Yes"));
        assert_eq!(request("work out 25 times 4", "Calculator"), "work out 25 times 4 (in Calculator)");
        assert_eq!(request("open calculator and add", "calculator"), "open calculator and add");
        assert_eq!(request(" sum it ", ""), "sum it");
        assert_eq!(short("abcdef", 3), "abc\u{2026}");
    }
}
