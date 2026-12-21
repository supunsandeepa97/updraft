//! The task loop: observe, ask Claude, stream lines through the gate and the
//! risk floor, run them, repeat until `done`, a stop, a guard or max turns.
//! Pure helpers first (tested on any OS); the Windows runner below.

use freefall_client_core::lines::{Button, Line};
use freefall_gate::Command as GateCommand;
use freefall_lines::Command;
use serde_json::Value;

use crate::brain::stream::Usage;

/// What a surface (the CLI or the overlay) is told while a task runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    Status(String),
    Observed {
        turn: u32,
        elements: usize,
        total: usize,
        frame: [u32; 2],
        ms_capture: u128,
        ms_uia: u128,
        window: String,
    },
    /// A complete line from Claude (or an instant command), as written.
    Line(String),
    /// Gate and risk verdict for a line: allow, confirm or deny, with why.
    Verdict {
        line: String,
        action: String,
        reason: String,
    },
    /// What the line did.
    Ran {
        line: String,
        outcome: String,
    },
    /// Target ring at a screen point, before a click.
    Ring {
        x: f64,
        y: f64,
    },
    /// A mark drawn on the screen (arrow, circle, step badge...), pinned
    /// to its window.
    Draw(Box<crate::drawline::DrawNote>),
    /// Marks taken off the screen.
    Clear(crate::drawline::Clear),
    Say(String),
    Done(String),
    /// Prose Claude wrote that is not a command (ignored).
    Prose(String),
    Usage {
        turn: u32,
        usage: Usage,
        first_line_ms: Option<u128>,
        turn_ms: u128,
    },
    Acting(bool),
    /// Claude is writing this turn's lines (true) or has written its first (false).
    Thinking(bool),
    /// A short progress text for the task pill ("Pressing \"7\"").
    Step(String),
    /// A short warning for the warning pill ("Can't do this one in the background").
    Warning(String),
    /// The task pill's headline: the job queue ("1/3 open Excel · then: sort")
    /// or the plan ("Step 2 of 4: sort by date").
    Title(String),
}

/// How a task ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done(String),
    Stopped(String),
    Refused(String),
    Failed(String),
    MaxTurns(u32),
    Stuck(String),
}

impl Outcome {
    pub fn text(&self) -> String {
        match self {
            Outcome::Done(s) => format!("Done: {s}"),
            Outcome::Stopped(s) => format!("Stopped: {s}"),
            Outcome::Refused(s) => format!("Refused: {s}"),
            Outcome::Failed(s) => format!("Failed: {s}"),
            Outcome::MaxTurns(n) => format!("Stopped after {n} turns (the limit). Ask again to continue."),
            Outcome::Stuck(s) => format!("Stopped and asking you: {s}. What should happen next?"),
        }
    }
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// The gate's view of a parsed line.
pub fn gate_command(c: &Command) -> GateCommand {
    GateCommand {
        verb: c.verb.clone(),
        text: s(&Value::Object(c.args.clone()), "text"),
        keys: c
            .args
            .get("keys")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()),
        key: c.args.get("key").and_then(Value::as_str).map(str::to_string),
        modifier: c.args.get("modifier").and_then(Value::as_bool),
    }
}

/// The input line for a pixel or key command (element and other verbs: None).
pub fn input_line(c: &Command) -> Option<Line> {
    let i = |k: &str| c.int(k);
    let text = || c.args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    Some(match c.verb.as_str() {
        "move" => Line::Move { x: i("x"), y: i("y") },
        "click" => Line::Click {
            x: i("x"),
            y: i("y"),
            button: match c.args.get("button").and_then(Value::as_str) {
                Some("right") => Button::Right,
                Some("middle") => Button::Middle,
                _ => Button::Left,
            },
            count: i("count").clamp(1, 3) as u32,
        },
        "double" => Line::Double { x: i("x"), y: i("y") },
        "drag" => Line::Drag {
            x1: i("x1"),
            y1: i("y1"),
            x2: i("x2"),
            y2: i("y2"),
        },
        "scroll" => Line::Scroll {
            x: i("x"),
            y: i("y"),
            dx: i("dx"),
            dy: i("dy"),
        },
        "type" => Line::Type { text: text() },
        "press" => Line::Press {
            keys: c
                .args
                .get("keys")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        },
        "hold" => Line::Hold {
            key: c.args.get("key")?.as_str()?.to_string(),
        },
        "release" => Line::Release {
            key: c.args.get("key")?.as_str()?.to_string(),
        },
        _ => return None,
    })
}

/// Where the risk floor looks before a line runs.
#[derive(Debug, Clone, PartialEq)]
pub enum RiskAt {
    None,
    /// A frame pixel (pixel clicks).
    Point(i64, i64),
    /// The `#N` element of the table.
    Element,
    /// The focused element (Enter, or typed text that ends in Enter).
    Focused,
}

pub fn risk_at(c: &Command) -> RiskAt {
    let ends_enter = |c: &Command| {
        c.args
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|t| t.ends_with('\n') || t.ends_with('\r'))
    };
    match c.verb.as_str() {
        "click" | "double" => RiskAt::Point(c.int("x"), c.int("y")),
        "drag" => RiskAt::Point(c.int("x1"), c.int("y1")),
        "el_press" => RiskAt::Element,
        "el_type" if ends_enter(c) => RiskAt::Element,
        "type" if ends_enter(c) => RiskAt::Focused,
        "press" | "hold" if freefall_gate::rules::is_focus_key(&gate_command(c)) => RiskAt::Focused,
        _ => RiskAt::None,
    }
}

/// Where the AI cursor goes (and the ring shows) before a line acts: every
/// pointer line, and the element of an `#N` line (press, type, focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingAt {
    Point(i64, i64),
    Element,
}

pub fn ring_at(c: &Command) -> Option<RingAt> {
    match c.verb.as_str() {
        "click" | "double" | "move" | "scroll" => Some(RingAt::Point(c.int("x"), c.int("y"))),
        "drag" => Some(RingAt::Point(c.int("x1"), c.int("y1"))),
        "el_press" | "el_type" | "el_focus" => Some(RingAt::Element),
        _ => None,
    }
}

/// Verbs that act on the PC (everything else only shows or answers).
pub fn acts(verb: &str) -> bool {
    matches!(
        verb,
        "move"
            | "click"
            | "double"
            | "drag"
            | "scroll"
            | "type"
            | "press"
            | "hold"
            | "release"
            | "el_press"
            | "el_type"
            | "el_focus"
            | "open"
    )
}

/// The keys that answer the confirm pill "Yes". No line may press them: only the user does.
pub const PILL_KEYS: &[&str] = &["control", "shift", "y"];

/// The safety verdict for one acting line, before it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Deny(String),
    Ask(String),
    Allow,
}

