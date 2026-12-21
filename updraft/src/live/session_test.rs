//! A whole Live session against the fake backend: scripted voice goes in as
//! 16 kHz PCM through the same `send_audio` path the mic uses, the fake
//! "hears" each utterance and makes the scripted function calls, the agent
//! dedupes and queues them, and a gated executor turns them into Updraft
//! lines: the Live resolver, the line parser, the same `task::verdict` the
//! Runner uses (gate + risk floor) and a confirm that is never a "yes" (no
//! pill in a test), in Dry-run. No screen, no network, no key.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_lines::{Parsed, parse_line};
use serde_json::{Value, json};

use super::agent::{Agent, Exec, Flags, LiveUi, UiNote, worker};
use super::audio::{scripted_utterance, to_bytes};
use super::fake::{FakeBackend, notepad_script};
use super::resolve::{describe, el, match_ax};
use super::tools::{DrawOp, Found, Refs, draw_line, resolve_line};
use super::{IN_RATE, LiveBackend};
use crate::log::Log;
use crate::task::{RiskAt, Verdict, risk_at, verdict};
use freefall_client_core::protocol::AxElement;

const FRAME: [u32; 2] = [1280, 720];

fn notepad() -> Vec<AxElement> {
    let mut v = vec![
        el(1, "menuitem", "File", [10, 30, 40, 20]),
        el(2, "menuitem", "Edit", [55, 30, 40, 20]),
        el(3, "field", "Text editor", [0, 60, 1280, 640]),
        el(4, "button", "Close", [1230, 0, 50, 28]),
    ];
    v[2].value = Some(String::new());
    v
}

/// The executor: what `RunnerExec` does, on a fixed table and without input.
struct Gated {
    table: Vec<AxElement>,
    refs: Refs,
    rules: freefall_gate::Rules,
    lines: Arc<Mutex<Vec<(String, String)>>>,
    turn: u32,
}

impl Gated {
    fn locate(table: &[AxElement], d: &str) -> Option<Found> {
        match_ax(d, table, 0.5).map(|(e, _)| Found {
            x: e.x + e.w / 2,
            y: e.y + e.h / 2,
            label: describe(e),
            via: "uia".into(),
            n: e.n,
            rect: Some([e.x, e.y, e.w, e.h]),
        })
    }

    /// One resolved line through the parser and the shared verdict.
    fn run(&mut self, line: &str) -> (bool, bool, String) {
        self.turn += 1;
        // Draw lines are the Runner's own (never acting): parsed, not gated.
        if let Some(d) = crate::drawline::parse(line) {
            let ok = d.is_ok();
            self.lines.lock().unwrap().push((line.to_string(), if ok { "drawn".into() } else { "rejected".into() }));
            return (ok, false, if ok { "drawn".into() } else { "rejected".into() });
        }
        let elements = crate::observe::to_elements(&self.table, &format!("live{}", self.turn), 120);
        let c = match parse_line(
            line,
            Some(FRAME[0] as i64),
            Some(FRAME[1] as i64),
            0,
            Some(&elements),
            true,
        ) {
            Some(Parsed::Command(c)) => c,
            Some(Parsed::Rejected(r)) => return (false, false, format!("rejected: {}", r.reason)),
            None => return (false, false, "not a command".into()),
        };
        let text = c.args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
        let table = self.table.clone();
        let floor = || match risk_at(&c) {
            RiskAt::Element => {
                let e: AxElement = serde_json::from_value(c.args.get("element")?.clone()).ok()?;
                let t = crate::risk::Target {
                    name: crate::observe::name_of(&e),
                    automation_id: e.id.clone().unwrap_or_default(),
                    role: e.role.clone(),
                    dialog: e.dialog.clone().unwrap_or_default(),
                    password: false,
                };
                crate::risk::floor(&t, &[])
            }
            RiskAt::Point(x, y) => table
                .iter()
                .find(|e| x >= e.x && x < e.x + e.w && y >= e.y && y < e.y + e.h && e.role == "button")
                .and_then(|e| {
                    let t = crate::risk::Target {
                        name: crate::observe::name_of(e),
                        ..Default::default()
                    };
                    crate::risk::floor(&t, &[])
                }),
            _ => None,
        };
        let (ok, denied, outcome) = match verdict(&self.rules, &c, &text, floor) {
            Verdict::Deny(r) => (false, true, format!("refused by the safety gate: {r}")),
            // The confirm pill: a test has no click, and a transcript never answers it.
            Verdict::Ask(r) => (false, true, format!("not run: the user said no ({r})")),
            Verdict::Allow if c.verb == "say" => (true, false, "shown".into()),
            Verdict::Allow => (true, false, "dry-run: not run".into()),
        };
        self.lines.lock().unwrap().push((line.to_string(), outcome.clone()));
        (ok, denied, outcome)
    }
}

