//! The live session: backend events in, tool calls out to a worker, voice to
//! the speaker. Port of Freefall's `LiveAgent` (`live/agent.py`) to threads:
//!
//! - **Events thread** (`Agent::run`): transcripts, voice, barge-in, spoken
//!   stop words, usage; `say` and `task add/status/stop` are answered here.
//! - **Worker thread** (`worker`): act / find / check / draw run one at a
//!   time through an `Exec` (the v1 `Runner` on Windows), so every line
//!   passes the same gate, risk floor and confirm pill as a Claude line.
//! - **Delegated jobs** (`delegate`, `job_say`, `job_stop`, see `job.rs`):
//!   answered here at once; the job runs Claude on a thread of its own and
//!   its progress is fed back to the model, throttled, from `run`.
//! - **Call-id dedupe**: a call the server sends again (after a reconnect)
//!   gets its earlier answer and never runs twice.
//! - **Barge-in** (full-duplex models send no `interrupted`): when the user
//!   starts talking the queued voice is dropped and the running call stops
//!   before its next line, answering that the user talked over it. While the
//!   confirm pill waits, talking does not cancel it, and no transcript ever
//!   answers it: only a click (or the pill's key) does.
//! - **Stop words**: an utterance that is only "stop" stops the work (and a
//!   delegated job), drops the voice and refuses tool calls until the user
//!   speaks again. Esc twice ends the whole session.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::stop::is_stop;
use super::tools::{ACT_LINE_LIMIT, BARGED_IN, HEARD_STOP, QUEUED_AFTER_DENY, cards_lines, lines_arg, str_arg};
use super::job::{Jobs, JobCtl, Kind, Throttle, update_text};
use super::{LiveBackend, LiveEvent};
use crate::log::Log;

