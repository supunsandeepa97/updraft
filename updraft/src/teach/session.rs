//! One recording at a time: start (refused on a private window), pause
//! and resume, the rail's view, and finish (hooks off at once, then the
//! review card's model) or cancel. Run log: `teach.start`, `teach.step`
//! (counts and kinds only), `teach.pause`, `teach.save` / `teach.discard`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::json;

use super::hook::{self, Hooks};
use super::{Chip, Recorder, Review, chips, private_reason};
use crate::log::{Log, runs_dir};
use crate::winsys;

struct Session {
    rec: Arc<Mutex<Recorder>>,
    stop: Arc<AtomicBool>,
    hooks: Option<Hooks>,
    worker: Option<JoinHandle<()>>,
    log: Arc<Log>,
    started: f64,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the overlay shows while recording.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub user_paused: bool,
    pub private: Option<String>,
    pub chips: Vec<Chip>,
    /// Bumped on every change (the newest chip slides in).
    pub seq: u64,
    pub steps: usize,
    pub too_long: bool,
    pub cancelled: bool,
}

pub fn active() -> bool {
    session().is_some()
}

/// Start recording. `real_hooks` false: only the test feed writes events
/// (`--teach-test`; no real input is watched or made).
pub fn start(block: Vec<String>, via: &str, real_hooks: bool, changed: fn()) -> Result<(), String> {
    let mut s = session();
    if s.is_some() {
        return Err("Updraft is already watching".into());
    }
    if let Some(f) = winsys::user_window()
        && let Some(app) = private_reason(&block, &f.exe, &f.title)
    {
        return Err(format!("Recording can't start on {app}: it is private"));
    }
    let rx = hook::open_sink();
    let hooks = if real_hooks {
        match Hooks::install() {
            Ok(h) => Some(h),
            Err(e) => {
                hook::close_sink();
                return Err(e);
            }
        }
    } else {
        None
    };
    let rec = Arc::new(Mutex::new(Recorder::new(super::CLICK_SLOP_PX * dpi_scale(), double_click_s())));
    let stop = Arc::new(AtomicBool::new(false));
    let log = Arc::new(Log::new(Some(runs_dir())));
    log.record("teach.start", json!({"via": via, "hooks": real_hooks}));
    let worker = {
        let (rec, stop, log) = (rec.clone(), stop.clone(), log.clone());
        std::thread::Builder::new()
            .name("updraft-teach-uia".into())
            .spawn(move || super::resolve::run(rx, rec, block, stop, log, changed))
            .map_err(|e| format!("teach worker: {e}"))?
    };
    *s = Some(Session {
        rec,
        stop,
        hooks,
        worker: Some(worker),
        log,
        started: super::resolve::clock(),
    });
    Ok(())
}

fn dpi_scale() -> f64 {
    // SAFETY: a plain query.
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() };
    (dpi as f64 / 96.0).max(1.0)
}

fn double_click_s() -> f64 {
    // SAFETY: a plain query.
    let ms = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    (ms as f64 / 1000.0).clamp(0.2, 0.9)
}

/// Pause or resume (Ctrl+Alt+Space, the tray, the pill's Pause chip).
/// Returns the new paused state.
pub fn toggle_pause() -> Option<bool> {
    let s = session();
    let sess = s.as_ref()?;
    let mut r = sess.rec.lock().unwrap_or_else(|e| e.into_inner());
    let on = !r.user_paused;
    r.set_user_paused(on);
    sess.log.record("teach.pause", json!({"paused": on, "why": "user"}));
    Some(on)
}

/// Tick "Keep text" on the newest typing step ("keep that text").
pub fn keep_last_text() -> bool {
    let s = session();
    let Some(sess) = s.as_ref() else { return false };
    let mut r = sess.rec.lock().unwrap_or_else(|e| e.into_inner());
    for i in r.items.iter_mut().rev() {
        if let super::Item::Step(st) = i
            && matches!(st.action, super::Action::Type { .. })
        {
            if st.can_keep() {
                st.keep = true;
                r.seq += 1;
                return true;
            }
            return false;
        }
    }
    false
}

pub fn view() -> Option<View> {
    let s = session();
    let sess = s.as_ref()?;
    let r = sess.rec.lock().unwrap_or_else(|e| e.into_inner());
    Some(View {
        user_paused: r.user_paused,
        private: r.private.clone(),
        chips: chips(&r.items, super::resolve::clock()),
        seq: r.seq,
        steps: r.step_count(),
        too_long: r.too_long,
        cancelled: r.cancelled,
    })
}

/// Stop watching at once (hooks off, worker joined); the recorder.
fn end() -> Option<(Recorder, Arc<Log>, f64)> {
    let mut sess = session().take()?;
    drop(sess.hooks.take());
    hook::close_sink();
    sess.stop.store(true, Ordering::SeqCst);
    if let Some(w) = sess.worker.take() {
        let _ = w.join();
    }
    let rec = sess.rec.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // The worker's copy is wiped; the clone goes to the card.
    sess.rec.lock().unwrap_or_else(|e| e.into_inner()).wipe();
    Some((rec, sess.log, super::resolve::clock() - sess.started))
}

/// "done": the review card's model, or why there is nothing to review.
pub fn finish() -> Option<(Result<Review, String>, Arc<Log>)> {
    let (mut rec, log, secs) = end()?;
    let res = if rec.cancelled {
        Err("Recording cancelled (Esc twice); nothing was kept.".to_string())
    } else if rec.too_long {
        Err(format!("That was too long to learn in one go (over {} steps); nothing was kept.", super::MAX_STEPS))
    } else if rec.step_count() == 0 {
        Err("Nothing was recorded.".to_string())
    } else {
        Ok(Review::new(&rec))
    };
    let mut kinds = std::collections::BTreeMap::new();
    for s in rec.steps() {
        *kinds.entry(s.kind()).or_insert(0u32) += 1;
    }
    log.record(
        "teach.done",
        json!({"steps": rec.step_count(), "kinds": kinds, "secs": secs.round(), "ok": res.is_ok()}),
    );
    rec.wipe();
    Some((res, log))
}

/// Esc twice or the tray: discard everything.
pub fn cancel(why: &str) {
    if let Some((mut rec, log, _)) = end() {
        rec.wipe();
        log.record("teach.discard", json!({"why": why, "steps": rec.step_count()}));
    }
}