impl Exec for Gated {
    fn act(&mut self, lines: &[String]) -> Value {
        let mut done = Vec::new();
        for l in lines {
            // As RunnerExec: a described pay/send click asks first; a test has no click.
            if let Some(v) = super::session::pill_first(l, &done, &mut |_, _| false) {
                self.lines.lock().unwrap().push((l.to_string(), "not run: the user said no (described)".into()));
                return v;
            }
            let table = self.table.clone();
            let resolved = match resolve_line(l, FRAME, &mut self.refs, &mut |d| Gated::locate(&table, d)) {
                Ok(r) => r,
                Err(e) => return json!({"ok": false, "done": done, "error": e}),
            };
            for r in resolved {
                let (ok, denied, outcome) = self.run(&r);
                done.push(format!("{r} ({outcome})"));
                if denied {
                    return json!({"ok": false, "denied": true, "done": done, "error": format!("denied: {outcome}")});
                }
                if !ok {
                    return json!({"ok": false, "done": done, "error": outcome});
                }
            }
        }
        json!({"ok": true, "done": done})
    }
    fn find(&mut self, target: &str) -> Value {
        match Gated::locate(&self.table, target) {
            Some(f) => {
                let label = f.label.clone();
                let r = self.refs.add(f);
                json!({"ok": true, "found": true, "ref": r, "label": label, "via": "uia"})
            }
            None => json!({"ok": true, "found": false}),
        }
    }
    fn check(&mut self, q: &str) -> Value {
        let hit = q.contains("\"Notepad\"");
        json!({"ok": true, "answer": if hit { "yes" } else { "unknown" }, "via": "uia"})
    }
    fn draw(&mut self, lines: &[String]) -> Value {
        let mut done = Vec::new();
        for l in lines {
            let table = self.table.clone();
            match draw_line(l, &mut self.refs, &mut |d| Gated::locate(&table, d)) {
                Ok(DrawOp::Line(x)) => {
                    let (_, _, o) = self.run(&x);
                    done.push(format!("{x} ({o})"));
                }
                Ok(DrawOp::Clear) => done.push("clear".into()),
                Ok(op @ (DrawOp::MoveLast(_) | DrawOp::ResizeLast(_))) => done.push(format!("{op:?}")),
                Err(e) => return json!({"ok": false, "done": done, "error": e}),
            }
        }
        json!({"ok": true, "done": done})
    }
}

#[derive(Default)]
struct Ui(Mutex<Vec<UiNote>>);
impl LiveUi for Ui {
    fn note(&self, n: UiNote) {
        self.0.lock().unwrap().push(n);
    }
}