/// The gate's hard rules, then (when the gate does not already ask) the risk
/// floor. One function for Claude's lines, instant commands and Live lines.
pub fn verdict(
    rules: &freefall_gate::Rules,
    c: &Command,
    text: &str,
    floor: impl FnOnce() -> Option<String>,
) -> Verdict {
    let gc = gate_command(c);
    if c.verb == "press"
        && let Some(keys) = &gc.keys
    {
        let mut k: Vec<String> = keys.iter().map(|k| k.to_ascii_lowercase()).collect();
        k.sort();
        let mut pill: Vec<String> = PILL_KEYS.iter().map(|s| s.to_string()).collect();
        pill.sort();
        if k == pill {
            return Verdict::Deny("Ctrl+Shift+Y answers Updraft's confirm pill; only the user presses it".into());
        }
    }
    let gate = if c.verb == "open" {
        rules.text_rules(text)
    } else {
        rules.rule_check(&gc, &[])
    };
    if let Some(v) = gate {
        match v.action {
            freefall_gate::Action::Deny => return Verdict::Deny(v.reason),
            freefall_gate::Action::Confirm => return Verdict::Ask(v.reason),
            freefall_gate::Action::Allow => {}
        }
    }
    match floor() {
        Some(r) => Verdict::Ask(r),
        None => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_lines::{Parsed, parse_line};

    #[test]
    fn one_verdict_for_every_line() {
        let rules = freefall_gate::Rules::new(freefall_gate::Platform::Windows);
        assert_eq!(verdict(&rules, &cmd("press ctrl+s"), "", || None), Verdict::Allow);
        assert!(matches!(
            verdict(&rules, &cmd("press alt+f4"), "", || None),
            Verdict::Ask(_)
        ));
        assert!(matches!(
            verdict(&rules, &cmd("type \"format c: /q\""), "format c: /q", || None),
            Verdict::Deny(_)
        ));
        assert_eq!(
            verdict(&rules, &cmd("click 1 1"), "", || Some(
                "button \"Send\" says send".into()
            )),
            Verdict::Ask("button \"Send\" says send".into())
        );
        match verdict(&rules, &cmd("press ctrl+shift+y"), "", || None) {
            Verdict::Deny(r) => assert!(r.contains("confirm pill")),
            other => panic!("{other:?}"),
        }
        assert_eq!(verdict(&rules, &cmd("press ctrl+y"), "", || None), Verdict::Allow);
    }

    fn cmd(line: &str) -> Command {
        match parse_line(line, Some(1568), Some(882), 0, None, true) {
            Some(Parsed::Command(c)) => c,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn lines_map_to_input() {
        assert_eq!(
            input_line(&cmd("click 10 20 right")),
            Some(Line::Click {
                x: 10,
                y: 20,
                button: Button::Right,
                count: 1
            })
        );
        assert_eq!(input_line(&cmd("double 5 6")), Some(Line::Double { x: 5, y: 6 }));
        assert_eq!(
            input_line(&cmd("press ctrl+s")),
            Some(Line::Press {
                keys: vec!["control".into(), "s".into()]
            })
        );
        assert_eq!(input_line(&cmd("type \"hi\"")), Some(Line::Type { text: "hi".into() }));
        assert_eq!(
            input_line(&cmd("scroll 1 2 0 360")),
            Some(Line::Scroll {
                x: 1,
                y: 2,
                dx: 0,
                dy: 360
            })
        );
        assert_eq!(input_line(&cmd("say \"x\"")), None);
    }

    #[test]
    fn the_gate_sees_keys_and_text() {
        let rules = freefall_gate::Rules::new(freefall_gate::Platform::Windows);
        let v = rules.rule_check(&gate_command(&cmd("press alt+f4")), &[]).unwrap();
        assert_eq!(v.action, freefall_gate::Action::Confirm);
        let v = rules.rule_check(&gate_command(&cmd("press win+r")), &[]).unwrap();
        assert_eq!(v.action, freefall_gate::Action::Confirm);
        let v = rules
            .rule_check(&gate_command(&cmd("type \"format c: /q\"")), &[])
            .unwrap();
        assert_eq!(v.action, freefall_gate::Action::Deny, "{v:?}");
        assert!(rules.rule_check(&gate_command(&cmd("type \"hello\"")), &[]).is_none());
        assert!(rules.rule_check(&gate_command(&cmd("press ctrl+c")), &[]).is_none());
    }

    #[test]
    fn the_risk_floor_looks_at_the_right_place() {
        assert_eq!(risk_at(&cmd("click 10 20")), RiskAt::Point(10, 20));
        assert_eq!(risk_at(&cmd("press enter")), RiskAt::Focused);
        assert_eq!(risk_at(&cmd("press ctrl+s")), RiskAt::None);
        assert_eq!(risk_at(&cmd("type \"hi\\n\"")), RiskAt::Focused);
        assert_eq!(risk_at(&cmd("type \"hi\"")), RiskAt::None);
        assert_eq!(risk_at(&cmd("scroll 1 1 0 100")), RiskAt::None);
    }

    #[test]
    fn the_ai_cursor_goes_to_every_pointer_and_element_line() {
        assert_eq!(ring_at(&cmd("click 10 20")), Some(RingAt::Point(10, 20)));
        assert_eq!(ring_at(&cmd("click 10 20 right")), Some(RingAt::Point(10, 20)));
        assert_eq!(ring_at(&cmd("double 30 40")), Some(RingAt::Point(30, 40)));
        assert_eq!(ring_at(&cmd("move 5 6")), Some(RingAt::Point(5, 6)));
        assert_eq!(ring_at(&cmd("scroll 7 8 0 360")), Some(RingAt::Point(7, 8)));
        assert_eq!(ring_at(&cmd("drag 1 2 300 400")), Some(RingAt::Point(1, 2)));
        for v in ["el_press", "el_type", "el_focus"] {
            let mut c = cmd("click 1 1");
            c.verb = v.into();
            assert_eq!(ring_at(&c), Some(RingAt::Element), "{v}");
        }
        assert_eq!(ring_at(&cmd("press enter")), None);
        assert_eq!(ring_at(&cmd("type \"hi\"")), None, "typing goes where the cursor already is");
    }

    #[test]
    fn outcomes_read_plainly() {
        assert_eq!(Outcome::Done("saved".into()).text(), "Done: saved");
        assert!(Outcome::MaxTurns(15).text().contains("15 turns"));
        assert!(acts("el_press") && !acts("say") && !acts("done"));
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use std::time::{Duration, Instant};

    use freefall_client_core::backend::{Accessibility, AxAction, Input};
    use freefall_client_core::plan::{self, Mapping};
    use freefall_client_core::protocol::{AxElement, Mode as WireMode};
    use freefall_gate::{Platform, Rules};
    use freefall_lines::{Command, LineParser, Parsed, parse_line};
    use freefall_windows::win::input::WinInput;
    use serde_json::{Value, json};

    use super::{Note, Outcome, RingAt, RiskAt, Verdict, acts, gate_command, input_line, ring_at, risk_at, verdict};
    use crate::act;
    use crate::expect::{self, Check};
    use crate::brain::claude::{Claude, Msg};
    use crate::brain::prompt::{self, LineResult};
    use crate::brain::stream::{self, Event, Usage};
    use crate::config::{Config, Mode};
    use crate::guards::Guards;
    use crate::log::Log;
    use crate::observe::{self, Observer};
    use crate::risk;
    use crate::system::{self, Sys};
    use crate::winsys::{self, Foreground, Probe};

    /// Where a task shows what happens, asks, and hears "stop".
    pub trait Surface {
        fn note(&mut self, n: Note);
        /// Ask before a line runs; false on no or timeout.
        fn confirm(&mut self, line: &str, reason: &str, secs: u64) -> bool;
        /// Some(reason) once the user stopped or took over.
        fn stop(&mut self) -> Option<String>;
        /// The user has the command box open: the task waits.
        fn paused(&mut self) -> bool {
            false
        }
        /// A correction the user typed while the task runs.
        fn correction(&mut self) -> Option<String> {
            None
        }
        /// A taught step's text that is asked each time (`type #? {ask}`):
        /// the user types it (None: no way to ask, or no answer).
        fn ask_text(&mut self, _prompt: &str) -> Option<String> {
            None
        }
    }

    /// Per-task options from the caller.
    pub struct TaskOpts {
        #[allow(dead_code)]
        pub mode: Mode,
        /// CLI safety: refuse unless the foreground executable has this name.
        pub expect_exe: Option<String>,
        pub max_turns: u32,
        /// Lines recalled from the local memory, shown on the first turn.
        pub memory: Vec<String>,
    }

    /// How a replay from memory ended.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Replayed {
        /// Every step ran and every check passed.
        Done { steps: usize },
        /// Step `at` (0-based) did not work; `done` steps ran before it.
        Failed { at: usize, shape: String, why: &'static str },
        /// Stopped, refused or stuck: the task ends here, no fallback.
        Ended(Outcome),
    }

    pub struct Runner<'a> {
        cfg: &'a Config,
        surface: &'a mut dyn Surface,
        log: &'a Log,
        mode: Mode,
        obs: Observer,
        input: WinInput,
        probe: Probe,
        rules: Rules,
        guards: Guards,
        // The current turn's view.
        fg: Option<Foreground>,
        mapping: Option<Mapping>,
        table: Vec<AxElement>,
        turn: u32,
        results: Vec<LineResult>,
        commands: u32,
        acted: bool,
        finished: Option<Outcome>,
        pub usage: Usage,
        /// The last verdict action ("allow", "confirm", "deny", ...), for Live results.
        last_verdict: Option<String>,
        /// Live lines use turn numbers of their own (the once-guard is per turn and index).
        live_turn: u32,
        /// Config `use_my_mouse`: a line no app takes in the background may
        /// borrow the real pointer and keyboard. Off: never.
        pub use_my_mouse: bool,
        /// Corrections from the user for the next look.
        corrections: Vec<String>,
        /// Own-pointer mode: the window the user had in front.
        user_front: Option<isize>,
        /// The line that went wrong this turn: the rest of the turn is skipped.
        halted: Option<String>,
        /// CLI `--expect`: checked again before every acting line.
        expect_exe: Option<String>,
        /// The app (pid) that answered a close with its own prompt, and when:
        /// its Save / Don't Save / Discard / Cancel buttons are the user's.
        save_prompt: Option<(u32, Instant)>,
        /// The line being handled: as written, and its element's selector
        /// (for the run log, so the local memory can learn a routine).
        cur: Option<(String, Option<Value>)>,
        /// The user's whole utterance (Office lines run only when it names the app).
        pub utterance: String,
        /// Plan, act, check: the plan, re-plans, failed actions, the done gate.
        planner: crate::brain::plan::Planner,
        /// The acting line being handled: its never-repeat signature.
        cur_sig: Option<String>,
        /// The last element an acting line used (for the session context).
        last_el: Option<String>,
        /// The last look's windows, focus and errors (for the diff).
        prev_snap: Option<crate::screendiff::Snapshot>,
    }

    /// The frame Claude gets: at most this wide or tall (JPEG quality 0.7).
    pub const BRAIN_EDGE: u32 = 1280;

    /// Before Claude: replay a routine the local memory has for this exact
    /// request (Drive only). Some(outcome) ends the task; None hands it to
    /// Claude, with what happened added to `notes` for its first turn.
    /// One request through the typed-task path (the command box, voice, and
    /// a job Gemini Live delegates): an instant command, else a routine from
    /// the local memory, else Claude with the recalled lines. `claude` gives
    /// the Claude process (the tray's warm spare, or a new one).
    pub fn run_request(
        cfg: &Config,
        surface: &mut dyn Surface,
        log: &Log,
        mode: Mode,
        request: &str,
        expect: Option<String>,
        claude: &mut dyn FnMut(&str) -> Result<Claude, String>,
    ) -> Outcome {
        // Several jobs in one sentence: an ordered list, one after another;
        // a failure or a confirm stops the rest.
        let chain = crate::chain::split(request);
        if chain.items.len() < 2 {
            return run_one(cfg, surface, log, mode, request, request, expect, claude, chain.unclear).0;
        }
        let n = chain.items.len();
        log.record("chain", json!({"items": n}));
        let mut done = Vec::new();
        for (i, item) in chain.items.iter().enumerate() {
            surface.note(Note::Title(crate::chain::queue_title(&chain.items, i)));
            let (o, asked) = run_one(cfg, surface, log, mode, item, request, expect.clone(), claude, false);
            log.record("chain.item", json!({"at": i + 1, "of": n, "done": matches!(o, Outcome::Done(_)), "asked": asked}));
            let why = match (&o, asked) {
                (Outcome::Done(_), false) => None,
                (Outcome::Done(_), true) => Some("it needed your confirm"),
                _ => Some("it did not finish"),
            };
            if let Some(why) = why {
                let rest = crate::chain::stopped_text(&chain.items, i, why);
                if rest.is_empty() {
                    return o;
                }
                return match o {
                    Outcome::Done(s) => Outcome::Done(format!("{s}. {rest}")),
                    Outcome::Failed(s) => Outcome::Failed(format!("{s}. {rest}")),
                    Outcome::Stopped(s) => Outcome::Stopped(format!("{s}. {rest}")),
                    Outcome::Refused(s) => Outcome::Refused(format!("{s}. {rest}")),
                    Outcome::Stuck(s) => Outcome::Stuck(format!("{s}. {rest}")),
                    other => other,
                };
            }
            if let Outcome::Done(s) = o {
                done.push(s);
            }
        }
        Outcome::Done(format!("All {n} jobs done: {}", done.join("; ")))
    }

    /// Counts the confirm pills a job raised (a confirm stops a chain).
    struct Counting<'s> {
        inner: &'s mut dyn Surface,
        asked: u32,
    }

    impl Surface for Counting<'_> {
        fn note(&mut self, n: Note) {
            self.inner.note(n)
        }
        fn confirm(&mut self, line: &str, reason: &str, secs: u64) -> bool {
            self.asked += 1;
            self.inner.confirm(line, reason, secs)
        }
        fn stop(&mut self) -> Option<String> {
            self.inner.stop()
        }
        fn paused(&mut self) -> bool {
            self.inner.paused()
        }
        fn correction(&mut self) -> Option<String> {
            self.inner.correction()
        }
        fn ask_text(&mut self, prompt: &str) -> Option<String> {
            self.inner.ask_text(prompt)
        }
    }

    /// One job: resolved against the session context, then run; the
    /// context remembers it. (outcome, whether a confirm pill was raised).
    #[allow(clippy::too_many_arguments)]
    fn run_one(
        cfg: &Config,
        surface: &mut dyn Surface,
        log: &Log,
        mode: Mode,
        request: &str,
        utterance: &str,
        expect: Option<String>,
        claude: &mut dyn FnMut(&str) -> Result<Claude, String>,
        unclear: bool,
    ) -> (Outcome, bool) {
        let mut counting = Counting { inner: surface, asked: 0 };
        let resolved = crate::context::resolve(request, &crate::context::recent());
        if resolved.request != request.trim() {
            log.record("context.again", json!({"as": resolved.request}));
        }
        let mut notes = resolved.notes.clone();
        if unclear {
            notes.push(
                "This request may hold several jobs joined by \"and\": do every part, in order (write a plan).".into(),
            );
        }
        let (o, entry) = run_single(cfg, &mut counting, log, mode, &resolved.request, utterance, expect, claude, notes);
        crate::context::remember(entry);
        (o, counting.asked > 0)
    }

    /// The typed-task path for one job: a taught routine, an instant
    /// command, a replay from memory, else Claude on the model the router
    /// picks. Returns the outcome and the context entry it leaves.
    #[allow(clippy::too_many_arguments)]
    fn run_single(
        cfg: &Config,
        surface: &mut dyn Surface,
        log: &Log,
        mode: Mode,
        request: &str,
        utterance: &str,
        expect: Option<String>,
        claude: &mut dyn FnMut(&str) -> Result<Claude, String>,
        context_notes: Vec<String>,
    ) -> (Outcome, crate::context::Entry) {
        let blank = |o: &Outcome| crate::context::Entry {
            request: request.to_string(),
            window: String::new(),
            element: String::new(),
            result: o.text(),
            ok: matches!(o, Outcome::Done(_)),
        };
        // A routine the user taught, by name ("run <name>"): no model. Its
        // first run plays in Guide (decision 4); Drive after the user's yes.
        if let Some(r) = crate::memory::taught_for(request) {
            let guide = r.guide_first() || mode != Mode::Drive;
            let m = if guide { Mode::Guide } else { Mode::Drive };
            let mut runner = match Runner::new(cfg, surface, log, m) {
                Ok(r) => r,
                Err(e) => {
                    let o = Outcome::Failed(e);
                    let e = blank(&o);
                    return (o, e);
                }
            };
            runner.expect_exe = expect.clone();
            let o = run_taught(&mut runner, log, &r, guide);
            let e = runner.context_entry(request, &o);
            runner.release();
            return (o, e);
        }
        let inst = crate::instant::parse(request).filter(|_| mode != Mode::Guide);
        let mut runner = match Runner::new(cfg, surface, log, mode) {
            Ok(r) => r,
            Err(e) => {
                let o = Outcome::Failed(e);
                let e = blank(&o);
                return (o, e);
            }
        };
        runner.utterance = utterance.to_string();
        if let Some(i) = inst {
            let o = runner.run_instant(&i);
            let e = runner.context_entry(request, &o);
            runner.release();
            return (o, e);
        }
        // The local memory first: a job that worked twice replays with no model.
        let front_exe = expect
            .clone()
            .unwrap_or_else(|| winsys::user_window().map(|f| f.exe_name().to_string()).unwrap_or_default());
        let mut notes = Vec::new();
        if let Some(o) = try_replay(&mut runner, log, request, &mut notes) {
            let e = runner.context_entry(request, &o);
            runner.release();
            return (o, e);
        }
        let mut memory = crate::memory::recall_for(log, request, &front_exe);
        memory.extend(notes);
        memory.extend(context_notes);
        // The brain router: the strong model for multi-step or unclear work,
        // the light one only for a clear one-step request.
        let route = crate::brain::router::route(request, &cfg.model, &cfg.brain_model);
        if cfg!(feature = "claude") {
            runner.surface.note(Note::Status(format!("Claude {} ({})", route.model, route.reason)));
        }
        let mut claude = match claude(&route.model) {
            Ok(c) => c,
            Err(e) => {
                let o = Outcome::Failed(e);
                let e = blank(&o);
                return (o, e);
            }
        };
        log.record(
            "route",
            json!({"routed": route.model, "ran": claude.model, "brain": route.brain, "reason": route.reason,
                   "steps": route.class.steps, "apps": route.class.apps}),
        );
        let opts = TaskOpts {
            mode,
            expect_exe: expect,
            max_turns: cfg.max_turns,
            memory,
        };
        let o = runner.run(&mut claude, request, &opts);
        let e = runner.context_entry(request, &o);
        runner.release();
        claude.kill();
        (o, e)
    }

    /// A taught routine: shown in Guide (badges, path and callouts on the
    /// real elements, nothing done), then "Do it for real next time?"; or
    /// replayed in Drive through the gate and the confirm pill.
    pub fn run_taught(runner: &mut Runner, log: &Log, r: &crate::memory::Routine, guide: bool) -> Outcome {
        let t0 = Instant::now();
        let n = r.steps.iter().filter(|s| !s.check).count();
        if guide {
            let res = runner.guide_steps(&r.steps);
            let ms = t0.elapsed().as_millis();
            let shown = match &res {
                Ok(k) => *k,
                Err(_) => 0,
            };
            log.record(
                "teach.replay",
                json!({"mode": "guide", "steps": n, "shown": shown, "ok": res.is_ok(), "ms": ms, "first": r.guide_first()}),
            );
            return match res {
                Err(o) => o,
                Ok(_) if !r.checked() => Outcome::Done(format!(
                    "Showed \u{201C}{}\u{201D} ({n} steps). It has no check, so Updraft only shows it.",
                    r.name
                )),
                Ok(_) if !r.guide_first() => Outcome::Done(format!("Showed \u{201C}{}\u{201D} ({n} steps).", r.name)),
                Ok(_) => {
                    let yes = runner.ask(
                        "Do it for real next time?",
                        &format!("\u{201C}{}\u{201D}: Yes lets Updraft do these {n} steps itself; risky steps still ask", r.name),
                        30,
                    );
                    crate::memory::set_guided(&r.pattern, yes);
                    log.record("teach.guided", json!({"yes": yes}));
                    Outcome::Done(if yes {
                        format!("Next time \u{201C}run {}\u{201D} does it for real.", r.name)
                    } else {
                        format!("OK: \u{201C}{}\u{201D} stays shown, not done.", r.name)
                    })
                }
            };
        }
        let res = runner.replay(&r.steps);
        let ms = t0.elapsed().as_millis();
        let (ok, ran) = match &res {
            Replayed::Done { steps } => (true, *steps),
            Replayed::Failed { at, .. } => (false, *at),
            Replayed::Ended(_) => (false, 0),
        };
        log.record("teach.replay", json!({"mode": "drive", "steps": n, "ran": ran, "ok": ok, "ms": ms}));
        crate::memory::note_replay(log, r, ok, ran, ms);
        match res {
            Replayed::Done { .. } => Outcome::Done(format!("Done: \u{201C}{}\u{201D} ({n} steps in {ms} ms, no model)", r.name)),
            Replayed::Ended(o) => o,
            Replayed::Failed { at, shape, why } => Outcome::Failed(format!(
                "\u{201C}{}\u{201D} stopped at step {} ({shape}): {why}. Run it again, or teach it again.",
                r.name,
                at + 1
            )),
        }
    }

    /// Whether a typed request runs on this PC with no model at all: every
    /// part of it is a taught routine, an instant command (not in Guide) or
    /// a job the local memory replays (Drive). Anything else goes to Gemini.
    pub fn runs_locally(request: &str, mode: Mode) -> bool {
        let local = |r: &str| {
            crate::memory::taught_for(r).is_some()
                || (mode != Mode::Guide && crate::instant::parse(r).is_some())
                || (mode == Mode::Drive && crate::memory::routine_for(r).is_some())
        };
        let chain = crate::chain::split(request);
        !chain.unclear && !chain.items.is_empty() && chain.items.iter().all(|i| local(i))
    }

    pub fn try_replay(runner: &mut Runner, log: &Log, request: &str, notes: &mut Vec<String>) -> Option<Outcome> {
        if runner.mode != Mode::Drive {
            return None;
        }
        let r = crate::memory::routine_for(request)?;
        let t0 = Instant::now();
        let res = runner.replay(&r.steps);
        let ms = t0.elapsed().as_millis();
        match res {
            Replayed::Done { steps } => {
                crate::memory::note_replay(log, &r, true, steps, ms);
                Some(Outcome::Done(format!(
                    "From memory: {} ({steps} steps in {ms} ms, no model)",
                    r.request
                )))
            }
            Replayed::Ended(o) => {
                crate::memory::note_replay(log, &r, false, 0, ms);
                Some(o)
            }
            Replayed::Failed { at, shape, why } => {
                crate::memory::note_replay(log, &r, false, at, ms);
                notes.push(format!(
                    "Just now Updraft replayed a job it learned before, with no model: {at} of {} steps ran, \
                     then step {} ({shape}) failed: {why}. Look at the screen and finish the request; \
                     do not redo what already shows its effect.",
                    r.steps.len(),
                    at + 1
                ));
                runner.reset_guards();
                None
            }
        }
    }

    /// What one Live line did.
    #[derive(Debug, Clone, PartialEq)]
    pub struct LiveLine {
        pub line: String,
        pub outcome: String,
        /// The gate or the user refused it.
        pub denied: bool,
        /// It ran (or, in Dry-run, would have run).
        pub ok: bool,
        /// The line ended the run (Esc, takeover, a loop guard).
        pub finished: Option<Outcome>,
    }

    fn short(s: &str) -> String {
        let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.chars().count() > 300 {
            one.chars().take(300).collect::<String>() + "…"
        } else {
            one
        }
    }

    /// The automation id of a desktop icon row in the element table.
    const DESKTOP_ICON: &str = "updraft-desktop-icon";

    /// Where Updraft's pointer goes for a system action: the window's title
    /// bar, the taskbar corner (show desktop) or Start. None: it stays put.
    fn sys_point(sys: &Sys, win: Option<&Foreground>) -> Option<(f64, f64)> {
        let [_, _, w, h] = winsys::primary_rect();
        match sys {
            Sys::ShowDesktop | Sys::RestoreWindows => Some((w - 8.0, h - 24.0)),
            Sys::StartMenu => Some((w / 2.0, h - 24.0)),
            Sys::Switch(_) | Sys::Close(_) | Sys::Minimize(_) | Sys::Maximize(_) | Sys::Restore(_) => win
                // A minimized window sits far off screen: the pointer stays put.
                .filter(|f| f.rect[0] > -30_000.0 && f.rect[1] > -30_000.0)
                .map(|f| {
                let [x, y, fw, _] = f.rect;
                let tx = match sys {
                    Sys::Close(_) => x + fw - 24.0,
                    Sys::Minimize(_) => x + fw - 116.0,
                    Sys::Maximize(_) | Sys::Restore(_) => x + fw - 70.0,
                    _ => x + fw / 2.0,
                };
                (tx, y + 16.0)
            }),
            _ => None,
        }
    }

    impl<'a> Runner<'a> {
        /// On the task thread: COM, capture, UIA and input are created here.
        pub fn new(cfg: &'a Config, surface: &'a mut dyn Surface, log: &'a Log, mode: Mode) -> Result<Self, String> {
            freefall_windows::win::init()?;
            Ok(Runner {
                cfg,
                surface,
                log,
                mode,
                obs: Observer::new()?,
                input: WinInput::default(),
                probe: Probe::new()?,
                rules: Rules::new(Platform::Windows),
                guards: Guards::default(),
                fg: None,
                mapping: None,
                table: Vec::new(),
                turn: 0,
                results: Vec::new(),
                commands: 0,
                acted: false,
                finished: None,
                usage: Usage::default(),
                last_verdict: None,
                live_turn: 1_000_000,
                // Under the test lock only posted input to the locked app's window.
                use_my_mouse: cfg.use_my_mouse && crate::guards::test_lock().is_none(),
                corrections: Vec::new(),
                user_front: None,
                halted: None,
                expect_exe: None,
                save_prompt: None,
                cur: None,
                utterance: String::new(),
                planner: Default::default(),
                cur_sig: None,
                last_el: None,
                prev_snap: None,
            })
        }

        /// What this job leaves in the session context.
        pub fn context_entry(&self, request: &str, o: &Outcome) -> crate::context::Entry {
            let window = self
                .fg
                .as_ref()
                .map(|f| crate::context::window_text(&self.cfg.block_list, &f.exe, &f.title))
                .unwrap_or_default();
            let private = self
                .fg
                .as_ref()
                .is_some_and(|f| crate::memory::sensitive(&self.cfg.block_list, &f.exe, &f.title));
            crate::context::Entry {
                request: request.to_string(),
                window,
                element: if private { String::new() } else { self.last_el.clone().unwrap_or_default() },
                result: o.text(),
                ok: matches!(o, Outcome::Done(_)),
            }
        }

        /// The open windows (private ones without their title), the window
        /// in front, the focused element, and error texts in this window.
        fn snapshot(&mut self, fg: &Foreground, table: &[AxElement]) -> crate::screendiff::Snapshot {
            use crate::screendiff::{Snapshot, Win, error_texts};
            use freefall_windows::win::probe;
            let bl = self.cfg.block_list.clone();
            let own = winsys::own_pid();
            let mut windows: Vec<Win> = Vec::new();
            let mut exes = std::collections::HashMap::new();
            for w in probe::raw_windows() {
                if !w.visible || w.cloaked || w.iconic || w.tool || w.pid == own {
                    continue;
                }
                if freefall_windows::winlist::is_shell_window(&w.class) {
                    continue;
                }
                let title = probe::title(w.hwnd);
                if title.is_empty() {
                    continue;
                }
                let exe = exes
                    .entry(w.pid)
                    .or_insert_with(|| probe::image_path(w.pid).unwrap_or_default())
                    .clone();
                let win = Win::masked(&bl, &exe, &title);
                if !windows.contains(&win) {
                    windows.push(win);
                }
                if windows.len() >= 12 {
                    break;
                }
            }
            let front_f = winsys::user_window();
            let front_private = front_f
                .as_ref()
                .is_some_and(|f| crate::memory::sensitive(&bl, &f.exe, &f.title));
            let front = front_f.map(|f| Win::masked(&bl, &f.exe, &f.title));
            let focused = if front_private {
                "in a private window".to_string()
            } else {
                self.probe
                    .focused()
                    .map(|t| {
                        if t.password {
                            "a password field".to_string()
                        } else {
                            let n: String = t.name.chars().take(60).collect();
                            format!("{} {n:?}", t.role)
                        }
                    })
                    .unwrap_or_default()
            };
            let errors = if crate::memory::sensitive(&bl, &fg.exe, &fg.title) {
                Vec::new()
            } else {
                let names: Vec<String> = table.iter().map(observe::name_of).collect();
                let titles: Vec<&str> = windows.iter().filter(|w| w.title != "private window").map(|w| w.title.as_str()).collect();
                error_texts(names.iter().map(String::as_str).chain(titles))
            };
            Snapshot { front, windows, focused, errors }
        }

        /// A `plan` or `at` line: the pill shows "Step i of n".
        fn plan_line(&mut self, parsed: Result<crate::brain::plan::PlanLine, String>, raw: &str) {
            use crate::brain::plan::PlanLine;
            self.commands += 1;
            self.surface.note(Note::Line(raw.to_string()));
            let r = match parsed {
                Err(e) => Err(e),
                Ok(PlanLine::Plan(steps)) => {
                    let n = steps.len();
                    let again = !self.planner.steps.is_empty();
                    let r = self.planner.plan(steps);
                    if r.is_ok() {
                        self.log.record("plan", json!({"turn": self.turn, "steps": n, "replan": again}));
                    }
                    if let Err(why) = &r {
                        self.finished = Some(Outcome::Stuck(why.clone()));
                    }
                    r
                }
                Ok(PlanLine::At(i)) => self.planner.at(i),
            };
            match r {
                Ok(title) => {
                    self.surface.note(Note::Title(title.clone()));
                    self.results.push(LineResult { line: raw.to_string(), outcome: format!("shown: {title}") });
                }
                Err(e) => self.results.push(LineResult { line: raw.to_string(), outcome: format!("rejected: {e}") }),
            }
        }

        /// An `office APP OP` line: the Scope-decision rules, then the fixed
        /// COM script. Its content goes to Claude only (the run log keeps
        /// the outcome's length).
        fn office_line(&mut self, parsed: Result<crate::office::OfficeCmd, String>, raw: &str) {
            self.commands += 1;
            self.cur = None;
            // The pill and Gemini see what it does, never the values in it.
            let what = match &parsed {
                Ok(c) => c.describe(),
                Err(_) => "office (a line Updraft could not read)".into(),
            };
            self.surface.note(Note::Line(what.clone()));
            if self.skipped(raw) {
                return;
            }
            let cmd = match parsed {
                Ok(c) => c,
                Err(e) => {
                    self.result("office ...", format!("rejected: {e}"));
                    return;
                }
            };
            // From here the line is named by what it does: the run log never
            // holds the values (they may come from a mail or a sheet).
            let written = raw;
            let what_s = what.clone();
            let raw = what_s.as_str();
            self.log.record("line", json!({"turn": self.turn, "line": what, "verb": "office"}));
            let deny = |me: &mut Self, why: String| {
                me.verdict(raw, "deny", &why);
                me.result(raw, format!("refused: {why}"));
            };
            if let Some(lock) = crate::guards::test_lock() {
                return deny(self, format!("test lock: only {lock} may be used"));
            }
            let said = if self.utterance.is_empty() { "" } else { self.utterance.as_str() };
            if !crate::office::named(said, cmd.app) {
                return deny(
                    self,
                    format!(
                        "the user's request does not name {} or its item; Updraft drives Office only when asked",
                        cmd.app.word()
                    ),
                );
            }
            if self.mode == Mode::Guide {
                self.verdict(raw, "skip", "Guide mode never acts");
                self.result(raw, "not run: Guide mode never acts".into());
                return;
            }
            let ask = crate::office::confirm_reason(&cmd);
            let sig = crate::brain::plan::signature(written, None, cmd.app.word());
            if self.planner.failed_before(&sig) {
                return deny(self, "this exact Office action already failed; try another way or stop".into());
            }
            if let Some(why) = self.guards.line(raw, self.turn) {
                self.verdict(raw, "stop", &why);
                self.finished = Some(Outcome::Stuck(why));
                return;
            }
            match &ask {
                Some(r) => self.verdict(raw, "confirm", r),
                None => self.verdict(raw, "allow", ""),
            }
            if self.mode == Mode::DryRun {
                let r = match &ask {
                    Some(r) => format!("dry-run: would ask first ({r}), then: {what}"),
                    None => format!("dry-run: not run; would: {what}"),
                };
                self.result(raw, r);
                return;
            }
            if let Some(o) = self.wait_paused() {
                self.finished = Some(o);
                return;
            }
            if let Some(reason) = &ask {
                let yes = self.surface.confirm(&what, reason, self.cfg.confirm_seconds);
                self.log.record("confirm", json!({"turn": self.turn, "line": what, "reason": reason, "yes": yes}));
                if !yes {
                    self.result(raw, format!("not run: the user said no or did not answer ({reason})"));
                    return;
                }
            }
            if let Some(o) = self.stop_check() {
                self.finished = Some(o);
                return;
            }
            self.surface.note(Note::Step(what.clone()));
            self.surface.note(Note::Acting(true));
            let t0 = Instant::now();
            let out = crate::office::win::run(&cmd, None, false);
            self.surface.note(Note::Acting(false));
            self.acted = true;
            self.planner.acted();
            let reads = matches!(cmd.op, crate::office::Op::Read { .. });
            let (outcome, logged) = match out {
                Ok(text) => {
                    // A read is its own check: its content is the result.
                    if reads {
                        self.planner.checked();
                    }
                    let n = text.chars().count();
                    (format!("ok: {text}"), format!("ok ({n} characters)"))
                }
                Err(e) => {
                    self.planner.failed(&sig);
                    let e = format!("failed: {}", short(&e));
                    (e.clone(), e)
                }
            };
            self.surface.note(Note::Ran { line: what.clone(), outcome: logged.clone() });
            self.log.record(
                "ran",
                json!({"turn": self.turn, "line": what, "outcome": logged, "ms": t0.elapsed().as_millis(), "sens": true}),
            );
            if self.halted.is_none() && expect::went_wrong(&outcome) {
                self.halted = Some(short(raw));
            }
            self.results.push(LineResult { line: raw.to_string(), outcome });
        }

        /// Live: look at the window in front (block-list, elevation, own
        /// window), map the monitor at `long_edge` and read its UIA table. No
        /// pixels are captured here.
        pub fn live_view(&mut self, long_edge: u32, expect: Option<&str>) -> Result<(), Outcome> {
            let fg = self.check_foreground(expect)?;
            let m = self.obs.mapping_for(&fg, long_edge);
            let (table, _) = if fg.is_desktop() {
                (self.desktop_table(&m), 0)
            } else {
                match fg.binding {
                    Some(b) => self.obs.table(b, m.region, m.frame, self.cfg.max_elements),
                    None => (Vec::new(), 0),
                }
            };
            self.fg = Some(fg);
            self.mapping = Some(m);
            self.table = table;
            Ok(())
        }

        /// A frame point on the screen (for the ring that shows a `find`).
        pub fn live_screen_point(&self, x: i64, y: i64) -> Option<(f64, f64)> {
            self.screen_point(x, y)
        }

        pub fn live_table(&self) -> &[AxElement] {
            &self.table
        }

        pub fn live_frame(&self) -> [u32; 2] {
            self.mapping.map(|m| m.frame).unwrap_or([0, 0])
        }

        pub fn live_window(&self) -> Option<&Foreground> {
            self.fg.as_ref()
        }

        /// Live: one JPEG of the monitor in front at `long_edge` (for the vision fallback).
        pub fn live_capture(&mut self, long_edge: u32) -> Result<Vec<u8>, String> {
            let fg = self.fg.clone().ok_or("no window in front")?;
            let o = self.obs.observe(&fg, long_edge, 0)?;
            Ok(o.jpeg)
        }

        /// A fresh start for the loop guards (each Live call, each delegated task).
        pub fn reset_guards(&mut self) {
            self.guards = Guards::default();
            self.finished = None;
        }

        /// Live: one resolved Updraft line through exactly the path a Claude
        /// line takes (parser, gate, risk floor, loop guards, confirm pill,
        /// Dry-run/Guide/Drive). Call `live_view` first.
        pub fn live_line(&mut self, line: &str) -> LiveLine {
            self.live_turn += 1;
            self.turn = self.live_turn;
            self.results.clear();
            self.halted = None;
            self.last_verdict = None;
            if let Some(sys) = system::parse(line) {
                self.sys_line(sys, line.trim());
                return self.live_result(line);
            }
            if self.draw_line(line) {
                return self.live_result(line);
            }
            let Some(m) = self.mapping else {
                return LiveLine {
                    line: line.into(),
                    outcome: "failed: no view of the screen".into(),
                    denied: false,
                    ok: false,
                    finished: None,
                };
            };
            let elements = observe::to_elements(&self.table, &format!("live{}", self.turn), self.cfg.max_elements);
            match parse_line(
                line,
                Some(m.frame[0] as i64),
                Some(m.frame[1] as i64),
                0,
                Some(&elements),
                true,
            ) {
                Some(p) => self.handle(p),
                None => self.result(line, "not a command".into()),
            }
            self.live_result(line)
        }

        /// The last line's result as Live reads it.
        fn live_result(&mut self, line: &str) -> LiveLine {
            let outcome = self
                .results
                .last()
                .map(|r| r.outcome.clone())
                .unwrap_or_else(|| "no result".into());
            let v = self.last_verdict.clone().unwrap_or_default();
            let denied = v == "deny" || outcome.starts_with("not run: the user said no");
            let ok = outcome.starts_with("ok")
                || outcome == "opened"
                || outcome.starts_with("dry-run")
                || matches!(outcome.as_str(), "shown" | "marked" | "waited" | "drawn" | "cleared");
            LiveLine {
                line: line.into(),
                outcome,
                denied,
                ok,
                finished: self.finished.take(),
            }
        }

        /// The foreground window, if Updraft may work on it.
        fn check_foreground(&mut self, expect: Option<&str>) -> Result<Foreground, Outcome> {
            // Updraft's own windows (the box, the tray menu's window, the
            // pill) are never the target: the user's window behind them is.
            let fg = winsys::user_window().ok_or_else(|| {
                Outcome::Refused(
                    "no window Updraft may use is in front (a UAC prompt or the lock screen may be showing; \
                     Windows doesn't let normal apps control them)"
                        .into(),
                )
            })?;
            self.vet(fg, expect)
        }

        /// Own-pointer mode (Drive without `use_my_mouse`): Updraft works on
        /// its target window wherever it is, and the user keeps the foreground.
        fn own_pointer(&self) -> bool {
            self.mode == Mode::Drive && !self.use_my_mouse
        }

        /// The window this turn works on. Own-pointer mode: the target app's
        /// window (found by `--expect`, else the window in front when the
        /// task started), re-found every turn, never brought to the front.
        /// Otherwise: the window in front.
        fn pick_target(&mut self, expect: Option<&str>) -> Result<Foreground, Outcome> {
            if !self.own_pointer() {
                return self.check_foreground(expect);
            }
            let fg = match &self.fg {
                Some(prev) => winsys::target_window(prev.hwnd, prev.pid).or_else(|| {
                    let exe = prev.exe_name().to_string();
                    (!exe.is_empty()).then(|| winsys::find_app(&exe)).flatten()
                }),
                None => {
                    let front = winsys::user_window();
                    match expect {
                        Some(want) => front
                            .filter(|f| {
                                let n = f.exe_name().to_ascii_lowercase();
                                let w = want.to_ascii_lowercase();
                                n.trim_end_matches(".exe") == w.trim_end_matches(".exe")
                            })
                            .or_else(|| winsys::find_app(want)),
                        None => front,
                    }
                }
            };
            let fg = fg.ok_or_else(|| {
                Outcome::Failed(match expect {
                    Some(w) => format!("no window of {w} is showing (closed or minimized)"),
                    None => "the app's window is gone (closed or minimized)".into(),
                })
            })?;
            self.vet(fg, expect)
        }

        /// The checks every target passes: not Updraft, not on the
        /// block-list, not elevated, the expected app.
        fn vet(&mut self, fg: Foreground, expect: Option<&str>) -> Result<Foreground, Outcome> {
            if fg.is_own() {
                return Err(Outcome::Failed("Updraft's own window is in front".into()));
            }
            if let Some(p) = risk::blocked(&self.cfg.block_list, &fg.exe, &fg.title) {
                return Err(Outcome::Refused(format!(
                    "the window in front ({}) is on the block-list (\"{p}\"); nothing was captured",
                    fg.exe_name()
                )));
            }
            if fg.elevated {
                return Err(Outcome::Refused(format!(
                    "This window runs as administrator; Windows doesn't let normal apps control it. \
                     ({}; click another window first.)",
                    fg.exe_name()
                )));
            }
            if let Some(lock) = crate::guards::test_lock()
                && (fg.is_desktop() || !crate::guards::lock_allows_window(lock, fg.exe_name()))
            {
                return Err(Outcome::Refused(format!(
                    "test lock: only {lock} may be used, not {}",
                    fg.exe_name()
                )));
            }
            if let Some(want) = expect {
                let name = fg.exe_name().to_ascii_lowercase();
                let want = want.to_ascii_lowercase();
                if name != want && name.trim_end_matches(".exe") != want.trim_end_matches(".exe") {
                    return Err(Outcome::Refused(format!(
                        "the window in front is {} ({:?}), not {want}; nothing was captured",
                        fg.exe_name(),
                        fg.title
                    )));
                }
            }
            Ok(fg)
        }

        fn stop_check(&mut self) -> Option<Outcome> {
            self.surface.stop().map(Outcome::Stopped)
        }

        /// Run an instant command (no model) on the foreground window.
        pub fn run_instant(&mut self, inst: &crate::instant::Instant) -> Outcome {
            let fg = match self.check_foreground(None) {
                Ok(fg) => fg,
                Err(o) => return o,
            };
            let m = self.obs.mapping_for(&fg, self.cfg.long_edge);
            let lines = inst.lines(m.frame[0] as i64, m.frame[1] as i64);
            self.fg = Some(fg);
            self.mapping = Some(m);
            self.turn = 1;
            for (i, l) in lines.iter().enumerate() {
                if let Some(sys) = system::parse(l) {
                    self.sys_line(sys, l);
                    if let Some(o) = self.finished.take() {
                        return o;
                    }
                    continue;
                }
                match parse_line(
                    l,
                    Some(m.frame[0] as i64),
                    Some(m.frame[1] as i64),
                    i as i64,
                    None,
                    true,
                ) {
                    Some(p) => self.handle(p),
                    None => self.result(l, "not a command".into()),
                }
                if let Some(o) = self.finished.take() {
                    return o;
                }
            }
            let last = self.results.last().map(|r| r.outcome.clone()).unwrap_or_default();
            if last.starts_with("ok") || last == "opened" || last.starts_with("dry-run") {
                Outcome::Done(format!("{} -> {last}", lines.join("; ")))
            } else {
                Outcome::Failed(format!("{} -> {last}", lines.join("; ")))
            }
        }

        /// The task loop with Claude.
        pub fn run(&mut self, claude: &mut Claude, request: &str, opts: &TaskOpts) -> Outcome {
            let o = self.run_turns(claude, request, opts);
            if self.own_pointer() {
                let pid = self.fg.as_ref().map(|f| f.pid).unwrap_or(0);
                std::thread::sleep(Duration::from_millis(150));
                self.give_back_front(pid);
            }
            o
        }

        /// Replay a routine from the local memory with no model. Each line
        /// goes through the same parser, gate, risk floor, loop guards and
        /// confirm pill as a Claude line; each element is found again by its
        /// selector in a fresh table, never by an old `#N`.
        pub fn replay(&mut self, steps: &[crate::memory::Step]) -> Replayed {
            self.turn = 1;
            self.results.clear();
            self.halted = None;
            self.finished = None;
            let r = self.replay_steps(steps);
            if self.own_pointer() {
                let pid = self.fg.as_ref().map(|f| f.pid).unwrap_or(0);
                std::thread::sleep(Duration::from_millis(150));
                self.give_back_front(pid);
            }
            r
        }

        fn replay_steps(&mut self, steps: &[crate::memory::Step]) -> Replayed {
            let mut stale = true;
            for (i, st) in steps.iter().enumerate() {
                if let Some(o) = self.stop_check() {
                    return Replayed::Ended(o);
                }
                if let Some(o) = self.wait_paused() {
                    return Replayed::Ended(o);
                }
                let shape = st.shape();
                let fail = |why: &'static str| Replayed::Failed {
                    at: i,
                    shape: shape.clone(),
                    why,
                };
                self.surface.note(Note::Step(format!("From memory: {shape}")));
                let verb = st.line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                let windowless = verb == "open" || verb == "sys";
                if let Some(exe) = st.exe.as_deref().filter(|_| !windowless) {
                    match self.replay_target(exe, stale) {
                        Ok(()) => stale = false,
                        Err(Ok(o)) => return Replayed::Ended(o),
                        Err(Err(why)) => return fail(why),
                    }
                }
                let mut line = st.line.clone();
                if line.contains("#?") || line.contains("@?") {
                    let Some(sel) = &st.sel else {
                        return fail("the step has no element");
                    };
                    let n = match self.find_sel(sel) {
                        Some(n) => n,
                        None => {
                            // The table may be old: read the window once more.
                            let exe = st.exe.clone().unwrap_or_default();
                            match self.replay_target(&exe, true) {
                                Ok(()) => {}
                                Err(Ok(o)) => return Replayed::Ended(o),
                                Err(Err(why)) => return fail(why),
                            }
                            match self.find_sel(sel) {
                                Some(n) => n,
                                None => return fail("its element was not found"),
                            }
                        }
                    };
                    line = line.replace("#?", &format!("#{n}"));
                    if line.contains("@?") {
                        // A taught pointer step (double, right-click, scroll) at the element's centre.
                        let Some(e) = self.table.iter().find(|e| e.n == Some(n)) else {
                            return fail("its element was not found");
                        };
                        line = line.replace("@?", &format!("{} {}", e.x + e.w / 2, e.y + e.h / 2));
                    }
                }
                // A taught password step: Updraft never types it. The user does,
                // with the field spotlit, then says yes.
                if line.contains("<secret>") {
                    let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    self.draw_line(&format!("spotlight {target} \"Type your password here\" \"Updraft never types it; press Yes when done\""));
                    let yes = self.surface.confirm("Type it yourself in the spotlit field, then press Yes", "a password step: Updraft never types it", 60);
                    self.draw_line("clear spotlights");
                    if !yes {
                        return Replayed::Ended(Outcome::Stopped(format!("you said no to: {shape}")));
                    }
                    self.result(&shape, "ok: typed by the user".into());
                    continue;
                }
                if line.contains("{ask}") {
                    let field = st.sel.as_ref().map(|s| s.label()).unwrap_or_else(|| "the field".into());
                    match self.surface.ask_text(&format!("What should I type in {field}?")) {
                        Some(t) if !t.is_empty() && !t.contains('"') => line = line.replace("{ask}", &format!("\"{t}\"")),
                        _ => return fail("it needs the text you typed (asked each time) and none was given"),
                    }
                }
                let before = self.results.len();
                if let Some(sys) = system::parse(&line) {
                    self.sys_line(sys, line.trim());
                } else if self.draw_line(&line) {
                } else if let Some(chk) = expect::parse(&line) {
                    self.check(chk, line.trim());
                } else {
                    let (w, h) = match self.mapping {
                        Some(m) => (Some(m.frame[0] as i64), Some(m.frame[1] as i64)),
                        None => (None, None),
                    };
                    let elements = observe::to_elements(&self.table, &format!("m{i}"), self.cfg.max_elements);
                    match parse_line(&line, w, h, i as i64, Some(&elements), true) {
                        Some(p) => self.handle(p),
                        None => self.result(&line, "not a command".into()),
                    }
                }
                if let Some(o) = self.finished.take() {
                    return Replayed::Ended(o);
                }
                let Some(out) = self.results.get(before..).and_then(|r| r.last()).map(|r| r.outcome.clone()) else {
                    return fail("did not run");
                };
                let ok = out.starts_with("ok")
                    || matches!(out.as_str(), "opened" | "waited" | "shown" | "marked");
                if !ok {
                    if out.starts_with("not run: the user said no") {
                        return Replayed::Ended(Outcome::Stopped(format!("you said no to: {shape}")));
                    }
                    return fail(if out.starts_with("refused") {
                        "it was refused"
                    } else if out.starts_with("expected") {
                        "the check did not pass"
                    } else {
                        "it did not work"
                    });
                }
                if windowless || matches!(verb.as_str(), "press" | "type") {
                    stale = true;
                }
            }
            Replayed::Done { steps: steps.len() }
        }

        /// How long the confirm pill waits (config).
        pub fn confirm_seconds(&self) -> u64 {
            self.cfg.confirm_seconds
        }

        /// Ask the user on the confirm pill (Yes / No).
        pub fn ask(&mut self, line: &str, reason: &str, secs: u64) -> bool {
            self.surface.confirm(line, reason, secs)
        }

        /// Show a taught routine on the real elements: a step badge and a
        /// callout for each step in turn, then the path between them. Never
        /// acts (Guide mode). Ok(steps shown).
        pub fn guide_steps(&mut self, steps: &[crate::memory::Step]) -> Result<usize, Outcome> {
            self.turn = 1;
            self.results.clear();
            self.finished = None;
            let shown_steps: Vec<&crate::memory::Step> = steps.iter().filter(|s| !s.check).collect();
            let total = shown_steps.len();
            let mut k = 0u32;
            let mut stale = true;
            for st in shown_steps {
                if let Some(o) = self.stop_check() {
                    return Err(o);
                }
                let shape = st.shape();
                self.surface.note(Note::Step(format!("Showing: {shape}")));
                if let Some(exe) = st.exe.as_deref() {
                    match self.replay_target(exe, stale) {
                        Ok(()) => stale = false,
                        Err(Ok(o)) => return Err(o),
                        Err(Err(why)) => return Err(Outcome::Failed(format!("step {} ({shape}): {why}", k + 1))),
                    }
                }
                k += 1;
                let text = shape.replace('"', "");
                let n = st.sel.as_ref().and_then(|sel| self.find_sel(sel));
                match n {
                    Some(n) => {
                        self.draw_line(&format!("step {k} #{n} \"{text}\""));
                        self.draw_line(&format!("callout #{n} \"Step {k} of {total}\" \"{text}\""));
                    }
                    // A key or a step whose element is not on screen: said, not drawn.
                    None => self.surface.note(Note::Say(format!("Step {k}: {shape}"))),
                }
                std::thread::sleep(Duration::from_millis(1400));
                if k < total as u32 {
                    self.draw_line("clear callouts");
                }
            }
            if k > 1 {
                let path: Vec<String> = (1..=k).map(|i| i.to_string()).collect();
                self.draw_line(&format!("path {}", path.join(" ")));
            }
            Ok(k as usize)
        }

        fn find_sel(&self, sel: &crate::memory::Sel) -> Option<u32> {
            crate::memory::find(&self.table, sel)
        }

        /// Point the runner at the routine's app (waiting a moment for a
        /// window it just opened) and read its element table. Err(Ok) ends
        /// the task (a refusal), Err(Err) hands it to Claude.
        fn replay_target(&mut self, exe: &str, stale: bool) -> Result<(), Result<Outcome, &'static str>> {
            let want = crate::memory::exe_stem(exe);
            let same = self
                .fg
                .as_ref()
                .filter(|f| crate::memory::exe_stem(f.exe_name()) == want)
                .and_then(|f| winsys::target_window(f.hwnd, f.pid));
            let fg = match same {
                Some(f) => f,
                None => {
                    let end = Instant::now() + Duration::from_secs(6);
                    loop {
                        if let Some(f) = winsys::find_app(exe) {
                            break f;
                        }
                        if Instant::now() >= end {
                            return Err(Err("the app's window did not show"));
                        }
                        if let Some(o) = self.stop_check() {
                            return Err(Ok(o));
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            };
            let changed = self.fg.as_ref().map(|f| f.hwnd) != Some(fg.hwnd);
            let fg = self.vet(fg, None).map_err(Ok)?;
            if !changed && !stale && self.mapping.is_some() {
                self.fg = Some(fg);
                return Ok(());
            }
            let behind = self.own_pointer() && winsys::foreground().is_none_or(|f| f.hwnd != fg.hwnd);
            self.obs.ax.set_background(behind);
            if behind {
                let o = self
                    .obs
                    .observe_window(&fg, self.cfg.long_edge, self.cfg.max_elements)
                    .map_err(|_| Err("the window could not be read"))?;
                self.mapping = Some(o.mapping);
                self.table = o.table;
            } else {
                let m = self.obs.mapping_for(&fg, self.cfg.long_edge);
                self.table = match fg.binding {
                    Some(b) => self.obs.table(b, m.region, m.frame, self.cfg.max_elements).0,
                    None => Vec::new(),
                };
                self.mapping = Some(m);
            }
            self.fg = Some(fg);
            Ok(())
        }

        fn run_turns(&mut self, claude: &mut Claude, request: &str, opts: &TaskOpts) -> Outcome {
            let one_turn = self.mode != Mode::Drive;
            let max = if one_turn { 1 } else { opts.max_turns };
            let mut empty_turns = 0;
            let mut notes: Vec<String> = Vec::new();
            self.expect_exe = opts.expect_exe.clone();
            for turn in 1..=max {
                self.turn = turn;
                self.halted = None;
                if let Some(o) = self.stop_check() {
                    return o;
                }
                if let Some(o) = self.wait_paused() {
                    return o;
                }
                self.take_corrections();
                for c in self.corrections.drain(..) {
                    notes.push(format!(
                        "User correction (typed while you worked; where it differs from the request, it wins): {c}"
                    ));
                }
                let fg = match self.pick_target(opts.expect_exe.as_deref()) {
                    Ok(fg) => fg,
                    Err(o) => return o,
                };
                if self.own_pointer() {
                    self.give_back_front(fg.pid);
                }
                // Behind the user's window: its own pixels, and UIA without SetFocus.
                let behind = self.own_pointer() && winsys::foreground().is_none_or(|f| f.hwnd != fg.hwnd);
                self.obs.ax.set_background(behind);
                if behind {
                    notes.push(
                        "The app is behind another window. Press #N elements; keys may be ignored.".into(),
                    );
                }
                self.surface.note(Note::Status(format!(
                    "Turn {turn}: looking at {}{}",
                    fg.exe_name(),
                    if behind { " (behind your window)" } else { "" }
                )));
                // A fresh, small screenshot every turn (at most 1280 px).
                let edge = self.cfg.long_edge.min(BRAIN_EDGE);
                let seen = if behind {
                    self.obs.observe_window(&fg, edge, self.cfg.max_elements)
                } else {
                    self.obs.observe(&fg, edge, self.cfg.max_elements)
                };
                let mut o = match seen {
                    Ok(o) => o,
                    Err(e) => return Outcome::Failed(format!("capture: {e}")),
                };
                if fg.is_desktop() {
                    // The shell's own windows are left out of the UIA table:
                    // the desktop's icons come from the desktop reader.
                    o.table = self.desktop_table(&o.mapping);
                    o.total_elements = o.table.len();
                }
                // Always sees the screen: the open windows, the focus, and what
                // changed since the last look. A private target (block list or
                // the memory's sensitive list) or a block-listed window in the
                // frame: no screenshot, "private window" instead.
                let snap = self.snapshot(&fg, &o.table);
                let private: Option<String> = if crate::memory::sensitive(&self.cfg.block_list, &fg.exe, &fg.title) {
                    Some(format!("{} is a private app", crate::memory::friendly_app(&fg.exe)))
                } else {
                    let mut exes = std::collections::HashMap::new();
                    crate::live::session::private_on_screen(self.cfg, &fg, o.mapping.region, &mut exes)
                };
                let mut screen = crate::screendiff::describe(&snap, 8);
                let changes = crate::screendiff::diff(self.prev_snap.as_ref(), &snap);
                if !changes.is_empty() {
                    self.log.record("screen.diff", json!({"turn": turn, "changes": changes.len()}));
                }
                screen.extend(changes);
                self.prev_snap = Some(snap);
                if private.is_none() {
                    // The last turn's actions are now in a fresh screenshot.
                    self.planner.checked();
                }
                // Debugging aid: what Claude saw (a folder named by the tester).
                if private.is_none()
                    && let Ok(dir) = std::env::var("UPDRAFT_SAVE_FRAMES")
                {
                    let _ = std::fs::write(std::path::Path::new(&dir).join(format!("turn{turn}.jpg")), &o.jpeg);
                }
                let rows = observe::table_rows(&o.table, self.cfg.max_elements);
                self.surface.note(Note::Observed {
                    turn,
                    elements: o.table.len(),
                    total: o.total_elements,
                    frame: o.mapping.frame,
                    ms_capture: o.ms_capture,
                    ms_uia: o.ms_uia,
                    window: format!("{} ({})", fg.title, fg.exe_name()),
                });
                let sig = format!("{}\n{}", fg.title, rows.join("\n"));
                let fp = observe::fingerprint(&o.jpeg);
                if self.acted || turn == 1 {
                    if let Some(why) = self.guards.screen(fp, if rows.is_empty() { "" } else { &sig }) {
                        return Outcome::Stuck(why);
                    }
                    if self.guards.unchanged_turns() > 0 {
                        notes.push("the screen looks unchanged since your last lines; try another way".into());
                    }
                }
                let elements = observe::to_elements(&o.table, &format!("t{turn}"), self.cfg.max_elements);
                let mut parser = match LineParser::new(
                    Some(o.mapping.frame[0] as i64),
                    Some(o.mapping.frame[1] as i64),
                    "pixels",
                    Some(elements),
                    true,
                ) {
                    Ok(p) => p,
                    Err(e) => return Outcome::Failed(e),
                };
                let text = prompt::turn_text(&prompt::Turn {
                    mode: self.mode,
                    turn,
                    max_turns: max,
                    request,
                    frame: o.mapping.frame,
                    window_title: &fg.title,
                    exe: fg.exe_name(),
                    table: &rows,
                    total_elements: o.total_elements.max(o.table.len()),
                    results: &self.results,
                    notes: &notes,
                    memory: if turn == 1 { &opts.memory } else { &[] },
                    screen: &screen,
                    private: private.as_deref(),
                });
                notes.clear();
                self.fg = Some(fg);
                self.mapping = Some(o.mapping);
                self.table = o.table;
                self.results.clear();
                self.acted = false;
                let before = self.commands;
                self.log.record(
                    "turn",
                    json!({"turn": turn, "elements": self.table.len(), "frame": o.mapping.frame, "bytes": o.jpeg.len(),
                           "private": private.is_some(), "model": claude.model}),
                );
                let sent = Instant::now();
                let image = if private.is_none() { Some(o.jpeg.as_slice()) } else { None };
                if let Err(e) = claude.send(&stream::user_message(image, &text)) {
                    return Outcome::Failed(e);
                }
                self.surface.note(Note::Thinking(true));
                let streamed = self.stream(claude, &mut parser, sent);
                self.surface.note(Note::Thinking(false));
                if let Some(out) = streamed {
                    return out;
                }
                for p in parser.prose.drain(..) {
                    self.surface.note(Note::Prose(p));
                }
                if let Some(o) = self.finished.take() {
                    return o;
                }
                if one_turn {
                    return Outcome::Done(match self.mode {
                        Mode::Guide => "the steps are shown on screen".into(),
                        _ => "Dry-run, so nothing was done. To let it act: tray icon > Typed tasks > Drive".into(),
                    });
                }
                if self.commands == before {
                    empty_turns += 1;
                    if empty_turns >= 2 {
                        return Outcome::Failed("Claude wrote no command lines twice".into());
                    }
                    notes.push("you wrote no command lines; answer only with command lines".into());
                } else {
                    empty_turns = 0;
                }
                // Let the screen settle before the next look.
                std::thread::sleep(Duration::from_millis(if self.acted { 400 } else { 50 }));
            }
            Outcome::MaxTurns(max)
        }

        /// Read Claude's stream for one turn; Some(outcome) ends the task.
        fn stream(&mut self, claude: &mut Claude, parser: &mut LineParser, sent: Instant) -> Option<Outcome> {
            let mut first_line: Option<u128> = None;
            let mut flushed = false;
            let mut lines = expect::Lines::default();
            loop {
                if let Some(o) = self.stop_check() {
                    return Some(o);
                }
                self.take_corrections();
                if sent.elapsed() > Duration::from_secs(120) {
                    return Some(Outcome::Failed("Claude did not answer within 120 s".into()));
                }
                let Some(msg) = claude.recv(Duration::from_millis(40)) else {
                    continue;
                };
                match msg {
                    Msg::Event(Event::Text(t)) => {
                        // A finished task reads on to the result (its usage
                        // counts) but runs nothing more.
                        for l in lines.feed(&t) {
                            if self.finished.is_none() {
                                first_line.get_or_insert(sent.elapsed().as_millis());
                                self.feed_line(parser, &l);
                            }
                        }
                    }
                    Msg::Event(Event::MessageStop) => {
                        flushed = true;
                        self.flush_lines(parser, &mut lines, &mut first_line, sent);
                    }
                    Msg::Event(Event::Result {
                        text, is_error, usage, ..
                    }) => {
                        if !flushed {
                            self.flush_lines(parser, &mut lines, &mut first_line, sent);
                        }
                        self.usage.add(&usage);
                        self.log.record(
                            "usage",
                            json!({"turn": self.turn, "input": usage.input_total(), "output": usage.output,
                                   "first_line_ms": first_line, "turn_ms": sent.elapsed().as_millis()}),
                        );
                        self.surface.note(Note::Usage {
                            turn: self.turn,
                            usage,
                            first_line_ms: first_line,
                            turn_ms: sent.elapsed().as_millis(),
                        });
                        if is_error {
                            return Some(Outcome::Failed(format!("Claude CLI: {}", short(&text))));
                        }
                        return None;
                    }
                    Msg::Event(Event::RateLimited(m)) => return Some(Outcome::Failed(m)),
                    Msg::Event(Event::Init { tools, mcp, .. }) => {
                        if tools > 0 || mcp > 0 {
                            return Some(Outcome::Failed(format!(
                                "Claude CLI started with {tools} tools and {mcp} MCP servers; Updraft needs them off"
                            )));
                        }
                    }
                    Msg::Event(_) => {}
                    Msg::Closed(why) => {
                        let hint = if why.to_lowercase().contains("login") || why.to_lowercase().contains("auth") {
                            " Sign in by running `claude` once in a terminal."
                        } else {
                            ""
                        };
                        return Some(Outcome::Failed(format!("Claude CLI ended: {}{hint}", short(&why))));
                    }
                }
            }
        }

        /// One whole streamed line: Updraft's own checks, or the parser.
        fn feed_line(&mut self, parser: &mut LineParser, line: &str) {
            if let Some(sys) = system::parse(line) {
                self.sys_line(sys, line.trim());
                return;
            }
            if self.draw_line(line) {
                return;
            }
            if let Some(p) = crate::brain::plan::parse(line) {
                self.plan_line(p, line.trim());
                return;
            }
            if let Some(o) = crate::office::parse(line) {
                self.office_line(o, line.trim());
                return;
            }
            match expect::parse(line) {
                Some(chk) => self.check(chk, line.trim()),
                None => {
                    for p in parser.feed(line) {
                        if self.finished.is_none() {
                            self.handle(p);
                        }
                    }
                }
            }
        }

        fn flush_lines(
            &mut self,
            parser: &mut LineParser,
            lines: &mut expect::Lines,
            first_line: &mut Option<u128>,
            sent: Instant,
        ) {
            if let Some(rest) = lines.rest()
                && self.finished.is_none()
            {
                first_line.get_or_insert(sent.elapsed().as_millis());
                self.feed_line(parser, &rest);
            }
            for p in parser.flush() {
                if self.finished.is_none() {
                    first_line.get_or_insert(sent.elapsed().as_millis());
                    self.handle(p);
                }
            }
        }

        /// `expect` / `wait for`: read the window again (a second UIA
        /// reader) until the text shows or the time is up.
        fn check(&mut self, chk: Check, raw: &str) {
            self.commands += 1;
            let sel = chk
                .n()
                .and_then(|n| self.table.iter().find(|e| e.n == Some(n)))
                .and_then(|e| crate::memory::selector(&e.role, e.id.as_deref().unwrap_or(""), &observe::name_of(e)));
            self.cur = Some((raw.to_string(), sel));
            self.surface.note(Note::Line(raw.to_string()));
            if self.skipped(raw) {
                return;
            }
            let text = chk.text().to_string();
            if self.mode != Mode::Drive {
                self.result(raw, format!("dry-run: would check that \"{text}\" shows"));
                return;
            }
            let old = match chk.n() {
                Some(n) => match self.table.iter().find(|e| e.n == Some(n)) {
                    Some(e) => Some(e.clone()),
                    None => {
                        self.result(raw, format!("failed: no element #{n} in this turn's table"));
                        return;
                    }
                },
                None => None,
            };
            let (Some(fg), Some(m)) = (self.fg.clone(), self.mapping) else {
                self.result(raw, "failed: no view of the screen".into());
                return;
            };
            let Some(b) = fg.binding else {
                self.result(raw, "failed: the window cannot be read".into());
                return;
            };
            if matches!(chk, Check::WaitFor { .. }) {
                self.surface.note(Note::Step(format!("Waiting for \u{201C}{text}\u{201D}")));
            }
            let start = Instant::now();
            let mut last = String::new();
            loop {
                let title = winsys::foreground().map(|f| f.title).unwrap_or_default();
                let table = self.obs.poll_table(b, m.region, m.frame, self.cfg.max_elements.max(150));
                let el = old.as_ref().and_then(|o| expect::same(&table, o));
                if let Some(e) = el {
                    last = observe::row(e);
                }
                // The focused document's own text (Word, editors): read here,
                // compared here, never sent.
                let doc = if old.is_none() {
                    self.probe.focused_text(fg.pid, 20_000).unwrap_or_default()
                } else {
                    String::new()
                };
                let in_doc = !doc.is_empty() && expect::norm(&doc).contains(&expect::norm(&text));
                if in_doc || ((old.is_none() || el.is_some()) && expect::seen(&text, &title, &table, el)) {
                    let ms = start.elapsed().as_millis();
                    self.planner.checked();
                    self.result(raw, format!("ok: seen after {ms} ms"));
                    return;
                }
                if start.elapsed() >= Duration::from_millis(chk.limit_ms()) {
                    break;
                }
                if let Some(o) = self.stop_check() {
                    self.finished = Some(o);
                    return;
                }
                std::thread::sleep(Duration::from_millis(expect::POLL_MS));
            }
            let secs = chk.limit_ms() as f64 / 1000.0;
            let seen = if last.is_empty() {
                String::new()
            } else {
                format!("; the element now reads: {last}")
            };
            self.result(raw, format!("expected \"{text}\": not seen within {secs} s{seen}"));
        }

        /// The user has the command box open (typing a correction): wait.
        fn wait_paused(&mut self) -> Option<Outcome> {
            while self.surface.paused() {
                if let Some(o) = self.stop_check() {
                    return Some(o);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        }

        /// A correction ends this turn's plan; the next look carries it.
        fn take_corrections(&mut self) {
            while let Some(c) = self.surface.correction() {
                self.log.record("correction", json!({"turn": self.turn, "text": c}));
                self.corrections.push(c);
                if self.halted.is_none() {
                    self.halted = Some("the user sent a correction".into());
                }
            }
        }

        /// After a line went wrong the rest of the turn is skipped (Claude
        /// looks again); true when this line is skipped.
        fn skipped(&mut self, raw: &str) -> bool {
            if let Some(why) = &self.halted {
                self.cur = None;
                let why = why.clone();
                self.surface.note(Note::Ran {
                    line: raw.to_string(),
                    outcome: "skipped".into(),
                });
                self.results.push(LineResult {
                    line: raw.to_string(),
                    outcome: format!("skipped: an earlier line went wrong ({why})"),
                });
                return true;
            }
            false
        }

        /// Before an acting line: the same window still in front, and still
        /// one Updraft may use. Err(outcome text) skips the line (and so the
        /// rest of the turn); a refusal ends the task.
        fn still_in_front(&mut self) -> Result<(), String> {
            let Some(was) = self.fg.as_ref().map(|f| f.hwnd) else {
                return Ok(());
            };
            if self.own_pointer() {
                // The user may use any window; only a change in the target
                // app (a dialog it opened, or its window gone) needs a look.
                let pid = self.fg.as_ref().map(|f| f.pid).unwrap_or(0);
                return match winsys::target_window(was, pid) {
                    Some(f) if f.hwnd == was => Ok(()),
                    Some(f) => Err(format!(
                        "not run: {} opened another window ({:?}); look again",
                        f.exe_name(),
                        f.title
                    )),
                    None => Err("not run: the app's window is gone or minimized; look again".into()),
                };
            }
            let now = winsys::foreground();
            if now.as_ref().is_some_and(|f| f.hwnd == was) {
                return Ok(());
            }
            let expect = self.expect_exe.clone();
            match self.check_foreground(expect.as_deref()) {
                Err(o @ Outcome::Refused(_)) => {
                    let why = o.text();
                    self.finished = Some(o);
                    Err(format!("refused: {why}"))
                }
                Err(o) => Err(format!("not run: {}", o.text())),
                Ok(f) if f.hwnd == was => Ok(()),
                Ok(f) => Err(format!(
                    "not run: the window in front changed to {:?} ({}); look again",
                    f.title,
                    f.exe_name()
                )),
            }
        }

        fn result(&mut self, line: &str, outcome: String) {
            let outcome = if outcome.contains("can't do this one in the background") && !self.use_my_mouse {
                format!("{outcome}. Tell the user plainly: {}", system::MOUSE_HINT)
            } else {
                outcome
            };
            self.surface.note(Note::Ran {
                line: line.to_string(),
                outcome: outcome.clone(),
            });
            let mut rec = json!({"turn": self.turn, "line": line, "outcome": outcome});
            if let Some((written, sel)) = self.cur.take() {
                if written != line {
                    rec["as"] = json!(written);
                }
                if let Some(s) = sel {
                    rec["sel"] = s;
                }
            }
            if let Some(f) = &self.fg {
                rec["exe"] = json!(f.exe_name());
                if crate::memory::sensitive(&self.cfg.block_list, &f.exe, &f.title) {
                    rec["sens"] = json!(true);
                }
            }
            self.log.record("ran", rec);
            // A failed action is remembered: it is never run again as it was.
            match self.cur_sig.take() {
                Some(sig) if outcome.starts_with("failed") => self.planner.failed(&sig),
                _ => {}
            }
            if outcome.contains("can't do this one in the background") {
                self.surface.note(Note::Warning(act::CANT_SHOW.into()));
            }
            if self.mode == Mode::Drive && self.halted.is_none() && expect::went_wrong(&outcome) {
                self.halted = Some(short(line));
            }
            self.results.push(LineResult {
                line: line.to_string(),
                outcome,
            });
        }

        fn verdict(&mut self, line: &str, action: &str, reason: &str) {
            self.last_verdict = Some(action.to_string());
            self.surface.note(Note::Verdict {
                line: line.into(),
                action: action.into(),
                reason: reason.into(),
            });
            self.log.record(
                "verdict",
                json!({"turn": self.turn, "line": line, "action": action, "reason": reason}),
            );
        }

        /// A draw line (`arrow`, `circle`, `step`, `clear`...): drawn on the
        /// overlay, never acting. False when the line is not one.
        fn draw_line(&mut self, line: &str) -> bool {
            use crate::drawline::{DrawCmd, Shape, Target};
            let Some(parsed) = crate::drawline::parse(line) else {
                return false;
            };
            // A card's text may come from a mail or a page: the log keeps its length.
            let written = line.trim().to_string();
            let raw = match &parsed {
                Ok(DrawCmd::Shape(c)) if c.kind == crate::drawline::Kind::Card => {
                    format!("card ({} characters)", written.chars().count())
                }
                _ => written,
            };
            self.surface.note(Note::Line(raw.clone()));
            self.log.record("line", json!({"turn": self.turn, "line": raw, "verb": "draw"}));
            let cmd = match parsed {
                Ok(c) => c,
                Err(e) => {
                    self.result(&raw, format!("rejected: {e}"));
                    return true;
                }
            };
            let c = match cmd {
                DrawCmd::Clear(cl) => {
                    self.surface.note(Note::Clear(cl));
                    self.result(&raw, "cleared".into());
                    return true;
                }
                DrawCmd::Shape(c) => c,
            };
            let rect = c.rect;
            let at = |me: &Self, t: &Option<Target>| -> Result<crate::drawline::Anchor, String> {
                match t {
                    Some(t) => me.anchor_for(t, rect),
                    None => Err("no target".into()),
                }
            };
            let shape = (|| -> Result<Shape, String> {
                let text = c.title().to_string();
                Ok(match c.kind {
                    crate::drawline::Kind::Arrow => Shape::Arrow {
                        from: match &c.from {
                            Some(f) => Some(self.anchor_for(f, None)?),
                            None => None,
                        },
                        to: at(self, &c.at)?,
                        bend: c.bend,
                        text,
                    },
                    crate::drawline::Kind::Circle => Shape::Circle { at: at(self, &c.at)?, text },
                    crate::drawline::Kind::Highlight => Shape::Highlight { at: at(self, &c.at)?, text },
                    crate::drawline::Kind::Underline => Shape::Underline { at: at(self, &c.at)? },
                    crate::drawline::Kind::Spotlight => Shape::Spotlight {
                        at: at(self, &c.at)?,
                        title: text,
                        body: c.body().to_string(),
                        dim: c.dim.unwrap_or(0.48),
                    },
                    crate::drawline::Kind::Callout => Shape::Callout { at: at(self, &c.at)?, title: text, body: c.body().to_string() },
                    crate::drawline::Kind::Step => Shape::Step { at: at(self, &c.at)?, n: c.n.unwrap_or(0), label: text },
                    crate::drawline::Kind::Label => Shape::Label { at: at(self, &c.at)?, text },
                    crate::drawline::Kind::Path => Shape::Path { steps: c.steps.clone() },
                    // Beside the window, not on it: its own text, so private apps too.
                    crate::drawline::Kind::Card => {
                        let fg = self.fg.as_ref().ok_or("no window in front")?;
                        Shape::Card {
                            at: crate::drawline::Anchor { rect: fg.rect, hwnd: fg.hwnd, win: fg.rect, sel: None },
                            title: text,
                            body: c.body().to_string(),
                        }
                    }
                    crate::drawline::Kind::Ink if c.ink_loop => Shape::InkLoop { at: at(self, &c.at)? },
                    crate::drawline::Kind::Ink => {
                        let mut pts = Vec::new();
                        for &(x, y) in &c.points {
                            pts.push(self.frame_to_screen(x as f64, y as f64).ok_or("no view of the screen")?);
                        }
                        let first = c.points[0];
                        let anchor = self.anchor_for(&Target::Px(first.0, first.1), None)?;
                        Shape::Ink { points: pts, at: anchor }
                    }
                })
            })();
            let outcome = match shape {
                Ok(shape) => {
                    self.put_mark(shape, c.style, c.ttl);
                    "drawn".to_string()
                }
                Err(e) => format!("not drawn: {e}"),
            };
            self.result(&raw, outcome);
            true
        }

        /// Send a mark to the overlay.
        fn put_mark(&mut self, shape: crate::drawline::Shape, style: Option<crate::drawline::Style>, ttl: Option<u32>) {
            let guide = self.mode == Mode::Guide;
            let note = crate::drawline::DrawNote {
                id: crate::drawline::next_id(),
                shape,
                style: crate::drawline::style_for(style, &self.cfg.draw_style, guide),
                ttl,
                guide,
            };
            self.log.record("draw", json!({"turn": self.turn, "id": note.id, "kind": note.shape.kind().word()}));
            self.surface.note(Note::Draw(Box::new(note)));
        }

        /// Frame pixels to screen pixels (no bounds check).
        fn frame_to_screen(&self, fx: f64, fy: f64) -> Option<(f64, f64)> {
            let m = self.mapping.as_ref()?;
            let [rx, ry, rw, rh] = m.region;
            Some((rx + fx * rw / m.frame[0].max(1) as f64, ry + fy * rh / m.frame[1].max(1) as f64))
        }

        fn frame_rect(&self, r: [i64; 4]) -> Option<[f64; 4]> {
            let (x0, y0) = self.frame_to_screen(r[0] as f64, r[1] as f64)?;
            let (x1, y1) = self.frame_to_screen((r[0] + r[2]) as f64, (r[1] + r[3]) as f64)?;
            Some([x0, y0, x1 - x0, y1 - y0])
        }

        /// A screen point in the target window, as an anchor (the smallest
        /// element under it when there is one).
        fn anchor_at_screen(&self, sx: f64, sy: f64) -> Option<crate::drawline::Anchor> {
            let fg = self.fg.as_ref()?;
            let m = self.mapping.as_ref()?;
            let (fx, fy) = observe::screen_to_frame(m, sx, sy)?;
            let el = self
                .table
                .iter()
                .filter(|e| e.w > 0 && e.h > 0 && fx >= e.x && fx < e.x + e.w && fy >= e.y && fy < e.y + e.h)
                .min_by_key(|e| e.w * e.h);
            Some(match el {
                Some(e) => self.anchor_of_element(e, fg)?,
                None => crate::drawline::Anchor::point(sx, sy, fg.hwnd, fg.rect),
            })
        }

        fn anchor_of_element(&self, e: &AxElement, fg: &Foreground) -> Option<crate::drawline::Anchor> {
            let rect = self.frame_rect([e.x, e.y, e.w, e.h])?;
            let id = e.id.clone().unwrap_or_default();
            let name = observe::name_of(e);
            let sel = (!id.is_empty() || !name.is_empty()).then(|| (e.role.clone(), id, name));
            Some(crate::drawline::Anchor { rect, hwnd: fg.hwnd, win: fg.rect, sel })
        }

        /// Where a draw target is on the screen, pinned to the window in front.
        fn anchor_for(&self, t: &crate::drawline::Target, rect: Option<[i64; 4]>) -> Result<crate::drawline::Anchor, String> {
            use crate::drawline::{Anchor, Target};
            let fg = self.fg.as_ref().ok_or("no window in front")?;
            if crate::memory::sensitive(&self.cfg.block_list, &fg.exe, &fg.title) {
                return Err("Updraft does not draw on this window (private app)".into());
            }
            match t {
                Target::El(n) => {
                    let e = self.table.iter().find(|e| e.n == Some(*n)).ok_or_else(|| format!("#{n} is not in this turn's table"))?;
                    if risk::blocked(&self.cfg.block_list, "", &observe::name_of(e)).is_some() {
                        return Err("that element is on the block list".into());
                    }
                    self.anchor_of_element(e, fg).ok_or_else(|| "no view of the screen".into())
                }
                Target::Px(x, y) => {
                    let (sx, sy) = self.frame_to_screen(*x as f64, *y as f64).ok_or("no view of the screen")?;
                    let [wx, wy, ww, wh] = fg.rect;
                    if sx < wx || sy < wy || sx > wx + ww || sy > wy + wh {
                        return Err("point is outside the app".into());
                    }
                    if let Some(r) = rect {
                        let rr = self.frame_rect(r).ok_or("no view of the screen")?;
                        return Ok(Anchor { rect: rr, hwnd: fg.hwnd, win: fg.rect, sel: None });
                    }
                    Ok(self.anchor_at_screen(sx, sy).unwrap_or_else(|| Anchor::point(sx, sy, fg.hwnd, fg.rect)))
                }
                Target::Desc(_) | Target::Ref(_) => Err("@ targets are for Live; use #N or x y".into()),
            }
        }

        fn element_of(&self, c: &Command) -> Option<AxElement> {
            c.args
                .get("element")
                .and_then(|v| serde_json::from_value::<AxElement>(v.clone()).ok())
        }

        fn screen_point(&self, fx: i64, fy: i64) -> Option<(f64, f64)> {
            self.mapping.as_ref()?.to_global(fx, fy).ok()
        }

        /// What the line acts on, read for the risk checks.
        fn target_of(&self, c: &Command) -> Option<risk::Target> {
            match risk_at(c) {
                RiskAt::None => None,
                RiskAt::Point(x, y) => {
                    let (sx, sy) = self.screen_point(x, y)?;
                    self.probe.at(sx, sy)
                }
                RiskAt::Focused => self.probe.focused(),
                RiskAt::Element => self.element_of(c).map(|e| risk::Target {
                    name: observe::name_of(&e),
                    automation_id: e.id.clone().unwrap_or_default(),
                    role: e.role.clone(),
                    dialog: e.dialog.clone().unwrap_or_default(),
                    password: false,
                }),
            }
        }

        /// The risk floor's reason to ask, if any.
        fn floor(&self, c: &Command) -> Option<String> {
            // The model's own words for the target count first: a click on
            // @"Pay button" asks even when the element has no readable name.
            if let Some(r) = risk::described_risk(c.source.as_deref().unwrap_or(&c.raw)) {
                return Some(r);
            }
            // Nothing readable at the target: a pixel click on unknown UI runs.
            risk::floor(&self.target_of(c)?, &self.cfg.extra_risky_words)
        }

        /// One parsed line: show it, check it, run it.
        pub fn handle(&mut self, p: Parsed) {
            self.cur = None;
            self.cur_sig = None;
            let c = match p {
                Parsed::Rejected(r) => {
                    self.surface.note(Note::Line(r.raw.clone()));
                    self.result(&r.raw, format!("rejected: {}", r.reason));
                    return;
                }
                Parsed::Command(c) => c,
            };
            if !self.guards.once(self.turn, c.index) {
                return;
            }
            self.commands += 1;
            let raw = c.raw.clone();
            let sel = self
                .element_of(&c)
                .filter(|e| e.id.as_deref() != Some(DESKTOP_ICON))
                .and_then(|e| crate::memory::selector(&e.role, e.id.as_deref().unwrap_or(""), &observe::name_of(&e)));
            self.cur = Some((c.as_written().to_string(), sel));
            self.surface.note(Note::Line(c.as_written().to_string()));
            if self.skipped(&raw) {
                return;
            }
            self.log.record(
                "line",
                json!({"turn": self.turn, "line": c.as_written(), "verb": c.verb}),
            );
            let text = c.args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            match c.verb.as_str() {
                "say" => {
                    self.surface.note(Note::Say(text));
                    self.result(&raw, "shown".into());
                    return;
                }
                "done" => {
                    // Never done without a passing check (or saying it could not be done).
                    if self.mode == Mode::Drive
                        && let Err(why) = self.planner.done_ok(&text)
                    {
                        self.result(&raw, format!("refused: {why}"));
                        return;
                    }
                    self.surface.note(Note::Done(text.clone()));
                    self.result(&raw, "task ended".into());
                    self.finished = Some(Outcome::Done(if text.is_empty() { "finished".into() } else { text }));
                    return;
                }
                "wait" => {
                    let ms = c.int("ms").clamp(0, 10_000) as u64;
                    if self.mode == Mode::Drive {
                        let end = Instant::now() + Duration::from_millis(ms);
                        while Instant::now() < end {
                            if let Some(o) = self.stop_check() {
                                self.finished = Some(o);
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                    self.result(&raw, "waited".into());
                    return;
                }
                "el_point" | "point_at" => {
                    // `point` is a step badge with the next number.
                    let label = c.args.get("label").and_then(Value::as_str).unwrap_or("").to_string();
                    let target = if c.verb == "el_point" {
                        crate::drawline::Target::El(c.int("el").max(0) as u32)
                    } else {
                        crate::drawline::Target::Px(c.int("x"), c.int("y"))
                    };
                    let outcome = match self.anchor_for(&target, None) {
                        Ok(at) => {
                            let shape = crate::drawline::Shape::Step { at, n: 0, label };
                            self.put_mark(shape, None, None);
                            "marked".to_string()
                        }
                        Err(e) => format!("not drawn: {e}"),
                    };
                    self.result(&raw, outcome);
                    return;
                }
                v if !acts(v) => {
                    self.result(&raw, format!("{v} is not available in Updraft; ignored"));
                    return;
                }
                _ => {}
            }
            // Never the same failing action again: same element (or the same
            // line on the same window) as one that already failed.
            let sel_s = self.cur.as_ref().and_then(|(_, s)| s.as_ref()).map(|v| v.to_string());
            let win_t = self.fg.as_ref().map(|f| f.title.clone()).unwrap_or_default();
            let sig = crate::brain::plan::signature(c.as_written(), sel_s.as_deref(), &win_t);
            if self.mode == Mode::Drive && self.planner.failed_before(&sig) {
                self.verdict(&raw, "deny", "this exact action already failed");
                self.result(
                    &raw,
                    "refused: this exact action already failed (same element); try a different way, re-plan, \
                     or stop with done \"...\" saying what did not work"
                        .into(),
                );
                return;
            }
            self.cur_sig = Some(sig);
            // From here on the line acts on the PC. Updraft's pointer goes to
            // the target first, even when the line is then refused, so the
            // user sees where it was about to act.
            let ring = match ring_at(&c) {
                Some(RingAt::Point(x, y)) => self.screen_point(x, y),
                Some(RingAt::Element) => self
                    .element_of(&c)
                    .and_then(|e| self.mapping.as_ref().and_then(|m| observe::element_center(m, &e))),
                None => None,
            };
            if let Some((x, y)) = ring {
                self.surface.note(Note::Ring { x, y });
            }
            if self.mode == Mode::Guide {
                self.verdict(&raw, "skip", "Guide mode never acts");
                self.result(&raw, "not run: Guide mode never acts; use point #N \"step\"".into());
                return;
            }
            if let Some(lock) = crate::guards::test_lock() {
                let ok = if c.verb == "open" {
                    crate::guards::lock_allows_open(lock, &text)
                } else {
                    self.fg
                        .as_ref()
                        .is_some_and(|f| !f.is_desktop() && crate::guards::lock_allows_window(lock, f.exe_name()))
                };
                if !ok {
                    let why = format!("test lock: only {lock} may be used");
                    self.verdict(&raw, "deny", &why);
                    self.result(&raw, format!("refused: {why}"));
                    return;
                }
            }
            let gc = gate_command(&c);
            if matches!(c.verb.as_str(), "click" | "double" | "el_press" | "press")
                && let Some(reason) = self.save_answer_refusal(&c)
            {
                self.verdict(&raw, "deny", &reason);
                self.result(&raw, format!("refused: {reason}"));
                return;
            }
            let ask: Option<String> = match verdict(&self.rules, &c, &text, || self.floor(&c)) {
                Verdict::Deny(reason) => {
                    self.verdict(&raw, "deny", &reason);
                    self.result(&raw, format!("refused by the safety gate: {reason}"));
                    return;
                }
                Verdict::Ask(r) => Some(r),
                Verdict::Allow => None,
            };
            if self.mode == Mode::Drive
                && let Some(o) = self.wait_paused()
            {
                self.finished = Some(o);
                return;
            }
            if self.mode == Mode::Drive && c.verb != "open" {
                if let Err(why) = self.still_in_front() {
                    self.verdict(&raw, "stop", &why);
                    self.result(&raw, why);
                    return;
                }
            }
            if let Some(why) = self.guards.line(&raw, self.turn) {
                self.verdict(&raw, "stop", &why);
                self.finished = Some(Outcome::Stuck(why));
                return;
            }
            match &ask {
                Some(r) => self.verdict(&raw, "confirm", r),
                None => self.verdict(&raw, "allow", ""),
            }
            if self.mode == Mode::DryRun {
                let planned = match (&self.mapping, input_line(&c)) {
                    (Some(m), Some(l)) => plan::plan(&l, m)
                        .map(|ev| ev.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
                        .unwrap_or_else(|e| e),
                    _ => c.verb.clone(),
                };
                let what = match &ask {
                    Some(r) => format!("dry-run: would ask first ({r}); planned {planned}"),
                    None => format!("dry-run: not run; planned {planned}"),
                };
                self.result(&raw, what);
                return;
            }
            if let Some(reason) = &ask {
                // Decision 2 (21 Dec 2026): in Drive, a send/delete/pay/empty
                // click gets a brief spotlight on its target while the pill asks.
                let spot = self.mode == Mode::Drive && crate::drawline::risky_for_spotlight(&raw, reason);
                if spot {
                    let at = match self.element_of(&c) {
                        Some(e) => self.anchor_for(&crate::drawline::Target::El(e.n.unwrap_or(0)), None).ok(),
                        None => ring.and_then(|(x, y)| self.anchor_at_screen(x, y)),
                    };
                    if let Some(at) = at {
                        let shape = crate::drawline::Shape::Spotlight { at, title: String::new(), body: String::new(), dim: 0.40 };
                        self.put_mark(shape, Some(crate::drawline::Style::Clean), Some(self.cfg.confirm_seconds as u32 + 2));
                    }
                }
                let yes = self.surface.confirm(c.as_written(), reason, self.cfg.confirm_seconds);
                if spot {
                    self.surface.note(Note::Clear(crate::drawline::Clear::Kind(crate::drawline::Kind::Spotlight)));
                }
                self.log.record(
                    "confirm",
                    json!({"turn": self.turn, "line": raw, "reason": reason, "yes": yes}),
                );
                if !yes {
                    self.result(&raw, format!("not run: the user said no or did not answer ({reason})"));
                    return;
                }
            }
            if let Some((x, y)) = ring {
                // Again after the pill: the glide restarts from where it is.
                self.surface.note(Note::Ring { x, y });
                std::thread::sleep(Duration::from_millis(self.cfg.ring_ms));
            }
            if let Some(o) = self.stop_check() {
                self.finished = Some(o);
                return;
            }
            self.surface.note(Note::Acting(true));
            let outcome = self.exec(&c, &gc, &text);
            self.surface.note(Note::Acting(false));
            self.acted = true;
            self.planner.acted();
            if let Some(e) = self.element_of(&c) {
                self.last_el = Some(format!("{} {:?}", e.role, observe::name_of(&e)));
            }
            self.result(&raw, outcome);
        }

        fn post(&mut self, events: &[plan::PlannedEvent]) -> Result<&'static str, String> {
            let target = self.fg.as_ref().and_then(|f| f.binding);
            let r = self.input.post(events, WireMode::Drive, target);
            if r.is_err() {
                let _ = self.input.let_go();
            }
            r
        }

        /// Run planned events with Updraft's own pointer only (see `act`):
        /// posted messages to the target window for keys, typing, clicks and
        /// the wheel. The real mouse and keyboard only with `use_my_mouse`.
        fn post_quietly(&mut self, events: &[plan::PlannedEvent]) -> Result<String, String> {
            let target = self.fg.as_ref().and_then(|f| f.binding).ok_or("no target window")?;
            match act::kind(events) {
                act::Kind::Nothing => Ok("nothing to do".into()),
                act::Kind::Chord if self.use_my_mouse => self
                    .post(events)
                    .map(|_| "keyboard shortcut with your keyboard (allowed in the tray)".into()),
                act::Kind::Chord => self.chord_quietly(events).ok_or_else(|| act::CANT_CHORD.to_string()),
                act::Kind::Keys => {
                    let batches = act::one_by_one(events);
                    let n = batches.len();
                    for (i, b) in batches.iter().enumerate() {
                        if let Some(o) = self.stop_check() {
                            self.finished = Some(o);
                            return Err(format!("stopped after {i} of {n}"));
                        }
                        self.input.post(b, WireMode::Background, Some(target))?;
                        if i + 1 < n {
                            std::thread::sleep(Duration::from_millis(act::CHAR_PAUSE_MS));
                        }
                    }
                    Ok("posted keys".into())
                }
                act::Kind::Mouse { x, y } => {
                    if !self.use_my_mouse && x.is_finite() && winsys::pid_at(x, y).is_some_and(|p| p != target.pid && p != std::process::id()) {
                        return Err(act::CANT_COVERED.into());
                    }
                    let class = if x.is_finite() { winsys::class_at(x, y) } else { None };
                    let posted = match &class {
                        Some(c) if !act::ignores_posted(c) => self
                            .input
                            .post(events, WireMode::Background, Some(target))
                            .map(|via| format!("{via}: posted to the {c} window")),
                        Some(c) => Err(format!("the {c} window ignores posted clicks")),
                        None => Err("no window at that point".into()),
                    };
                    match posted {
                        Ok(v) => Ok(v),
                        Err(_) if self.use_my_mouse => self.borrow_pointer(events),
                        Err(why) => Err(format!("{} ({why})", act::CANT_MOUSE)),
                    }
                }
            }
        }

        /// The real pointer for one line: only while the user leaves the
        /// mouse alone; put back where it was straight after.
        fn borrow_pointer(&mut self, events: &[plan::PlannedEvent]) -> Result<String, String> {
            let start = Instant::now();
            let mut samples: Vec<(u64, u64)> = Vec::new();
            loop {
                let t = start.elapsed().as_millis() as u64;
                samples.push((t, freefall_windows::win::monitor::user_input_count()));
                if act::quiet(&samples) {
                    break;
                }
                if t > act::QUIET_WAIT_MS {
                    return Err("you are using the mouse; Updraft did not take the pointer".into());
                }
                if let Some(o) = self.stop_check() {
                    self.finished = Some(o);
                    return Err("stopped".into());
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            let home = winsys::cursor_pos();
            let r = self.post(events);
            if let Some((x, y)) = home {
                // Tagged like every Updraft event: takeover detection ignores it.
                let _ = self
                    .input
                    .post(&[plan::PlannedEvent::MouseMove { x, y }], WireMode::Drive, None);
            }
            r.map(|via| format!("{via}: pointer borrowed and put back"))
        }

        /// Run one approved line in Drive mode; the text says what happened.
        /// Own-pointer mode: some apps (Store apps such as Calculator)
        /// activate themselves when a UI Automation button is pressed. When
        /// the user had another window in front, it is given straight back.
        fn exec(&mut self, c: &Command, gc: &freefall_gate::Command, text: &str) -> String {
            let pid = self.fg.as_ref().map(|f| f.pid).unwrap_or(0);
            if !self.own_pointer() || c.verb == "open" {
                return self.exec_line(c, gc, text);
            }
            // The window the user has in front (or had, if the app took it
            // after the last line).
            let behind = match winsys::foreground() {
                Some(f) if f.pid == pid => self.give_back_front(pid),
                Some(f) if !f.is_own() => {
                    self.user_front = Some(f.hwnd);
                    true
                }
                _ => false,
            };
            let out = self.exec_line(c, gc, text);
            if !behind {
                return out;
            }
            // Activation comes a moment after the press.
            for _ in 0..3 {
                if self.give_back_front(pid) {
                    return format!("{out} (the app came to the front by itself; your window was put back)");
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            out
        }

        /// The target app took the foreground from the user's window: give it back.
        fn give_back_front(&mut self, pid: u32) -> bool {
            let Some(user) = self.user_front else {
                return false;
            };
            if !winsys::foreground().is_some_and(|f| f.pid == pid) {
                return false;
            }
            let ok = winsys::give_back(user);
            self.log.record("gave_back", json!({"turn": self.turn, "window": user, "ok": ok}));
            ok
        }

        fn exec_line(&mut self, c: &Command, gc: &freefall_gate::Command, text: &str) -> String {
            let target = self.fg.as_ref().and_then(|f| f.binding);
            let out: Result<String, String> = match c.verb.as_str() {
                "open" => winsys::shell_open(text).map(|_| "opened".to_string()),
                "el_press" | "el_focus"
                    if self
                        .element_of(c)
                        .is_some_and(|e| e.id.as_deref() == Some(DESKTOP_ICON)) =>
                {
                    let name = self.element_of(c).and_then(|e| e.title).unwrap_or_default();
                    if c.verb == "el_press" {
                        crate::desktop::open(&name)
                    } else {
                        crate::desktop::select(&name)
                    }
                }
                "el_press" | "el_type" | "el_focus" => {
                    let (Some(t), Some(e)) = (target, self.element_of(c)) else {
                        return "failed: no element table this turn".into();
                    };
                    let action = match c.verb.as_str() {
                        "el_press" => AxAction::Press,
                        "el_focus" => AxAction::Focus,
                        _ => AxAction::Insert(text.to_string()),
                    };
                    match self.obs.ax.act(t, &e, &action) {
                        Ok(via) => Ok(format!("ok ({via})")),
                        Err(err) if err.contains("password") || err.contains("read-only") => Err(err),
                        Err(err) if err.contains("background_focus") && matches!(action, AxAction::Focus) => {
                            Err(act::CANT_FOCUS.into())
                        }
                        Err(err) => {
                            // A busy page refused the element: a pixel click at its centre.
                            let Some(m) = self.mapping else {
                                return format!("failed: {err}");
                            };
                            let (cx, cy) = (e.x + e.w / 2, e.y + e.h / 2);
                            let mut events = match plan::plan(
                                &freefall_client_core::lines::Line::Click {
                                    x: cx,
                                    y: cy,
                                    button: freefall_client_core::lines::Button::Left,
                                    count: 1,
                                },
                                &m,
                            ) {
                                Ok(ev) => ev,
                                Err(e2) => return format!("failed: {err}; {e2}"),
                            };
                            if let AxAction::Insert(t) = &action {
                                events.push(plan::PlannedEvent::Unicode { text: t.clone() });
                            }
                            self.post_quietly(&events)
                                .map(|via| format!("ok (pixel fallback after \"{err}\", {via})"))
                        }
                    }
                }
                _ => match (input_line(c), self.mapping) {
                    (Some(freefall_client_core::lines::Line::Click { x, y, button: freefall_client_core::lines::Button::Left, count }), Some(_))
                        if self.fg.as_ref().is_some_and(|f| f.is_desktop()) =>
                    {
                        self.desktop_click(x, y, count)
                    }
                    (Some(line), Some(m)) => {
                        // A plain click on a button: its UIA pattern, no pointer.
                        let pressed = match (&line, target) {
                            (
                                freefall_client_core::lines::Line::Click {
                                    x,
                                    y,
                                    button: freefall_client_core::lines::Button::Left,
                                    count: 1,
                                },
                                Some(t),
                            ) => act::element_at(&self.table, *x, *y).cloned().and_then(|e| {
                                self.obs
                                    .ax
                                    .act(t, &e, &AxAction::Press)
                                    .ok()
                                    .map(|via| format!("ok ({via} on \"{}\"; the mouse did not move)", observe::name_of(&e)))
                            }),
                            _ => None,
                        };
                        match pressed {
                            Some(ok) => Ok(ok),
                            None => match plan::plan(&line, &m) {
                                Ok(events) => self.post_quietly(&events).map(|v| format!("ok ({v})")),
                                Err(e) => Err(e),
                            },
                        }
                    }
                    _ => Err("cannot run this line".into()),
                },
            };
            if out.is_ok() {
                self.rules.note_ran(gc);
            }
            match out {
                Ok(s) => s,
                Err(e) => format!("failed: {}", short(&e)),
            }
        }

        /// The desktop's icons as an element table (frame pixels), never the
        /// block-listed ones. `click #N` on one opens it; `el_focus` selects.
        fn desktop_table(&self, m: &Mapping) -> Vec<AxElement> {
            let Ok((icons, _)) = crate::desktop::icons() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for i in icons {
                if risk::blocked(&self.cfg.block_list, "", &i.name).is_some() {
                    continue;
                }
                let [x, y, w, h] = i.rect;
                let (Some((fx, fy)), Some((fx2, fy2))) = (
                    observe::screen_to_frame(m, x, y),
                    observe::screen_to_frame(m, (x + w - 1.0).max(x), (y + h - 1.0).max(y)),
                ) else {
                    continue;
                };
                out.push(AxElement {
                    n: Some(out.len() as u32 + 1),
                    role: "listitem".into(),
                    title: Some(i.name),
                    id: Some(DESKTOP_ICON.into()),
                    x: fx,
                    y: fy,
                    w: (fx2 - fx).max(1),
                    h: (fy2 - fy).max(1),
                    ..Default::default()
                });
                if out.len() >= self.cfg.max_elements {
                    break;
                }
            }
            out
        }

        /// A click on the desktop: the icon under it, opened (double-click)
        /// or selected (single click) through the shell. Never the mouse.
        fn desktop_click(&mut self, fx: i64, fy: i64, count: u32) -> Result<String, String> {
            let (sx, sy) = self.screen_point(fx, fy).ok_or("that point is off the screen")?;
            let (icons, _) = crate::desktop::icons()?;
            let hit = icons
                .iter()
                .find(|i| sx >= i.rect[0] && sx < i.rect[0] + i.rect[2] && sy >= i.rect[1] && sy < i.rect[1] + i.rect[3])
                .ok_or_else(|| {
                    format!(
                        "no desktop icon there; use sys open_icon \"name\" (icons: {})",
                        icons.iter().take(12).map(|i| i.name.as_str()).collect::<Vec<_>>().join(", ")
                    )
                })?;
            if let Some(p) = risk::blocked(&self.cfg.block_list, "", &hit.name) {
                return Err(format!("{:?} is on the block-list (\"{p}\")", hit.name));
            }
            if count >= 2 {
                crate::desktop::open(&hit.name)
            } else {
                crate::desktop::select(&hit.name)
            }
        }

        /// Ctrl shortcuts without the keyboard: the app's own menu item or
        /// button (UIA), else the message a classic edit control takes.
        fn chord_quietly(&mut self, events: &[plan::PlannedEvent]) -> Option<String> {
            let keys: Vec<String> = events
                .iter()
                .filter_map(|e| match e {
                    plan::PlannedEvent::KeyDown { key } => Some(key.to_string()),
                    _ => None,
                })
                .collect();
            let chord = system::Chord::from_keys(&keys)?;
            let fg = self.fg.clone()?;
            let names = chord.command_names();
            if let Some(t) = fg.binding
                && let Some(e) = self
                    .table
                    .iter()
                    .find(|e| {
                        let n = system::command_name(&observe::name_of(e));
                        names.contains(&n.as_str())
                            && matches!(e.role.as_str(), "button" | "menuitem" | "menu item" | "MenuItem" | "Button")
                    })
                    .cloned()
                && let Ok(via) = self.obs.ax.act(t, &e, &AxAction::Press)
            {
                return Some(format!("{via} on \"{}\" instead of the shortcut; no keyboard", observe::name_of(&e)));
            }
            system::win::edit_command(fg.hwnd, chord)
        }

        /// A system line (`sys ...`, or a Win shortcut / shell: folder read
        /// as one): the same order as every line (guards, pointer, Guide,
        /// Dry-run, confirm), then a fixed Windows call. Needs no view.
        pub fn sys_line(&mut self, parsed: Result<Sys, String>, raw: &str) {
            self.commands += 1;
            self.cur = None;
            let mut sys = match parsed {
                Ok(s) => s,
                Err(e) => {
                    self.surface.note(Note::Line(raw.to_string()));
                    self.result(raw, format!("rejected: {e}"));
                    return;
                }
            };
            let what = sys.describe();
            self.surface.note(Note::Line(what.clone()));
            if self.skipped(raw) {
                return;
            }
            // Under the test lock only window actions, on the locked app (vetted below).
            if let Some(lock) = crate::guards::test_lock()
                && !matches!(
                    sys,
                    Sys::Switch(_) | Sys::Close(_) | Sys::Minimize(_) | Sys::Maximize(_) | Sys::Restore(_)
                )
            {
                let why = format!("test lock: only {lock} may be used");
                self.verdict(raw, "deny", &why);
                self.result(raw, format!("refused: {why}"));
                return;
            }
            self.log.record("line", json!({"turn": self.turn, "line": raw, "verb": "sys"}));
            // The window it works on, and where the pointer goes.
            let win = match self.sys_window(&sys) {
                Ok(w) => w,
                Err(e) => {
                    self.verdict(raw, "deny", &e);
                    self.result(raw, format!("refused: {e}"));
                    return;
                }
            };
            let mut icon_at = None;
            let mut by_name: Option<String> = None;
            if let Sys::OpenIcon(name) = &sys {
                match crate::desktop::icons() {
                    Ok((icons, _)) => match crate::desktop::pick(&icons, name) {
                        Some(i) => {
                            if let Some(p) = risk::blocked(&self.cfg.block_list, "", &i.name) {
                                let why = format!("{:?} is on the block-list (\"{p}\")", i.name);
                                self.verdict(raw, "deny", &why);
                                self.result(raw, format!("refused: {why}"));
                                return;
                            }
                            icon_at = Some((i.rect[0] + i.rect[2] / 2.0, i.rect[1] + i.rect[3] / 3.0));
                        }
                        // Not an icon by that name (often misheard): the
                        // folder or document of the closest name, by the shell.
                        None => match crate::findfile::find(name, &self.cfg.block_list) {
                            Ok(_) => by_name = Some(name.clone()),
                            Err(e) => {
                                self.result(raw, format!("failed: no desktop icon named {name:?}; {e}"));
                                return;
                            }
                        },
                    },
                    Err(e) => {
                        self.result(raw, format!("failed: the desktop icons could not be read ({e})"));
                        return;
                    }
                }
            }
            if let Some(n) = by_name {
                sys = Sys::OpenNamed(n);
            }
            let at = icon_at.or_else(|| sys_point(&sys, win.as_ref()));
            if let Some((x, y)) = at {
                self.surface.note(Note::Ring { x, y });
            }
            if self.mode == Mode::Guide {
                self.verdict(raw, "skip", "Guide mode never acts");
                self.result(raw, "not run: Guide mode never acts; use point #N \"step\"".into());
                return;
            }
            let ask: Option<String> = match &sys {
                Sys::EmptyRecycleBin => match system::win::recycle_info() {
                    Some((0, _)) => {
                        self.verdict(raw, "allow", "");
                        self.result(raw, "ok: the Recycle Bin is already empty; nothing was deleted".into());
                        return;
                    }
                    Some((n, b)) => Some(system::empty_question(n, b)),
                    None => Some("empty the Recycle Bin: everything in it is deleted for good; this cannot be undone".into()),
                },
                _ => None,
            };
            if let Some(why) = self.guards.line(raw, self.turn) {
                self.verdict(raw, "stop", &why);
                self.finished = Some(Outcome::Stuck(why));
                return;
            }
            match &ask {
                Some(r) => self.verdict(raw, "confirm", r),
                None => self.verdict(raw, "allow", ""),
            }
            if self.mode == Mode::DryRun {
                let r = match &ask {
                    Some(r) => format!("dry-run: would ask first ({r}), then: {what}"),
                    None => format!("dry-run: not run; would: {what}"),
                };
                self.result(raw, r);
                return;
            }
            if let Some(o) = self.wait_paused() {
                self.finished = Some(o);
                return;
            }
            if let Some(reason) = &ask {
                let yes = self.surface.confirm(&what, reason, self.cfg.confirm_seconds);
                self.log.record(
                    "confirm",
                    json!({"turn": self.turn, "line": raw, "reason": reason, "yes": yes}),
                );
                if !yes {
                    self.result(raw, format!("not run: the user said no or did not answer ({reason})"));
                    return;
                }
            }
            if at.is_some() {
                std::thread::sleep(Duration::from_millis(self.cfg.ring_ms));
            }
            if let Some(o) = self.stop_check() {
                self.finished = Some(o);
                return;
            }
            self.surface.note(Note::Acting(true));
            let out = self.sys_exec(&sys, win.as_ref());
            self.surface.note(Note::Acting(false));
            self.acted = true;
            self.planner.acted();
            let text = match out {
                Ok(s) => s,
                Err(e) => format!("failed: {}", short(&e)),
            };
            self.result(raw, text);
        }

        /// The window a system line works on: one it names (never Updraft's
        /// own, never on the block-list or elevated), else this task's.
        fn sys_window(&mut self, sys: &Sys) -> Result<Option<Foreground>, String> {
            let named = match sys {
                Sys::Switch(n) => Some(n.clone()),
                _ => sys.window().cloned().flatten(),
            };
            let needs = matches!(
                sys,
                Sys::Switch(_) | Sys::Close(_) | Sys::Minimize(_) | Sys::Maximize(_) | Sys::Restore(_)
            );
            if !needs {
                return Ok(None);
            }
            let fg = match &named {
                Some(n) => {
                    let prefer = match sys {
                        Sys::Restore(_) => Some(true),
                        Sys::Minimize(_) | Sys::Maximize(_) => Some(false),
                        _ => None,
                    };
                    winsys::window_named(n, prefer)
                        .map(|(f, _)| f)
                        .ok_or_else(|| format!("no open window matches {n:?}"))?
                }
                None => self
                    .fg
                    .clone()
                    .filter(|f| winsys::target_window(f.hwnd, f.pid).is_some() || matches!(sys, Sys::Restore(_)))
                    .or_else(winsys::user_window)
                    .ok_or("no window to work on")?,
            };
            if fg.is_own() {
                return Err("that is Updraft's own window".into());
            }
            if fg.is_desktop() || winsys::is_taskbar(fg.hwnd) {
                return Err("that is the desktop or the taskbar, not an app window".into());
            }
            self.vet(fg, None).map(Some).map_err(|o| o.text())
        }

        /// Ask the window to close (`WM_CLOSE`, never a key or a click), then
        /// watch it for `CLOSE_WATCH_MS`. Gone: done. The app asks (its own
        /// "Save changes?" prompt or another question): Updraft stops the
        /// task and leaves the choice to the user; it never answers it.
        fn close_watched(&mut self, f: &Foreground) -> Result<String, String> {
            use system::{AfterClose, CloseSeen, NewWindow};
            let before: std::collections::HashSet<isize> =
                system::win::pid_windows(f.pid).into_iter().map(|w| w.hwnd).collect();
            system::win::close(f.hwnd)?;
            let start = Instant::now();
            let mut uia_at = Duration::from_millis(500);
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let wins = system::win::pid_windows(f.pid);
                let alive = wins.iter().any(|w| w.hwnd == f.hwnd);
                let mut a = AfterClose {
                    target_alive: alive,
                    target_enabled: alive && system::win::enabled(f.hwnd),
                    new_windows: wins
                        .iter()
                        .filter(|w| !before.contains(&w.hwnd))
                        .map(|w| NewWindow {
                            class: w.class.clone(),
                            owned_by_target: w.owner == f.hwnd,
                            buttons: system::win::child_buttons(w.hwnd),
                        })
                        .collect(),
                    buttons: Vec::new(),
                };
                let elapsed = start.elapsed();
                if alive && elapsed >= uia_at {
                    a.buttons = self.uia_buttons(f);
                    uia_at += Duration::from_millis(500);
                }
                match system::close_seen(&a) {
                    CloseSeen::Closed => {
                        return Ok(format!("ok: the window closed after {} ms", elapsed.as_millis()));
                    }
                    CloseSeen::AppAsks => {
                        let app = system::app_name(&f.exe, &f.title);
                        let pill = system::asks_to_save(&app);
                        self.save_prompt = Some((f.pid, Instant::now()));
                        self.log.record(
                            "close",
                            json!({"turn": self.turn, "app": app, "seen": format!("{a:?}"), "ms": elapsed.as_millis()}),
                        );
                        self.surface.note(Note::Step(pill.clone()));
                        self.surface.note(Note::Warning(pill.clone()));
                        self.finished = Some(Outcome::Stopped(pill));
                        return Err(format!(
                            "{app} asks to save changes. That choice is the user's: Updraft never presses Save, Don't Save or Discard. The close is not done; the task stops here"
                        ));
                    }
                    CloseSeen::StillOpen => {}
                }
                if elapsed >= Duration::from_millis(system::CLOSE_WATCH_MS) {
                    break;
                }
                if let Some(o) = self.stop_check() {
                    self.finished = Some(o);
                    return Err("stopped while watching the window close".into());
                }
            }
            Err(format!(
                "the window is still open after {:.1} s and nothing asked; it may need its own Close or Exit",
                system::CLOSE_WATCH_MS as f64 / 1000.0
            ))
        }

        /// Button names in the app's own windows, through UI Automation
        /// (in-window prompts such as Windows 11 Notepad's). Read only.
        fn uia_buttons(&mut self, f: &Foreground) -> Vec<String> {
            let Some(b) = f.binding else {
                return Vec::new();
            };
            let r = winsys::window_of(f.hwnd).map(|w| w.rect).unwrap_or(f.rect);
            let frame = [r[2].max(1.0) as u32, r[3].max(1.0) as u32];
            self.obs
                .poll_table(b, r, frame, 150)
                .iter()
                .filter(|e| e.role == "button")
                .map(observe::name_of)
                .collect()
        }

        /// A press on an answer of the app's own save prompt: refused, the
        /// user decides. Recognised by the button name (Don't Save, Discard)
        /// anywhere, or Save / Cancel while Updraft saw this app ask.
        fn save_answer_refusal(&self, c: &Command) -> Option<String> {
            let t = self.target_of(c)?;
            let pid = self.fg.as_ref().map(|f| f.pid);
            let asked = self
                .save_prompt
                .is_some_and(|(p, at)| Some(p) == pid && at.elapsed() < Duration::from_secs(600));
            let dialog_says_save = {
                let d = t.dialog.to_lowercase();
                d.contains("save") && (d.contains("change") || d.contains("want to"))
            };
            let hit = system::is_discard_answer(&t.name)
                || (system::is_save_answer(&t.name) && (asked || dialog_says_save));
            hit.then(|| {
                format!(
                    "\"{}\" answers the app's own save prompt; only the user chooses Save, Don't Save or Discard",
                    t.name
                )
            })
        }

        fn sys_exec(&mut self, sys: &Sys, win: Option<&Foreground>) -> Result<String, String> {
            use system::win as w;
            let hwnd = win.map(|f| f.hwnd).unwrap_or(0);
            let r = match sys {
                Sys::ShowDesktop => {
                    let r = w::show_desktop();
                    // From now on the task works on the desktop.
                    if r.is_ok() {
                        std::thread::sleep(Duration::from_millis(400));
                        self.fg = winsys::window_of(winsys::shell_window());
                    }
                    r
                }
                Sys::RestoreWindows => {
                    let r = w::restore_windows();
                    if r.is_ok() {
                        std::thread::sleep(Duration::from_millis(400));
                        self.fg = winsys::user_window();
                    }
                    r
                }
                Sys::OpenFolder(f) => w::open_folder(*f),
                Sys::EmptyRecycleBin => w::empty_recycle_bin(),
                Sys::Switch(_) => {
                    if winsys::bring_to_front(hwnd) {
                        self.fg = win.cloned();
                        self.user_front = None;
                        Ok("ok (switched; the window is in front)".into())
                    } else {
                        Err("Windows did not bring it to the front".into())
                    }
                }
                Sys::Close(_) => match win {
                    Some(f) => self.close_watched(f),
                    None => Err("no window to close".into()),
                },
                Sys::Minimize(_) => w::show(hwnd, "minimize"),
                Sys::Maximize(_) => w::show(hwnd, "maximize"),
                Sys::Restore(_) => w::show(hwnd, "restore"),
                Sys::App(c) => w::app_command(*c),
                Sys::Settings(u) => w::settings(u),
                Sys::OpenIcon(n) => crate::desktop::open(n),
                Sys::OpenNamed(n) => crate::findfile::open(n, &self.cfg.block_list),
                Sys::StartMenu => w::start_menu(),
            };
            if r.is_ok() {
                self.log.record("system", json!({"turn": self.turn, "action": sys.describe()}));
            }
            r
        }

        /// Let go of every key and button the agent holds (stop, takeover, end).
        pub fn release(&mut self) {
            let _ = self.input.let_go();
        }
    }
}