/// Shared between the events thread, the worker, the frame pump and the UI.
#[derive(Debug, Default)]
pub struct Flags {
    /// The session is ending (Esc twice, the hotkey, the tray, the socket closed).
    pub end: AtomicBool,
    pub end_reason: Mutex<Option<String>>,
    /// Stop the running call before its next line.
    pub cancel: AtomicBool,
    /// The cancel came from the user talking over the agent.
    pub barged: AtomicBool,
    /// A spoken stop word: tool calls are refused until the user speaks again.
    pub heard_stop: AtomicBool,
    /// A call runs on the worker.
    pub busy: AtomicBool,
    /// The delegated Claude job (one at a time).
    pub job: JobCtl,
    /// When Gemini's voice last came in (progress waits until it is quiet).
    pub last_agent: Mutex<Option<Instant>>,
    /// The confirm pill waits: talking does not cancel the call.
    pub confirming: AtomicBool,
    /// The user's own mouse or keyboard while a line acted.
    pub takeover: AtomicBool,
    /// A private (block-listed) window is on screen: no frames, no actions.
    pub hidden: Mutex<Option<String>>,
    pub last_voice: Mutex<Option<Instant>>,
    pub last_tool: Mutex<Option<Instant>>,
    pub last_act: Mutex<Option<Instant>>,
    /// Bumped when a line was denied: calls queued behind it do not run.
    pub denials: AtomicU64,
    /// The call id the worker runs now.
    pub current: Mutex<Option<String>>,
    /// The mic's loudness now, 0..1 as f32 bits (the orb breathes with it).
    pub mic_level: AtomicU32,
    /// Final user utterances so far (the two-strike rule starts over on each).
    pub spoke: AtomicU64,
    /// Outlook or Excel is in front: their content goes to Claude only, so
    /// the screen tools are refused (delegate still works).
    pub office: Mutex<Option<String>>,
    /// Typed requests (the Ctrl+Space box) waiting to go to the model as text turns.
    pub typed: Mutex<VecDeque<String>>,
    /// A session started for typed requests (no microphone) ends by itself
    /// after this many quiet seconds; 0 means it runs until ended.
    pub idle_end_secs: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Flags {
    pub fn end(&self, why: &str) {
        let mut r = lock(&self.end_reason);
        if r.is_none() {
            *r = Some(why.to_string());
        }
        self.end.store(true, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn ended(&self) -> bool {
        self.end.load(Ordering::SeqCst)
    }
    /// Why the running call must stop, if it must (the worker's surface asks).
    pub fn stop_reason(&self) -> Option<String> {
        if self.end.load(Ordering::SeqCst) {
            return Some(lock(&self.end_reason).clone().unwrap_or_else(|| "Live ended".into()));
        }
        if self.takeover.load(Ordering::SeqCst) {
            return Some("you took over (your mouse or keyboard)".into());
        }
        if self.cancel.load(Ordering::SeqCst) {
            return Some(
                if self.barged.load(Ordering::SeqCst) {
                    BARGED_IN
                } else {
                    "stopped by the user"
                }
                .into(),
            );
        }
        None
    }
    pub fn mark(&self, which: &Mutex<Option<Instant>>) {
        *lock(which) = Some(Instant::now());
    }
    pub fn hidden(&self) -> Option<String> {
        lock(&self.hidden).clone()
    }
    /// A typed request for the running session (sent from its events thread).
    pub fn push_typed(&self, text: &str) {
        let t = text.trim();
        if !t.is_empty() {
            lock(&self.typed).push_back(t.to_string());
        }
    }
}

/// A typed-only session waits this long after its last activity before it
/// ends by itself (no screen video keeps streaming after the job).
pub const TYPED_IDLE_SECS: u64 = 25;

/// What the session shows the user.
#[derive(Debug, Clone, PartialEq)]
pub enum UiNote {
    User {
        text: String,
        final_: bool,
    },
    Agent {
        text: String,
        final_: bool,
    },
    Say(String),
    /// What the agent is doing now, in its own words ("click File menu"):
    /// the caption on the AI cursor and the badge.
    Doing(String),
    /// The agent's voice was cut (barge-in, stop).
    Interrupted,
    Status(String),
    Error(String),
}

pub trait LiveUi: Send + Sync {
    fn note(&self, n: UiNote);
}

/// The speaker, as the agent sees it.
pub trait VoiceOut: Send + Sync {
    fn play(&self, pcm: &[u8]);
    /// Drop the queued voice; true when the agent was still talking.
    fn flush(&self) -> bool;
}

/// The tools that touch the PC, run one at a time on the worker thread.
pub trait Exec {
    fn act(&mut self, lines: &[String]) -> Value;
    fn find(&mut self, target: &str) -> Value;
    fn check(&mut self, question: &str) -> Value;
    fn draw(&mut self, lines: &[String]) -> Value;
}

pub struct Call {
    pub id: String,
    pub name: String,
    pub args: Value,
    /// `Flags::denials` when the call was queued.
    pub denials: u64,
}

/// A second identical act/draw within this window, with no new words from
/// the user in between, is not run again (the model sometimes sends the same
/// call twice a second apart: "open brave" twice in the 21 Dec session).
pub const DUPLICATE_WINDOW: Duration = Duration::from_secs(6);

/// What the model is told when a twin of a call is not run.
pub const DUPLICATE_NOTE: &str =
    "duplicate: you already sent this exact call and it ran; one call is enough. Say nothing more about it";

/// The identity of an act/draw call for the duplicate check: the tool and its
/// lines, trimmed, case and spacing ignored.
pub fn call_key(name: &str, args: &Value) -> Option<String> {
    // Round 2: system (volume down x2, media play x2, show_desktop x2), check
    // and cards were sent twice a second apart too.
    if matches!(name, "system" | "check" | "cards" | "job_stop") {
        let norm = |v: &Value| v.to_string().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        return Some(format!("{name}\u{1f}{}", norm(args)));
    }
    if !matches!(name, "act" | "draw") {
        return None;
    }
    let lines = lines_arg(args);
    if lines.is_empty() {
        return None;
    }
    let norm: Vec<String> = lines
        .iter()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
        .collect();
    Some(format!("{name}\u{1f}{}", norm.join("\u{1e}")))
}

/// The duplicate's answer: the original's outcome (so a dry-run or a failure
/// stays honest), marked as a duplicate; "running" when it has none yet.
pub fn duplicate_answer(original: Option<&Value>) -> Value {
    match original {
        // Terse and silent (speed, 21 Dec 2026): each answer is one more model
        // turn, and a full answer made Gemini say "all cleared" four times.
        Some(v) => {
            let mut r = json!({"ok": v.get("ok").cloned().unwrap_or(json!(false)), "duplicate": true,
                               "note": DUPLICATE_NOTE, "scheduling": "SILENT"});
            for k in ["dry_run", "error"] {
                if let Some(x) = v.get(k) {
                    r[k] = x.clone();
                }
            }
            r
        }
        None => json!({"ok": true, "duplicate": true, "running": true, "scheduling": "SILENT",
                       "note": "not started twice: the same action is already running; wait for its result"}),
    }
}

/// Answers by call id (the newest 64): a call delivered again gets the same answer.
#[derive(Debug, Default)]
pub struct Answered {
    map: HashMap<String, Value>,
    order: VecDeque<String>,
    pub running: HashSet<String>,
    /// Calls the server cancelled (Bidi `toolCallCancellation`): not run if
    /// still queued, and never answered (as Freefall).
    pub cancelled: HashSet<String>,
}

impl Answered {
    pub fn put(&mut self, id: &str, v: Value) {
        if id.is_empty() {
            return;
        }
        self.running.remove(id);
        if self.map.insert(id.to_string(), v).is_none() {
            self.order.push_back(id.to_string());
        }
        while self.order.len() > 64 {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
    pub fn get(&self, id: &str) -> Option<&Value> {
        self.map.get(id)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Stats {
    pub tool_calls: u32,
    pub repeated_calls: u32,
    pub refused_after_stop: u32,
    /// Identical act/draw calls not run twice.
    pub duplicates: u32,
    pub interrupts: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub errors: Vec<String>,
    /// From the session start (the hotkey) to the first tool call / the
    /// first voice from the model, in ms.
    pub first_tool_ms: Option<u64>,
    pub first_audio_ms: Option<u64>,
    /// The most input tokens in any 60 s window.
    pub peak_tokens_min: u64,
}

/// Input tokens a minute above which the run log gets a warning (the free
/// tier allows 65K a minute).
pub const TOKENS_MIN_WARN: u64 = 50_000;

/// Input tokens in the last 60 s (a rolling window of usage reports).
#[derive(Debug, Default)]
pub struct TokenRate {
    win: VecDeque<(Instant, u64)>,
    pub warned_at: Option<Instant>,
}

impl TokenRate {
    /// Add a report; returns the sum over the last minute.
    pub fn add(&mut self, at: Instant, n: u64) -> u64 {
        self.win.push_back((at, n));
        while self.win.front().is_some_and(|(t, _)| at.saturating_duration_since(*t) > Duration::from_secs(60)) {
            self.win.pop_front();
        }
        self.win.iter().map(|(_, n)| n).sum()
    }
    /// Over the warning line, and not warned in the last minute.
    pub fn should_warn(&mut self, at: Instant, last_min: u64) -> bool {
        if last_min <= TOKENS_MIN_WARN || self.warned_at.is_some_and(|w| at.saturating_duration_since(w) < Duration::from_secs(60)) {
            return false;
        }
        self.warned_at = Some(at);
        true
    }
}

/// `teach_start`: hand the start, done or pause to Updraft's UI thread.
fn teach_call(op: &str) -> Value {
    use crate::ui::teach_win;
    let watching = crate::teach::session::active();
    match op {
        "done" if watching => {
            teach_win::post_text("done".into(), "live");
            json!({"ok": true, "status": "review", "note": "the review card opens: the user names the job and saves it"})
        }
        "pause" if watching => {
            teach_win::post_text("pause".into(), "live");
            json!({"ok": true, "status": "toggled"})
        }
        "done" | "pause" => json!({"ok": false, "error": "Updraft is not watching"}),
        _ if watching => json!({"ok": true, "status": "already watching"}),
        _ if teach_win::post_start("live") => json!({"ok": true, "status": "watching",
            "note": "Tell the user: do the job once, then say done. Stay quiet while they work; do not act on the screen."}),
        _ => json!({"ok": false, "error": "watching needs Updraft's tray app"}),
    }
}

fn short(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Send a tool result and remember it for repeats.
fn reply(backend: &dyn LiveBackend, answered: &Mutex<Answered>, log: &Log, c: &Call, result: Value) {
    lock(answered).put(&c.id, result.clone());
    log.record(
        "live.result",
        json!({"call_id": c.id, "tool": c.name, "result": result}),
    );
    if let Err(e) = backend.send_tool_result(&c.id, &c.name, &result) {
        log.record("live.error", json!({"error": short(&e, 200)}));
    }
}

/// The worker: runs calls one at a time until the channel closes or the session ends.
/// The two-strike rule: the same failure twice since the user last spoke,
/// and the model is told to stop and say plainly what it cannot do; that
/// call is then not run again until the user speaks.
#[derive(Debug, Default)]
pub struct Strikes {
    fails: std::collections::HashMap<String, u32>,
    given_up: std::collections::HashSet<String>,
    since: u64,
}

impl Strikes {
    /// The failure's kind: its words without numbers, short.
    pub fn reason_key(error: &str) -> String {
        let s: String = error
            .chars()
            .filter(|c| !c.is_ascii_digit())
            .collect::<String>()
            .to_lowercase();
        s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect()
    }

    pub fn call_key(name: &str, args: &Value) -> String {
        format!("{name} {args}")
    }

    /// `spoke` final utterances so far: a new one is a fresh start.
    pub fn heard(&mut self, spoke: u64) {
        if spoke != self.since {
            self.since = spoke;
            self.fails.clear();
            self.given_up.clear();
        }
    }

    pub fn refused(&self, call: &str) -> Option<Value> {
        self.given_up.contains(call).then(|| {
            json!({"ok": false, "done": [], "error": "not run: this already failed twice the same way. \
Stop trying; tell the user in one short sentence what you could not do and why."})
        })
    }

    /// After a failed call: the second time the same way, the error says stop.
    pub fn failed(&mut self, call: &str, result: &mut Value) {
        let Some(err) = result.get("error").and_then(Value::as_str).map(str::to_string) else {
            return;
        };
        if result.get("dry_run") == Some(&Value::Bool(true)) {
            return;
        }
        let n = self.fails.entry(Self::reason_key(&err)).or_insert(0);
        *n += 1;
        if *n >= 2 {
            self.given_up.insert(call.to_string());
            let hint = if err.contains("in the background") {
                format!(" Say: {}.", crate::system::MOUSE_HINT)
            } else {
                String::new()
            };
            result["error"] = json!(format!(
                "{err} -- This failed twice the same way. Stop trying: tell the user plainly, in one short sentence, \
what you could not do.{hint}"
            ));
        }
    }
}

pub fn worker(
    rx: Receiver<Call>,
    exec: &mut dyn Exec,
    backend: Arc<dyn LiveBackend>,
    flags: Arc<Flags>,
    answered: Arc<Mutex<Answered>>,
    log: Arc<Log>,
) {
    let mut strikes = Strikes::default();
    while let Ok(c) = rx.recv() {
        strikes.heard(flags.spoke.load(Ordering::SeqCst));
        if flags.ended() {
            reply(
                &*backend,
                &answered,
                &log,
                &c,
                json!({"ok": false, "error": "Live ended"}),
            );
            continue;
        }
        flags.cancel.store(false, Ordering::SeqCst);
        flags.barged.store(false, Ordering::SeqCst);
        flags.takeover.store(false, Ordering::SeqCst);
        if flags.heard_stop.load(Ordering::SeqCst) {
            reply(
                &*backend,
                &answered,
                &log,
                &c,
                json!({"ok": false, "error": HEARD_STOP}),
            );
            continue;
        }
        if c.denials != flags.denials.load(Ordering::SeqCst) && matches!(c.name.as_str(), "act" | "draw") {
            reply(
                &*backend,
                &answered,
                &log,
                &c,
                json!({"ok": false, "done": [], "error": QUEUED_AFTER_DENY}),
            );
            continue;
        }
        let office = lock(&flags.office).clone();
        if let Some(why) = office
            && matches!(c.name.as_str(), "act" | "find" | "check" | "draw" | "cards" | "system")
        {
            let error = if cfg!(feature = "claude") {
                format!("not run: {why}. Hand this job to Claude with delegate; nothing ran")
            } else {
                format!(
                    "not run: {why}. Nothing ran. Tell the user in one sentence that you cannot see or use Outlook or Excel \
                     while Updraft keeps them private; they can allow it in the tray (Live video sees Outlook and Excel)"
                )
            };
            reply(&*backend, &answered, &log, &c, json!({"ok": false, "error": error}));
            continue;
        }
        if let Some(why) = flags.hidden()
            && c.name != "task"
            && c.name != "recall"
        {
            let error = format!("the screen is hidden from you: a private window is showing ({why}); nothing ran");
            reply(
                &*backend,
                &answered,
                &log,
                &c,
                json!({"ok": false, "error": error, "screen_hidden": true}),
            );
            continue;
        }
        if lock(&answered).cancelled.remove(&c.id) {
            log.record("live.cancelled", json!({"call_id": c.id, "tool": c.name, "ran": false}));
            lock(&answered).put(&c.id, json!({"ok": false, "error": "cancelled"}));
            continue;
        }
        *lock(&flags.current) = Some(c.id.clone());
        flags.busy.store(true, Ordering::SeqCst);
        flags.mark(&flags.last_tool);
        let call_key = Strikes::call_key(&c.name, &c.args);
        let refused = if matches!(c.name.as_str(), "act" | "system" | "find") {
            strikes.refused(&call_key)
        } else {
            None
        };
        let mut result = match c.name.as_str() {
            _ if refused.is_some() => refused.clone().unwrap_or_default(),
            "system" => {
                let line = system_line(&c.args);
                let r = exec.act(&[line]);
                flags.mark(&flags.last_act);
                r
            }
            "act" => {
                let lines = lines_arg(&c.args);
                if lines.is_empty() {
                    json!({"ok": false, "error": "no lines"})
                } else if lines.len() > ACT_LINE_LIMIT {
                    // Refused whole: running only part would make the model repeat the rest.
                    json!({"ok": false, "done": [], "error": format!("act accepts at most {ACT_LINE_LIMIT} lines. No lines ran.")})
                } else {
                    let r = exec.act(&lines);
                    flags.mark(&flags.last_act);
                    r
                }
            }
            "draw" => {
                let lines = lines_arg(&c.args);
                if lines.is_empty() {
                    json!({"ok": false, "error": "no lines"})
                } else {
                    exec.draw(&lines)
                }
            }
            // Answer cards: `card` draw lines beside the window.
            "cards" => {
                let lines = cards_lines(&c.args);
                if lines.is_empty() {
                    json!({"ok": false, "error": "no cards (each needs a title or text)"})
                } else {
                    exec.draw(&lines)
                }
            }
            "find" => exec.find(&str_arg(&c.args, "target")),
            // Local files only; never the screen.
            "recall" => crate::memory::recall_tool(&str_arg(&c.args, "query")),
            "check" => exec.check(&str_arg(&c.args, "question")),
            other => json!({"ok": false, "error": format!("unknown tool {other}")}),
        };
        flags.busy.store(false, Ordering::SeqCst);
        flags.mark(&flags.last_tool);
        if refused.is_none()
            && matches!(c.name.as_str(), "act" | "system" | "find")
            && result.get("ok") == Some(&Value::Bool(false))
            && result.get("denied") != Some(&Value::Bool(true))
        {
            strikes.failed(&call_key, &mut result);
        }
        if result.get("denied") == Some(&Value::Bool(true)) {
            flags.denials.fetch_add(1, Ordering::SeqCst);
        }
        if flags.cancel.load(Ordering::SeqCst) && !flags.ended() && result.get("ok") != Some(&Value::Bool(true)) {
            let why = if flags.barged.load(Ordering::SeqCst) {
                BARGED_IN
            } else {
                "stopped by the user"
            };
            result["ok"] = json!(false);
            result["error"] = json!(why);
        }
        if let Some(why) = flags.hidden() {
            result["screen_hidden"] = json!(true);
            result["note"] = json!(format!("the screen is now hidden from you ({why})"));
        }
        *lock(&flags.current) = None;
        if lock(&answered).cancelled.remove(&c.id) {
            // The server cancelled it: it expects no answer.
            log.record("live.cancelled", json!({"call_id": c.id, "tool": c.name, "result": result}));
            lock(&answered).put(&c.id, result);
            continue;
        }
        reply(&*backend, &answered, &log, &c, result);
    }
}

/// The `system` tool's arguments as an Updraft line: `sys ACTION "target"`.
pub fn system_line(args: &Value) -> String {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let target = args.get("target").and_then(Value::as_str).unwrap_or("").trim().replace('"', "'");
    if target.is_empty() {
        format!("sys {action}")
    } else {
        format!("sys {action} \"{target}\"")
    }
}

pub struct Agent {
    pub backend: Arc<dyn LiveBackend>,
    pub flags: Arc<Flags>,
    pub ui: Arc<dyn LiveUi>,
    pub voice: Option<Arc<dyn VoiceOut>>,
    pub log: Arc<Log>,
    pub answered: Arc<Mutex<Answered>>,
    pub work: Sender<Call>,
    pub duplex: bool,
    pub notes: Vec<String>,
    pub user_text: String,
    pub agent_text: String,
    pub stats: Stats,
    /// Unused protocol events seen (only the first few are logged).
    pub others: u32,
    /// Final user utterances so far (a duplicate needs none in between).
    pub utterances: u64,
    /// Recent act/draw calls: (key, when, call id, utterances then).
    pub recent: VecDeque<(String, Instant, String, u64)>,
    /// Starts delegated Claude jobs; None when delegation is off.
    pub jobs: Option<Arc<dyn Jobs>>,
    /// Job progress to the model: at most one step per few seconds.
    pub throttle: Throttle,
    /// Job updates sent to the model this session.
    pub job_updates: u32,
    /// Coach: when a tool call or job update last came (evidence), and the
    /// utterance count when the verify nudge was last sent.
    pub evidence_at: Option<Instant>,
    pub nudged_at: Option<u64>,
    /// When the session started (the hotkey): first tool / first voice times.
    pub started: Instant,
    pub rate: TokenRate,
    /// A duplicate of a finished call was answered: the reply it causes is
    /// not played (until the turn ends or the user talks).
    pub mute_reply: bool,
    /// The last final user utterance and the one before (the Recycle Bin
    /// guard reads them), and words heard since the last final one.
    pub last_heard: String,
    pub prev_heard: String,
    pub partial: String,
    /// The utterance count at the last tool call (state claims need one).
    pub called_at: Option<u64>,
    /// The utterance count when `check` was last called (state claims need one).
    pub checked_at: Option<u64>,
    /// The newest event that was not idle traffic (typed-session idle end).
    pub last_activity: Instant,
}

impl Agent {
    /// The agent and the receiving end for the worker.
    pub fn new(
        backend: Arc<dyn LiveBackend>,
        flags: Arc<Flags>,
        ui: Arc<dyn LiveUi>,
        voice: Option<Arc<dyn VoiceOut>>,
        log: Arc<Log>,
    ) -> (Agent, Receiver<Call>) {
        let (work, rx) = channel();
        let duplex = backend.full_duplex();
        (
            Agent {
                backend,
                flags,
                ui,
                voice,
                log,
                answered: Arc::new(Mutex::new(Answered::default())),
                work,
                duplex,
                notes: Vec::new(),
                user_text: String::new(),
                agent_text: String::new(),
                stats: Stats::default(),
                others: 0,
                utterances: 0,
                recent: VecDeque::new(),
                jobs: None,
                throttle: Throttle::default(),
                job_updates: 0,
                evidence_at: None,
                nudged_at: None,
                started: Instant::now(),
                rate: TokenRate::default(),
                mute_reply: false,
                last_heard: String::new(),
                prev_heard: String::new(),
                partial: String::new(),
                called_at: None,
                checked_at: None,
                last_activity: Instant::now(),
            },
            rx,
        )
    }

    /// Events until the session ends; returns why it ended.
    pub fn run(&mut self) -> String {
        loop {
            if self.flags.ended() {
                break;
            }
            self.pump_job();
            self.pump_typed();
            if self.idle_over(Instant::now()) {
                self.flags.end("the typed request is finished");
                break;
            }
            let Some(ev) = self.backend.recv(Duration::from_millis(50)) else {
                continue;
            };
            if ev == LiveEvent::Closed {
                self.flags.end("the Live connection closed");
                break;
            }
            if !matches!(ev, LiveEvent::Usage { .. } | LiveEvent::Other(_)) {
                self.last_activity = Instant::now();
            }
            self.on_event(ev);
        }
        lock(&self.flags.end_reason)
            .clone()
            .unwrap_or_else(|| "Live ended".into())
    }

    /// Typed requests from the box: each is a final user utterance (so the
    /// stop words, the bin guard and the two-strike rule see it as said) and
    /// goes to the model as a text turn.
    pub fn pump_typed(&mut self) {
        let next: Vec<String> = lock(&self.flags.typed).drain(..).collect();
        for text in next {
            if self.flags.ended() {
                return;
            }
            self.last_activity = Instant::now();
            // A fresh screen frame goes out with the request.
            self.flags.mark(&self.flags.last_voice);
            self.mute_reply = false;
            self.user_text.clear();
            self.on_event(LiveEvent::TranscriptIn {
                text: text.clone(),
                final_: true,
            });
            if is_stop(&text) {
                continue;
            }
            match self.backend.send_text(&text) {
                Ok(true) => {
                    let _ = self.log.record("live.typed", json!({"chars": text.chars().count()}));
                }
                Ok(false) => self.ui.note(UiNote::Error(
                    "This Live model takes no typed requests; set live_model = \"gemini-4-live\" in config.toml.".into(),
                )),
                Err(e) => self.ui.note(UiNote::Error(format!("The typed request was not sent: {e}"))),
            }
        }
    }

    /// A typed-only session has been quiet long enough to end: no call runs
    /// or waits, no pill, no job, and nothing came in for `idle_end_secs`.
    pub fn idle_over(&self, now: Instant) -> bool {
        let secs = self.flags.idle_end_secs.load(Ordering::SeqCst);
        if secs == 0 {
            return false;
        }
        let quiet = Duration::from_secs(secs);
        let agent_quiet = lock(&self.flags.last_agent).is_none_or(|t| now.saturating_duration_since(t) >= quiet);
        now.saturating_duration_since(self.last_activity) >= quiet
            && agent_quiet
            && lock(&self.flags.typed).is_empty()
            && !self.flags.busy.load(Ordering::SeqCst)
            && !self.flags.confirming.load(Ordering::SeqCst)
            && !self.flags.job.running()
            && lock(&self.answered).running.is_empty()
    }

    fn reply_now(&self, c: &Call, result: Value) {
        reply(&*self.backend, &self.answered, &self.log, c, result);
    }

    pub fn on_event(&mut self, ev: LiveEvent) {
        match ev {
            LiveEvent::ToolCall { call_id, name, args } => self.on_call(Call {
                id: call_id,
                name,
                args,
                denials: self.flags.denials.load(Ordering::SeqCst),
            }),
            LiveEvent::TranscriptIn { text, final_ } => {
                if final_ {
                    self.user_text = text.clone();
                } else {
                    self.user_text.push_str(&text);
                    self.partial.push_str(&text);
                }
                let shown: String = self
                    .user_text
                    .chars()
                    .rev()
                    .take(400)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                self.ui.note(UiNote::User { text: shown, final_ });
                if final_ {
                    self.utterances += 1;
                    self.flags.spoke.fetch_add(1, Ordering::SeqCst);
                    self.log.record("live.user", json!({"text": short(&text, 400)}));
                    self.prev_heard = std::mem::replace(&mut self.last_heard, text.clone());
                    self.partial.clear();
                    // Every model: an utterance that is only a stop word stops the work.
                    if is_stop(&text) {
                        self.spoken_stop();
                    } else {
                        // The user spoke again: tool calls run again (Bidi
                        // sends no activity start that would clear it).
                        self.flags.heard_stop.store(false, Ordering::SeqCst);
                    }
                }
            }
            LiveEvent::TranscriptOut(t) => {
                if self.flags.heard_stop.load(Ordering::SeqCst) || self.mute_reply {
                    return;
                }
                self.agent_text.push_str(&t);
                self.ui.note(UiNote::Agent {
                    text: self.agent_text.clone(),
                    final_: false,
                });
            }
            LiveEvent::AudioOut(pcm) => {
                if self.stats.first_audio_ms.is_none() {
                    let ms = self.started.elapsed().as_millis() as u64;
                    self.stats.first_audio_ms = Some(ms);
                    self.log.record("live.first_audio_ms", json!({"ms": ms}));
                }
                if self.mute_reply {
                    return;
                }
                self.flags.mark(&self.flags.last_agent);
                if !self.flags.heard_stop.load(Ordering::SeqCst)
                    && let Some(v) = &self.voice
                {
                    v.play(&pcm);
                }
            }
            LiveEvent::Activity(active) => {
                if active {
                    self.mute_reply = false;
                    self.flags.mark(&self.flags.last_voice);
                    self.user_text.clear();
                    if self.duplex {
                        self.flags.heard_stop.store(false, Ordering::SeqCst);
                        self.barge_in();
                    }
                }
            }
            LiveEvent::Cancelled(ids) => {
                let current = lock(&self.flags.current).clone();
                for id in ids {
                    if lock(&self.answered).running.contains(&id) {
                        lock(&self.answered).cancelled.insert(id.clone());
                    }
                    if current.as_deref() == Some(id.as_str()) && !self.flags.confirming.load(Ordering::SeqCst) {
                        self.flags.barged.store(true, Ordering::SeqCst);
                        self.flags.cancel.store(true, Ordering::SeqCst);
                    }
                }
            }
            LiveEvent::Interrupted => {
                self.agent_text.clear();
                if let Some(v) = &self.voice {
                    v.flush();
                }
                self.stats.interrupts += 1;
                self.ui.note(UiNote::Interrupted);
            }
            LiveEvent::TurnComplete => {
                if std::mem::take(&mut self.mute_reply) {
                    self.agent_text.clear();
                }
                // Coach: "done" with nothing since the user spoke to back it -> one nudge to verify.
                let now = Some(self.utterances);
                if self.utterances > 0
                    && !self.evidence_at.is_some_and(|t| t.elapsed() < super::coach::EVIDENCE_WINDOW)
                    && self.nudged_at != now
                    && super::coach::claims_done(&self.agent_text)
                {
                    self.nudged_at = now;
                    let sent = self.backend.send_context(super::coach::VERIFY_NUDGE, true).unwrap_or(false);
                    self.log.record("live.coach", json!({"nudge": "verify", "sent": sent}));
                } else if self.utterances > 0
                    && self.checked_at != now
                    && self.called_at != now
                    && self.nudged_at != now
                    && super::coach::claims_state(&self.agent_text)
                {
                    // "It's checked", "I've paid": only a check since the user spoke backs it.
                    self.nudged_at = now;
                    let sent = self.backend.send_context(super::coach::STATE_NUDGE, true).unwrap_or(false);
                    self.log.record("live.coach", json!({"nudge": "state", "sent": sent}));
                }
                if !self.agent_text.trim().is_empty() {
                    self.log
                        .record("live.agent", json!({"text": short(&self.agent_text, 400)}));
                    self.ui.note(UiNote::Agent {
                        text: self.agent_text.clone(),
                        final_: true,
                    });
                }
                self.agent_text.clear();
            }
            LiveEvent::Usage { input, output } => {
                self.stats.tokens_in += input;
                self.stats.tokens_out += output;
                let now = Instant::now();
                let last_min = self.rate.add(now, input);
                self.stats.peak_tokens_min = self.stats.peak_tokens_min.max(last_min);
                if self.rate.should_warn(now, last_min) {
                    self.log.record(
                        "live.tokens_warn",
                        json!({"tokens_last_min": last_min, "limit_warn": TOKENS_MIN_WARN,
                               "seconds": self.started.elapsed().as_secs()}),
                    );
                }
            }
            LiveEvent::Error(e) => {
                self.log.record("live.error", json!({"error": short(&e, 300)}));
                self.stats.errors.push(short(&e, 200));
                self.ui.note(UiNote::Error(e));
            }
            LiveEvent::Other(s) => {
                // Unused protocol events: the first 60 per session go to the log.
                self.others += 1;
                if self.others <= 60 {
                    self.log.record("live.event", json!({"event": s}));
                }
            }
            LiveEvent::Closed => self.flags.end("the Live connection closed"),
        }
    }

    fn on_call(&mut self, c: Call) {
        {
            let a = lock(&self.answered);
            if !c.id.is_empty() && (a.running.contains(&c.id) || a.get(&c.id).is_some()) {
                // The same call again (a reconnect resends it): never a second click.
                self.stats.repeated_calls += 1;
                if let Some(v) = a.get(&c.id).cloned() {
                    drop(a);
                    let _ = self.backend.send_tool_result(&c.id, &c.name, &v);
                }
                return;
            }
        }
        self.stats.tool_calls += 1;
        if self.stats.first_tool_ms.is_none() {
            let ms = self.started.elapsed().as_millis() as u64;
            self.stats.first_tool_ms = Some(ms);
            self.log.record("live.first_tool_ms", json!({"ms": ms, "tool": c.name}));
        }
        self.evidence_at = Some(Instant::now());
        self.log
            .record("live.tool", json!({"call_id": c.id, "tool": c.name, "args": c.args}));
        if let Some(key) = call_key(&c.name, &c.args) {
            let now = Instant::now();
            self.recent.retain(|(_, t, _, _)| now.duration_since(*t) < DUPLICATE_WINDOW);
            let twin = self
                .recent
                .iter()
                .find(|(k, _, _, u)| *k == key && *u == self.utterances)
                .map(|(_, _, id, _)| id.clone());
            if let Some(orig) = twin {
                self.stats.duplicates += 1;
                let prior = lock(&self.answered).get(&orig).cloned();
                // The original already answered: what the model says next is a repeat.
                self.mute_reply = prior.is_some();
                self.log
                    .record("live.duplicate", json!({"call_id": c.id, "same_as": orig}));
                self.reply_now(&c, duplicate_answer(prior.as_ref()));
                return;
            }
            self.recent.push_back((key, now, c.id.clone(), self.utterances));
        }
        if c.name == "check" {
            self.checked_at = Some(self.utterances);
        }
        self.called_at = Some(self.utterances);
        // Round 2 guard: "clear it" after a draw emptied the Recycle Bin. The
        // bin is emptied only when the user's own words name it.
        if c.name == "system"
            && str_arg(&c.args, "action") == "empty_recycle_bin"
            && !self.bin_named()
        {
            self.log.record("live.guard", json!({"call_id": c.id, "guard": "bin"}));
            self.reply_now(&c, json!({"ok": false, "error": super::coach::BIN_GUARD}));
            return;
        }
        if self.flags.heard_stop.load(Ordering::SeqCst) {
            self.stats.refused_after_stop += 1;
            self.reply_now(&c, json!({"ok": false, "error": HEARD_STOP}));
            return;
        }
        match (c.name.as_str(), str_arg(&c.args, "op").as_str()) {
            ("say", _) => {
                let text = short(&str_arg(&c.args, "text"), 300);
                self.ui.note(UiNote::Say(text));
                self.reply_now(&c, json!({"ok": true}));
            }
            ("task", "add") => {
                self.notes.push(short(&str_arg(&c.args, "text"), 200));
                let id = self.notes.len();
                self.reply_now(&c, json!({"ok": true, "task_id": id}));
            }
            ("task", "stop") | ("job_stop", _) => {
                let job = self.flags.job.running();
                let was = self.flags.busy.load(Ordering::SeqCst) || job;
                if job {
                    self.stop_job("job_stop");
                }
                if c.name == "task" {
                    self.flags.cancel.store(true, Ordering::SeqCst);
                }
                self.reply_now(&c, json!({"ok": true, "stopped": was}));
            }
            ("delegate", _) | ("task", "delegate") => {
                let task = match str_arg(&c.args, "task") {
                    t if t.trim().is_empty() => str_arg(&c.args, "text"),
                    t => t,
                };
                let r = self.delegate(&task, &str_arg(&c.args, "app"));
                self.reply_now(&c, r);
            }
            ("teach_start", op) => {
                let r = teach_call(op);
                self.log.record("live.teach", json!({"op": op, "ok": r["ok"]}));
                self.reply_now(&c, r);
            }
            ("run_routine", _) => {
                let name = short(str_arg(&c.args, "name").trim(), 80);
                let r = match crate::memory::taught_for(&format!("run {name}")) {
                    None => json!({"ok": false, "error": "no taught routine has that name",
                                   "taught": crate::memory::taught_names()}),
                    // Through the job runner: the same gate, confirm pill and Guide-first rule.
                    Some(r) => {
                        let mut v = self.delegate(&format!("run {}", r.name), "");
                        v["routine"] = json!(r.name);
                        v
                    }
                };
                self.reply_now(&c, r);
            }
            ("job_say", _) => {
                let text = short(str_arg(&c.args, "text").trim(), 400);
                let r = if !self.flags.job.running() {
                    json!({"ok": false, "error": "no job is running"})
                } else if text.is_empty() {
                    json!({"ok": false, "error": "job_say needs text"})
                } else {
                    self.flags.job.say(&text);
                    self.log.record("job.say", json!({"id": self.flags.job.id(), "chars": text.chars().count()}));
                    self.ui.note(UiNote::Status(format!("Passed to Claude: {}", short(&text, 120))));
                    json!({"ok": true, "sent": true, "note": "Claude gets it at its next look"})
                };
                self.reply_now(&c, r);
            }
            ("task", _) => {
                let running = if self.flags.job.running() {
                    format!("Claude's job \"{}\" is running", self.flags.job.title())
                } else if self.flags.busy.load(Ordering::SeqCst) {
                    "an action is running".into()
                } else {
                    "nothing is running".into()
                };
                self.reply_now(&c, json!({"ok": true, "now": running, "tasks": self.notes}));
            }
            ("act" | "draw" | "cards" | "find" | "check" | "system", _) if self.flags.job.running() => {
                let msg = format!(
                    "busy: Claude is doing the job \"{}\"; use job_say to change it or job_stop to stop it",
                    short(&self.flags.job.title(), 80)
                );
                self.reply_now(&c, json!({"ok": false, "error": msg}));
            }
            _ => self.queue(c),
        }
    }

    /// The bin guard's words: the newest utterance (still being heard, or the
    /// last final one) and the one before it.
    fn bin_named(&self) -> bool {
        if self.partial.trim().is_empty() {
            super::coach::bin_allowed(&self.last_heard, &self.prev_heard)
        } else {
            super::coach::bin_allowed(&self.partial, &self.last_heard)
        }
    }

    /// Start a delegated job: answered at once (started, busy or error).
    fn delegate(&mut self, task: &str, app: &str) -> Value {
        let task = task.trim();
        if task.is_empty() {
            return json!({"status": "error", "error": "delegate needs the task"});
        }
        let Some(jobs) = self.jobs.clone() else {
            if !cfg!(feature = "claude") {
                return json!({"status": "error", "error": "there is no delegate tool: do the job yourself with act, step by step"});
            }
            return json!({"status": "error", "error": "handing jobs to Claude is turned off in the tray (Voice hands long jobs to Claude); do it yourself or tell the user"});
        };
        if self.flags.job.running() {
            return json!({"status": "busy", "id": self.flags.job.id(), "title": self.flags.job.title(),
                          "note": "a job is already running; use job_say to change it or job_stop to stop it"});
        }
        if self.flags.busy.load(Ordering::SeqCst) {
            return json!({"status": "busy", "note": "one of your own actions is still running; try again when it ends"});
        }
        if let Err(e) = jobs.available() {
            self.log.record("live.delegate", json!({"ok": false, "error": short(&e, 200)}));
            return json!({"status": "error", "error": format!("Claude is not available: {e}")});
        }
        let request = super::job::request(task, app);
        let title = super::job::short(task, 60);
        let Some(id) = self.flags.job.begin(&title) else {
            return json!({"status": "busy", "id": self.flags.job.id()});
        };
        self.throttle.reset();
        self.log.record(
            "live.delegate",
            json!({"id": id, "title": title, "chars": request.chars().count(), "app": short(app, 40)}),
        );
        if let Err(e) = jobs.start(request) {
            self.flags.job.finish();
            self.log.record("live.delegate", json!({"id": id, "ok": false, "error": short(&e, 200)}));
            return json!({"status": "error", "error": format!("Claude could not start: {e}")});
        }
        self.ui.note(UiNote::Status(format!("Claude is working on: {title}")));
        json!({"status": "started", "id": id,
               "note": "Claude is doing it in the background; [job update] messages follow. Tell the user in a few words, and keep talking with them."})
    }

    /// Stop the running job (job_stop, a spoken stop). A pill it waits on
    /// answers No.
    fn stop_job(&mut self, why: &str) {
        if self.flags.job.running() {
            self.flags.job.stop.store(true, Ordering::SeqCst);
            if self.flags.job.confirming.load(Ordering::SeqCst) {
                self.flags.cancel.store(true, Ordering::SeqCst);
            }
            self.log.record("job.stop", json!({"id": self.flags.job.id(), "why": why}));
        }
    }

    /// The job's progress to the model: done, fail and confirm at once, steps
    /// at most every few seconds and only while nobody talks.
    pub fn pump_job(&mut self) {
        let now = Instant::now();
        let quiet = |t: &Mutex<Option<Instant>>| lock(t).is_none_or(|t| now.saturating_duration_since(t) >= super::job::QUIET);
        let is_quiet = quiet(&self.flags.last_voice) && quiet(&self.flags.last_agent);
        let mut out = Vec::new();
        for u in self.flags.job.drain() {
            if u.kind != Kind::Step {
                self.ui.note(UiNote::Status(format!("Claude: {}", short(&u.text, 160))));
            }
            if let Some(go) = self.throttle.push(u, now, is_quiet) {
                out.push(go);
            }
        }
        if let Some(go) = self.throttle.tick(now, is_quiet) {
            out.push(go);
        }
        for u in out {
            if self.flags.ended() {
                return;
            }
            let id = self.flags.job.id();
            let sent = self.backend.send_context(&update_text(&id, &u), u.kind.urgent()).unwrap_or(false);
            self.job_updates += 1;
            self.evidence_at = Some(Instant::now());
            self.log.record(
                "job.update",
                json!({"id": id, "update": u.kind.as_str(), "n": self.job_updates, "sent": sent}),
            );
        }
    }

    fn queue(&mut self, c: Call) {
        lock(&self.answered).running.insert(c.id.clone());
        if let Err(e) = self.work.send(c) {
            let c = e.0;
            self.reply_now(&c, json!({"ok": false, "error": "Live is ending"}));
        }
    }

    /// The user started talking on a full-duplex backend: drop the voice, stop
    /// the running call (unless the confirm pill waits for a click).
    fn barge_in(&mut self) {
        if self.flags.busy.load(Ordering::SeqCst) && !self.flags.confirming.load(Ordering::SeqCst) {
            self.flags.barged.store(true, Ordering::SeqCst);
            self.flags.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(v) = &self.voice
            && v.flush()
        {
            self.agent_text.clear();
            self.stats.interrupts += 1;
            self.ui.note(UiNote::Interrupted);
        }
    }

    /// A whole utterance that is a stop word: stop the work like Esc twice
    /// (the session stays), drop the voice, refuse calls until the user speaks.
    fn spoken_stop(&mut self) {
        self.flags.heard_stop.store(true, Ordering::SeqCst);
        self.flags.barged.store(false, Ordering::SeqCst);
        self.flags.cancel.store(true, Ordering::SeqCst);
        self.stop_job("the user said stop");
        if let Some(v) = &self.voice {
            v.flush();
        }
        self.agent_text.clear();
        self.log.record("live.stop", json!({"why": "the user said stop"}));
        self.ui.note(UiNote::Interrupted);
        self.ui.note(UiNote::Status(
            "Stopped (you said stop). Live is still listening.".into(),
        ));
    }
}

/// Send `text` to the model if it takes text turns; true when it did.
pub fn tell(backend: &dyn LiveBackend, text: &str) -> bool {
    backend.send_text(text).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_same_failure_twice_stops_the_model() {
        let mut st = Strikes::default();
        st.heard(1);
        let key = Strikes::call_key("act", &json!({"lines": ["click @\"Recycle Bin\""]}));
        let mut r1 = json!({"ok": false, "error": "not run: the app's window is gone or minimized; look again"});
        st.failed(&key, &mut r1);
        assert!(!r1["error"].as_str().unwrap().contains("twice"));
        let mut r2 = r1.clone();
        st.failed(&key, &mut r2);
        assert!(r2["error"].as_str().unwrap().contains("failed twice the same way"));
        assert!(st.refused(&key).is_some());
        // The user speaks again: a fresh start.
        st.heard(2);
        assert!(st.refused(&key).is_none());
        let mut bg = json!({"ok": false, "error": "can't do this one in the background: x"});
        st.failed(&key, &mut bg.clone());
        st.failed(&key, &mut bg);
        assert!(bg["error"].as_str().unwrap().contains("Allow using my mouse"));
        assert_eq!(system_line(&json!({"action": "open_icon", "target": "Recycle Bin"})), "sys open_icon \"Recycle Bin\"");
        assert_eq!(system_line(&json!({"action": "show_desktop"})), "sys show_desktop");
    }

    use super::*;
    use crate::live::fake::{FakeBackend, FakeTurn};

    #[derive(Default)]
    struct Ui(Mutex<Vec<UiNote>>);
    impl LiveUi for Ui {
        fn note(&self, n: UiNote) {
            self.0.lock().unwrap().push(n);
        }
    }

    #[derive(Default)]
    struct Voice {
        queued: Mutex<usize>,
        flushes: Mutex<u32>,
    }
    impl VoiceOut for Voice {
        fn play(&self, pcm: &[u8]) {
            *self.queued.lock().unwrap() += pcm.len();
        }
        fn flush(&self) -> bool {
            *self.flushes.lock().unwrap() += 1;
            std::mem::take(&mut *self.queued.lock().unwrap()) > 0
        }
    }

    /// An executor that waits on long lines until cancelled.
    struct SlowExec(Arc<Flags>);
    impl Exec for SlowExec {
        fn act(&mut self, lines: &[String]) -> Value {
            let mut done = Vec::new();
            for l in lines {
                if l.starts_with("wait") {
                    let end = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < end {
                        if let Some(why) = self.0.stop_reason() {
                            return json!({"ok": false, "done": done, "error": why});
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                done.push(format!("{l} (ok)"));
            }
            json!({"ok": true, "done": done})
        }
        fn find(&mut self, t: &str) -> Value {
            json!({"ok": true, "found": false, "target": t})
        }
        fn check(&mut self, _: &str) -> Value {
            json!({"ok": true, "answer": "yes"})
        }
        fn draw(&mut self, _: &[String]) -> Value {
            json!({"ok": true})
        }
    }

    /// Jobs that run on a thread: a step, then waits for a correction or a
    /// stop, then done (or failed when stopped).
    struct FakeJobs {
        flags: Arc<Flags>,
        claude: bool,
        started: Mutex<Vec<String>>,
    }
    impl Jobs for FakeJobs {
        fn available(&self) -> Result<(), String> {
            if self.claude { Ok(()) } else { Err("Claude CLI not found".into()) }
        }
        fn start(&self, request: String) -> Result<(), String> {
            self.started.lock().unwrap().push(request.clone());
            let f = self.flags.clone();
            std::thread::spawn(move || {
                f.job.push(Kind::Step, "pressing 2");
                let end = Instant::now() + Duration::from_secs(3);
                let mut heard = String::new();
                while Instant::now() < end {
                    if f.job.stop.load(Ordering::SeqCst) {
                        f.job.push(Kind::Fail, "stopped by the user");
                        f.job.finish();
                        return;
                    }
                    if let Some(c) = f.job.take_correction() {
                        heard = c;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                f.job.push(Kind::Done, &format!("{request}; also {heard}"));
                f.job.finish();
            });
            Ok(())
        }
    }

    fn session(
        script: Vec<FakeTurn>,
    ) -> (
        Arc<FakeBackend>,
        Agent,
        Arc<Ui>,
        Arc<Voice>,
        std::thread::JoinHandle<()>,
    ) {
        let fake = Arc::new(FakeBackend::new(script, true));
        let flags = Arc::new(Flags::default());
        let ui = Arc::new(Ui::default());
        let voice = Arc::new(Voice::default());
        let log = Arc::new(Log::new(None));
        let (agent, rx) = Agent::new(
            fake.clone(),
            flags.clone(),
            ui.clone(),
            Some(voice.clone()),
            log.clone(),
        );
        let (b, a, f) = (
            fake.clone() as Arc<dyn LiveBackend>,
            agent.answered.clone(),
            flags.clone(),
        );
        let w = std::thread::spawn(move || worker(rx, &mut SlowExec(f.clone()), b, f, a, log));
        (fake, agent, ui, voice, w)
    }

    #[test]
    fn a_typed_request_goes_to_the_model_as_a_text_turn_and_the_session_ends_when_quiet() {
        // Not duplex: the Bidi models (gemini-4-live) take text turns.
        let fake = Arc::new(FakeBackend::new(Vec::new(), false));
        let flags = Arc::new(Flags::default());
        let ui = Arc::new(Ui::default());
        let (mut agent, _rx) = Agent::new(fake.clone(), flags.clone(), ui.clone(), None, Arc::new(Log::new(None)));
        flags.idle_end_secs.store(TYPED_IDLE_SECS, Ordering::SeqCst);
        flags.push_typed("  open notepad and type hello  ");
        flags.push_typed("   ");
        agent.pump_typed();
        assert_eq!(fake.texts(), ["open notepad and type hello"]);
        // It counts as what the user said (stop words, the bin guard, two strikes).
        assert_eq!(agent.last_heard, "open notepad and type hello");
        assert_eq!(flags.spoke.load(Ordering::SeqCst), 1);
        assert!(lock(&flags.last_voice).is_some(), "a fresh frame goes with it");
        assert!(ui.0.lock().unwrap().iter().any(|n| matches!(n, UiNote::User { final_: true, .. })));
        // A typed "stop" stops the work and is not sent.
        flags.push_typed("stop");
        agent.pump_typed();
        assert_eq!(fake.texts().len(), 1);
        assert!(flags.heard_stop.load(Ordering::SeqCst));
        // Idle end: not while something runs or soon after activity; yes once quiet.
        let now = Instant::now();
        assert!(!agent.idle_over(now));
        let later = now + Duration::from_secs(TYPED_IDLE_SECS + 1);
        assert!(agent.idle_over(later));
        flags.busy.store(true, Ordering::SeqCst);
        assert!(!agent.idle_over(later), "a call runs");
        flags.busy.store(false, Ordering::SeqCst);
        lock(&agent.answered).running.insert("c1".into());
        assert!(!agent.idle_over(later), "a call waits");
        lock(&agent.answered).running.clear();
        flags.push_typed("and save it");
        assert!(!agent.idle_over(later), "more was typed");
        // A voice session (no idle end) never ends by itself.
        flags.idle_end_secs.store(0, Ordering::SeqCst);
        lock(&flags.typed).clear();
        assert!(!agent.idle_over(later));
        // The duplex model takes no text: said plainly, not dropped silently.
        let duplex = Arc::new(FakeBackend::new(Vec::new(), true));
        let ui2 = Arc::new(Ui::default());
        let f2 = Arc::new(Flags::default());
        let (mut a2, _rx2) = Agent::new(duplex.clone(), f2.clone(), ui2.clone(), None, Arc::new(Log::new(None)));
        f2.push_typed("open paint");
        a2.pump_typed();
        assert!(ui2.0.lock().unwrap().iter().any(|n| matches!(n, UiNote::Error(e) if e.contains("gemini-4-live"))));
    }

    fn pump(agent: &mut Agent, fake: &FakeBackend, until: impl Fn(&FakeBackend) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end && !until(fake) {
            if let Some(ev) = fake.recv(Duration::from_millis(5)) {
                agent.on_event(ev);
            }
        }
    }

    #[test]
    fn repeated_call_ids_never_run_twice() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        fake.inject(LiveEvent::ToolCall {
            call_id: "c1".into(),
            name: "act".into(),
            args: json!({"lines": ["press ctrl+s"]}),
        });
        pump(&mut agent, &fake, |f| f.results().len() == 1);
        // The server resends it after a reconnect.
        fake.inject(LiveEvent::ToolCall {
            call_id: "c1".into(),
            name: "act".into(),
            args: json!({"lines": ["press ctrl+s"]}),
        });
        pump(&mut agent, &fake, |f| f.results().len() == 2);
        let r = fake.results();
        assert_eq!(r[0], r[1], "the same answer again");
        assert_eq!(agent.stats.repeated_calls, 1);
        assert_eq!(agent.stats.tool_calls, 1, "ran once");
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn barge_in_stops_the_running_call_and_the_voice() {
        let (fake, mut agent, ui, voice, w) = session(vec![]);
        fake.inject(LiveEvent::AudioOut(vec![0; 4800]));
        fake.inject(LiveEvent::ToolCall {
            call_id: "c1".into(),
            name: "act".into(),
            args: json!({"lines": ["press a", "wait 5000", "press b"]}),
        });
        // Let the worker start the call, then the user talks.
        let t0 = Instant::now();
        while !agent.flags.busy.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(2) {
            if let Some(ev) = fake.recv(Duration::from_millis(5)) {
                agent.on_event(ev);
            }
        }
        agent.on_event(LiveEvent::Activity(true));
        pump(&mut agent, &fake, |f| !f.results().is_empty());
        let (name, res) = fake.results()[0].clone();
        assert_eq!(name, "act");
        assert_eq!(res["ok"], false);
        assert_eq!(res["error"], BARGED_IN);
        assert_eq!(res["done"], json!(["press a (ok)"]), "press b never ran");
        assert_eq!(*voice.flushes.lock().unwrap(), 1);
        assert!(ui.0.lock().unwrap().contains(&UiNote::Interrupted));
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn a_spoken_stop_refuses_calls_until_the_user_speaks_again() {
        let (fake, mut agent, ui, _, w) = session(vec![]);
        agent.on_event(LiveEvent::Activity(true));
        agent.on_event(LiveEvent::TranscriptIn {
            text: "Stop.".into(),
            final_: true,
        });
        assert!(agent.flags.heard_stop.load(Ordering::SeqCst));
        assert!(agent.flags.cancel.load(Ordering::SeqCst));
        agent.on_event(LiveEvent::TranscriptOut("ok I will".into()));
        assert!(agent.agent_text.is_empty(), "the agent's words after stop are dropped");
        // Duplex tool calls arrive late: refused.
        agent.on_event(LiveEvent::ToolCall {
            call_id: "late".into(),
            name: "act".into(),
            args: json!({"lines": ["press enter"]}),
        });
        assert_eq!(fake.results()[0].1["error"], HEARD_STOP);
        assert_eq!(agent.stats.refused_after_stop, 1);
        // "stop the timer" is a request, not a stop.
        agent.on_event(LiveEvent::Activity(true));
        assert!(
            !agent.flags.heard_stop.load(Ordering::SeqCst),
            "speaking again lifts it"
        );
        agent.on_event(LiveEvent::TranscriptIn {
            text: "stop the timer".into(),
            final_: true,
        });
        assert!(!agent.flags.heard_stop.load(Ordering::SeqCst));
        assert!(
            ui.0.lock()
                .unwrap()
                .iter()
                .any(|n| matches!(n, UiNote::Status(s) if s.contains("said stop")))
        );
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn say_and_task_ops_answer_at_once() {
        let (fake, mut agent, ui, _, w) = session(vec![]);
        agent.on_event(LiveEvent::ToolCall {
            call_id: "s".into(),
            name: "say".into(),
            args: json!({"text": "Saved"}),
        });
        assert!(ui.0.lock().unwrap().contains(&UiNote::Say("Saved".into())));
        agent.on_event(LiveEvent::ToolCall {
            call_id: "a".into(),
            name: "task".into(),
            args: json!({"op": "add", "text": "pay bill later"}),
        });
        agent.on_event(LiveEvent::ToolCall {
            call_id: "st".into(),
            name: "task".into(),
            args: json!({"op": "status"}),
        });
        let r = fake.results();
        assert_eq!(r[1].1["task_id"], 1);
        assert_eq!(r[2].1["tasks"], json!(["pay bill later"]));
        // Delegation off (no jobs): delegate says so plainly.
        agent.on_event(LiveEvent::ToolCall {
            call_id: "d".into(),
            name: "delegate".into(),
            args: json!({"task": "rename the file"}),
        });
        assert_eq!(fake.results()[3].1["status"], "error");
        assert!(fake.results()[3].1["error"].as_str().unwrap().contains(if cfg!(feature = "claude") { "turned off" } else { "no delegate tool" }));
        drop(agent);
        w.join().unwrap();
    }

    fn call(id: &str, name: &str, args: Value) -> LiveEvent {
        LiveEvent::ToolCall { call_id: id.into(), name: name.into(), args }
    }

    /// Run the agent's loop body (events and job updates) until `until`.
    fn spin(agent: &mut Agent, fake: &FakeBackend, until: impl Fn(&FakeBackend, &Agent) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end && !until(fake, agent) {
            agent.pump_job();
            if let Some(ev) = fake.recv(Duration::from_millis(5)) {
                agent.on_event(ev);
            }
        }
    }

    #[test]
    fn delegate_starts_a_job_that_reports_back_and_takes_corrections() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        let jobs = Arc::new(FakeJobs { flags: agent.flags.clone(), claude: true, started: Mutex::new(Vec::new()) });
        agent.jobs = Some(jobs.clone());
        agent.on_event(call("d1", "delegate", json!({"task": "work out 25 times 4", "app": "Calculator"})));
        // Answered at once, before the job ends.
        let r0 = fake.results()[0].1.clone();
        assert_eq!(r0["status"], "started");
        assert_eq!(r0["id"], "job1");
        assert_eq!(jobs.started.lock().unwrap()[0], "work out 25 times 4 (in Calculator)");
        assert!(agent.flags.job.running());
        // A second delegate while it runs: busy, nothing started.
        agent.on_event(call("d2", "delegate", json!({"task": "something else"})));
        assert_eq!(fake.results()[1].1["status"], "busy");
        assert_eq!(jobs.started.lock().unwrap().len(), 1);
        // Gemini's own actions are refused while Claude works.
        agent.on_event(call("x", "act", json!({"lines": ["press a"]})));
        agent.on_event(call("y", "system", json!({"action": "show_desktop"})));
        assert!(fake.results()[2].1["error"].as_str().unwrap().contains("Claude is doing the job"));
        assert!(fake.results()[3].1["error"].as_str().unwrap().contains("job_stop"));
        // The first step goes to the model as context (no reply asked).
        spin(&mut agent, &fake, |f, _| !f.texts().is_empty());
        assert!(fake.texts()[0].contains("[job update] job1 progress: pressing 2"), "{:?}", fake.texts());
        // The user's correction reaches the job; done comes back at once.
        agent.on_event(call("s", "job_say", json!({"text": "make it bold"})));
        assert_eq!(fake.results()[4].1["sent"], true);
        spin(&mut agent, &fake, |f, a| !a.flags.job.running() && f.texts().iter().any(|t| t.contains("done")));
        let done = fake.texts().into_iter().find(|t| t.contains("done:")).unwrap();
        assert!(done.contains("also make it bold") && done.contains("one short sentence"), "{done}");
        // Free again: a new job may start.
        agent.on_event(call("d3", "delegate", json!({"task": "again"})));
        assert_eq!(fake.results()[5].1["status"], "started");
        assert_eq!(fake.results()[5].1["id"], "job2");
        // job_stop stops it; the model hears it failed.
        agent.on_event(call("k", "job_stop", json!({})));
        assert_eq!(fake.results()[6].1["stopped"], true);
        spin(&mut agent, &fake, |f, a| !a.flags.job.running() && f.texts().iter().any(|t| t.contains("failed")));
        // job_say with no job running.
        agent.on_event(call("s2", "job_say", json!({"text": "x"})));
        assert_eq!(fake.results()[7].1["ok"], false);
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn a_spoken_stop_stops_the_job_and_no_claude_is_an_error() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        agent.jobs = Some(Arc::new(FakeJobs { flags: agent.flags.clone(), claude: true, started: Mutex::new(Vec::new()) }));
        agent.on_event(call("d1", "delegate", json!({"task": "long job"})));
        assert_eq!(fake.results()[0].1["status"], "started");
        agent.on_event(LiveEvent::TranscriptIn { text: "stop".into(), final_: true });
        assert!(agent.flags.job.stop.load(Ordering::SeqCst));
        spin(&mut agent, &fake, |_, a| !a.flags.job.running());
        assert!(!agent.flags.job.running());
        // Talking (barge-in) does not stop a job.
        agent.on_event(LiveEvent::TranscriptIn { text: "go on".into(), final_: true });
        agent.on_event(call("d2", "delegate", json!({"task": "next job"})));
        assert_eq!(fake.results().last().unwrap().1["status"], "started");
        agent.on_event(LiveEvent::Activity(true));
        assert!(!agent.flags.job.stop.load(Ordering::SeqCst));
        agent.on_event(call("k", "job_stop", json!({})));
        spin(&mut agent, &fake, |_, a| !a.flags.job.running());
        // Claude missing: a plain error, nothing starts.
        let mut fresh = Agent::new(fake.clone(), Arc::new(Flags::default()), Arc::new(Ui::default()), None, Arc::new(Log::new(None))).0;
        fresh.jobs = Some(Arc::new(FakeJobs { flags: fresh.flags.clone(), claude: false, started: Mutex::new(Vec::new()) }));
        fresh.on_event(call("d9", "delegate", json!({"task": "x"})));
        let r = fake.results().last().unwrap().1.clone();
        assert_eq!(r["status"], "error");
        assert!(r["error"].as_str().unwrap().contains("Claude is not available"));
        assert!(!fresh.flags.job.running());
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn the_same_act_twice_without_new_words_runs_once() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        agent.on_event(LiveEvent::TranscriptIn {
            text: "open brave".into(),
            final_: true,
        });
        let call = |id: &str, line: &str| LiveEvent::ToolCall {
            call_id: id.into(),
            name: "act".into(),
            args: json!({"lines": [line]}),
        };
        agent.on_event(call("a", "open \"brave\""));
        pump(&mut agent, &fake, |f| f.results().len() == 1);
        // A second later, a new call id with the same line (spacing/case differ).
        agent.on_event(call("b", "Open  \"brave\""));
        pump(&mut agent, &fake, |f| f.results().len() == 2);
        let r = fake.results();
        assert_eq!(r[1].1["duplicate"], true);
        assert_eq!(r[1].1["ok"], r[0].1["ok"], "the original's outcome, honestly");
        assert!(r[1].1.get("done").is_none(), "terse: the lines are not sent again");
        assert_eq!(agent.stats.duplicates, 1);
        assert!(agent.mute_reply, "the repeat's spoken reply is dropped");
        agent.on_event(LiveEvent::AudioOut(vec![1, 2]));
        assert!(agent.stats.first_audio_ms.is_some(), "timed even when muted");
        agent.on_event(LiveEvent::TurnComplete);
        assert!(!agent.mute_reply, "only that turn");
        // The user asks again: it runs again.
        agent.on_event(LiveEvent::TranscriptIn {
            text: "again".into(),
            final_: true,
        });
        agent.on_event(call("c", "open \"brave\""));
        pump(&mut agent, &fake, |f| f.results().len() == 3);
        assert!(fake.results()[2].1.get("duplicate").is_none());
        // A different line is never a duplicate.
        agent.on_event(call("d", "scroll down"));
        pump(&mut agent, &fake, |f| f.results().len() == 4);
        assert!(fake.results()[3].1.get("duplicate").is_none());
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn the_bin_is_emptied_only_when_named_and_system_twins_run_once() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        let heard = |a: &mut Agent, t: &str| a.on_event(LiveEvent::TranscriptIn { text: t.into(), final_: true });
        let sys = |id: &str, action: &str, target: &str| LiveEvent::ToolCall {
            call_id: id.into(),
            name: "system".into(),
            args: json!({"action": action, "target": target}),
        };
        heard(&mut agent, "Draw a circle around the recycle bin.");
        heard(&mut agent, "Clear it.");
        agent.on_event(sys("b1", "empty_recycle_bin", ""));
        pump(&mut agent, &fake, |f| f.results().len() == 1);
        let r = fake.results();
        assert_eq!(r[0].1["ok"], false);
        assert!(r[0].1["error"].as_str().unwrap().contains("did not mention the Recycle Bin"));
        heard(&mut agent, "Empty my recycle bin.");
        agent.on_event(sys("b2", "empty_recycle_bin", ""));
        pump(&mut agent, &fake, |f| f.results().len() == 2);
        assert!(!fake.results()[1].1["error"].as_str().unwrap_or("").contains("did not mention"), "named: it runs (and asks on the pill)");
        // The same system call twice with no new words: the twin does not run.
        heard(&mut agent, "Turn it down.");
        agent.on_event(sys("v1", "volume", "down"));
        pump(&mut agent, &fake, |f| f.results().len() == 3);
        agent.on_event(sys("v2", "volume", "down"));
        pump(&mut agent, &fake, |f| f.results().len() == 4);
        assert_eq!(fake.results()[3].1["duplicate"], true);
        assert!(call_key("job_stop", &json!({})).is_some(), "\"stop, stop\" stops once");
        assert!(call_key("say", &json!({"text": "hi"})).is_none());
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn a_server_cancellation_stops_the_running_call_without_an_answer() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        fake.inject(LiveEvent::ToolCall {
            call_id: "c1".into(),
            name: "act".into(),
            args: json!({"lines": ["press a", "wait 5000", "press b"]}),
        });
        fake.inject(LiveEvent::ToolCall {
            call_id: "c2".into(),
            name: "act".into(),
            args: json!({"lines": ["press c"]}),
        });
        let t0 = Instant::now();
        while !agent.flags.busy.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(2) {
            if let Some(ev) = fake.recv(Duration::from_millis(5)) {
                agent.on_event(ev);
            }
        }
                agent.on_event(LiveEvent::Cancelled(vec!["c1".into(), "c2".into()]));
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end && agent.answered.lock().unwrap().get("c2").is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fake.results().is_empty(), "cancelled calls are not answered");
        let a = agent.answered.lock().unwrap();
        assert_eq!(a.get("c1").unwrap()["done"], json!(["press a (ok)"]), "press b never ran");
        assert_eq!(a.get("c2").unwrap()["error"], "cancelled", "queued one never ran");
        drop(a);
        // Nothing is left set: the next call runs and is answered.
        assert!(!agent.flags.busy.load(Ordering::SeqCst));
        fake.inject(LiveEvent::ToolCall {
            call_id: "c3".into(),
            name: "act".into(),
            args: json!({"lines": ["press d"]}),
        });
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end && fake.results().is_empty() {
            if let Some(ev) = fake.recv(Duration::from_millis(5)) {
                agent.on_event(ev);
            }
        }
        let r = fake.results();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, "act");
        assert_eq!(r[0].1["ok"], true, "{:?}", r[0].1);
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn duplicate_answers_keep_the_original_outcome() {
        let dry = json!({"ok": false, "dry_run": true, "error": "DRY-RUN: nothing was done"});
        let d = duplicate_answer(Some(&dry));
        assert_eq!(d["ok"], false);
        assert_eq!(d["dry_run"], true);
        assert_eq!(d["duplicate"], true);
        assert_eq!(d["scheduling"], "SILENT", "a duplicate gets no spoken reply");
        assert!(d.get("done").is_none(), "terse: the original's lines are not sent again");
        let running = duplicate_answer(None);
        assert_eq!(running["running"], true);
        assert_eq!(running["scheduling"], "SILENT");
        // Tokens a minute: a rolling 60 s window, one warning a minute.
        let mut r = TokenRate::default();
        let t = Instant::now();
        assert_eq!(r.add(t, 30_000), 30_000);
        assert!(!r.should_warn(t, 30_000));
        assert_eq!(r.add(t + Duration::from_secs(30), 30_000), 60_000);
        assert!(r.should_warn(t + Duration::from_secs(30), 60_000));
        assert!(!r.should_warn(t + Duration::from_secs(40), 60_000), "once a minute");
        assert_eq!(r.add(t + Duration::from_secs(85), 1_000), 31_000, "older than 60 s drops out");
        assert_eq!(call_key("say", &json!({"text": "x"})), None);
        assert_eq!(
            call_key("act", &json!({"lines": ["Press  Enter"]})),
            call_key("act", &json!({"lines": ["press enter"]}))
        );
        assert_ne!(
            call_key("act", &json!({"lines": ["press enter"]})),
            call_key("draw", &json!({"lines": ["press enter"]}))
        );
    }

    #[test]
    fn oversized_and_queued_after_deny_batches_do_not_run() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        let many: Vec<String> = (0..13).map(|i| format!("press {i}")).collect();
        agent.on_event(LiveEvent::ToolCall {
            call_id: "big".into(),
            name: "act".into(),
            args: json!({"lines": many}),
        });
        pump(&mut agent, &fake, |f| f.results().len() == 1);
        assert!(fake.results()[0].1["error"].as_str().unwrap().contains("No lines ran"));
        // A call queued before a denial landed is skipped.
        let c = Call {
            id: "q".into(),
            name: "act".into(),
            args: json!({"lines": ["press a"]}),
            denials: 0,
        };
        agent.flags.denials.store(1, Ordering::SeqCst);
        agent.queue(c);
        pump(&mut agent, &fake, |f| f.results().len() == 2);
        assert_eq!(fake.results()[1].1["error"], QUEUED_AFTER_DENY);
        drop(agent);
        w.join().unwrap();
    }

    #[test]
    fn a_hidden_screen_refuses_actions() {
        let (fake, mut agent, _, _, w) = session(vec![]);
        *agent.flags.hidden.lock().unwrap() = Some("KeePass.exe".into());
        agent.on_event(LiveEvent::ToolCall {
            call_id: "h".into(),
            name: "act".into(),
            args: json!({"lines": ["press a"]}),
        });
        pump(&mut agent, &fake, |f| f.results().len() == 1);
        let r = &fake.results()[0].1;
        assert_eq!(r["screen_hidden"], true);
        assert!(r["error"].as_str().unwrap().contains("KeePass.exe"));
        drop(agent);
        w.join().unwrap();
    }
}