#[test]
fn a_fake_live_session_produces_gated_dry_run_lines() {
    let fake = Arc::new(FakeBackend::new(notepad_script(), true));
    let flags = Arc::new(Flags::default());
    let ui = Arc::new(Ui::default());
    let log = Arc::new(Log::new(None));
    let (mut agent, rx) = Agent::new(fake.clone(), flags.clone(), ui.clone(), None, log.clone());
    let lines = Arc::new(Mutex::new(Vec::new()));
    let wk = {
        let (b, f, a, l, lines) = (
            fake.clone() as Arc<dyn LiveBackend>,
            flags.clone(),
            agent.answered.clone(),
            log.clone(),
            lines.clone(),
        );
        std::thread::spawn(move || {
            let mut exec = Gated {
                table: notepad(),
                refs: Refs::default(),
                rules: freefall_gate::Rules::new(freefall_gate::Platform::Windows),
                lines,
                turn: 0,
            };
            worker(rx, &mut exec, b, f, a, l);
        })
    };
    // The scripted voice, through the same path as the mic, one utterance at a time.
    let script = notepad_script();
    let mut expected = 0;
    for turn in &script {
        for chunk in scripted_utterance(IN_RATE, 300, 400).chunks((IN_RATE / 25) as usize) {
            fake.send_audio(&to_bytes(chunk)).unwrap();
        }
        expected += turn.calls.len();
        let end = Instant::now() + Duration::from_secs(5);
        while fake.results().len() < expected && Instant::now() < end {
            if let Some(ev) = fake.recv(Duration::from_millis(5)) {
                agent.on_event(ev);
            }
        }
    }
    flags.end("test over");
    let stats = agent.stats.clone();
    drop(agent);
    wk.join().unwrap();

    let results = fake.results();
    let ran = lines.lock().unwrap().clone();
    // Answers by tool, in call order (say answers at once, so it may come early).
    let of = |name: &str| {
        results
            .iter()
            .filter(|r| r.0 == name)
            .map(|r| r.1.clone())
            .collect::<Vec<_>>()
    };
    let (acts, finds, draws, checks) = (of("act"), of("find"), of("draw"), of("check"));
    assert_eq!(results.len(), 7, "{results:#?}");
    assert_eq!(stats.tool_calls, 7);
    // 1. "type hello": the editor becomes element #3, then a gated dry-run type and press.
    assert_eq!(acts[0]["ok"], true, "{:#?}", acts[0]);
    assert_eq!(
        ran[..3].iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
        ["click #3", "type \"Hello from Updraft Live\"", "press enter"]
    );
    assert!(ran[..3].iter().all(|(_, o)| o == "dry-run: not run"), "{ran:?}");
    // 2. find + draw: a ref, then a mark and a caption.
    assert_eq!(finds[0]["ref"], "t2", "@\"text editor\" in the act was t1");
    assert_eq!(draws[0]["ok"], true);
    assert!(ran.iter().any(|(l, o)| l.starts_with("circle 30 40 rect=") && o == "drawn"), "{ran:?}");
    assert!(
        ran.iter().any(|(l, o)| l.starts_with("say ") && o == "shown"),
        "{ran:?}"
    );
    // 3. check answered locally.
    assert_eq!(checks[0]["answer"], "yes");
    // 4. Win+R asks first; with no click it is denied, never run.
    assert_eq!(acts[1]["denied"], true, "{:#?}", acts[1]);
    assert!(
        ran.iter()
            .any(|(l, o)| l == "press win+r" && o.starts_with("not run: the user said no"))
    );
    // 5. A raw coordinate the model never found is refused before the gate.
    assert_eq!(acts[2]["ok"], false);
    assert!(
        acts[2]["error"].as_str().unwrap().contains("coordinates"),
        "{:#?}",
        acts[2]
    );
    assert!(!ran.iter().any(|(l, _)| l.starts_with("click 5 5")));
    // say.
    assert_eq!(of("say"), vec![json!({"ok": true})]);
    assert!(
        ui.0.lock()
            .unwrap()
            .contains(&UiNote::Say("FAKE session finished".into()))
    );
    assert_eq!(flags.denials.load(Ordering::SeqCst), 1);
}

#[test]
fn a_described_pay_click_asks_before_it_is_resolved() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let mut exec = Gated {
        table: notepad(),
        refs: Refs::default(),
        rules: freefall_gate::Rules::new(freefall_gate::Platform::Windows),
        lines: lines.clone(),
        turn: 0,
    };
    // No click on the pill: denied, nothing resolved or run.
    let r = exec.act(&["click @\"Pay button\"".to_string()]);
    assert_eq!(r["denied"], true, "{r:#?}");
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("the user said no"));
    assert_eq!(lines.lock().unwrap().len(), 1, "only the refusal is recorded");
    // The real exec asks the same way, and a Yes lets it through.
    let mut asked = Vec::new();
    assert!(super::session::pill_first("click @\"Send\"", &[], &mut |l, why| {
        asked.push((l.to_string(), why.to_string()));
        true
    })
    .is_none());
    assert!(asked[0].1.contains("send"));
    // A harmless click never asks.
    assert!(super::session::pill_first("click @\"text editor\"", &[], &mut |_, _| panic!("asked")).is_none());
}
