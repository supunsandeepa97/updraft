//! A scripted live backend for tests and `updraft.exe --live --fake` (no
//! network, no key). Port of Freefall's `live/fake.py`: it listens to the
//! audio it is sent (energy VAD), and when an utterance ends (`silence_ms`
//! of quiet after speech) it reports what was "heard" and makes the next
//! scripted tool calls. Everything around it is real: the audio path, frame
//! pacing, tools, the resolver, the gate and the Runner.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};

use super::audio::{VOICE_THRESHOLD, from_bytes, voiced};
use super::{IN_RATE, LiveBackend, LiveEvent};

/// One scripted reply: what the user "said", then the calls the model makes.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeTurn {
    pub heard: String,
    pub calls: Vec<(String, Value)>,
}

/// The Notepad script for `--live --fake`: type, a find, a check, a draw, a
/// line the gate makes ask first (Win+R), and a refused raw coordinate.
pub fn notepad_script() -> Vec<FakeTurn> {
    let t = |heard: &str, calls: Vec<(&str, Value)>| FakeTurn {
        heard: heard.into(),
        calls: calls.into_iter().map(|(n, a)| (n.to_string(), a)).collect(),
    };
    vec![
        t(
            "type hello into notepad",
            vec![(
                "act",
                json!({"lines": ["click @\"text editor\"", "type \"Hello from Updraft Live\"", "press enter"]}),
            )],
        ),
        t(
            "where is the file menu",
            vec![
                ("find", json!({"target": "File menu"})),
                (
                    "draw",
                    json!({"lines": ["circle @\"File menu\"", "answer \"File is top left\""]}),
                ),
            ],
        ),
        t(
            "is it notepad",
            vec![("check", json!({"question": "Is the \"Notepad\" window showing?"}))],
        ),
        t("open the run box", vec![("act", json!({"lines": ["press win+r"]}))]),
        t(
            "click there",
            vec![
                ("act", json!({"lines": ["click 5 5"]})),
                ("say", json!({"text": "FAKE session finished"})),
            ],
        ),
    ]
}

#[derive(Debug)]
struct State {
    script: Vec<FakeTurn>,
    speaking: bool,
    quiet_s: f64,
    utterance: usize,
    calls: usize,
}

pub struct FakeBackend {
    state: Mutex<State>,
    tx: Sender<LiveEvent>,
    rx: Mutex<Receiver<LiveEvent>>,
    duplex: bool,
    silence_s: f64,
    results: Mutex<Vec<(String, Value)>>,
    texts: Mutex<Vec<String>>,
    pub frames: AtomicUsize,
}

impl FakeBackend {
    pub fn new(script: Vec<FakeTurn>, duplex: bool) -> FakeBackend {
        let (tx, rx) = channel();
        FakeBackend {
            state: Mutex::new(State {
                script,
                speaking: false,
                quiet_s: 0.0,
                utterance: 0,
                calls: 0,
            }),
            tx,
            rx: Mutex::new(rx),
            duplex,
            silence_s: 0.3,
            results: Mutex::new(Vec::new()),
            texts: Mutex::new(Vec::new()),
            frames: AtomicUsize::new(0),
        }
    }

    /// Put an event in the stream (tests).
    #[cfg(test)]
    pub fn inject(&self, ev: LiveEvent) {
        let _ = self.tx.send(ev);
    }

    /// Every tool result sent so far: (tool name, result).
    pub fn results(&self) -> Vec<(String, Value)> {
        self.results.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    #[cfg(test)]
    pub fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Utterances heard and scripted turns left.
    #[cfg(test)]
    pub fn progress(&self) -> (usize, usize) {
        let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        (s.utterance, s.script.len())
    }
}

impl LiveBackend for FakeBackend {
    fn name(&self) -> String {
        "fake:notepad".into()
    }
    fn full_duplex(&self) -> bool {
        self.duplex
    }
    fn max_fps(&self) -> f64 {
        1.0
    }
    fn burst_fps(&self) -> f64 {
        2.5
    }

    fn send_audio(&self, pcm: &[u8]) -> Result<(), String> {
        let samples = from_bytes(pcm);
        let dur = samples.len() as f64 / IN_RATE as f64;
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if voiced(&samples, VOICE_THRESHOLD) {
            if !s.speaking {
                s.speaking = true;
                let _ = self.tx.send(LiveEvent::Activity(true));
            }
            s.quiet_s = 0.0;
            return Ok(());
        }
        if !s.speaking {
            return Ok(());
        }
        s.quiet_s += dur;
        if s.quiet_s >= self.silence_s {
            s.speaking = false;
            let turn = s.script.get(s.utterance).cloned();
            s.utterance += 1;
            let heard = turn
                .as_ref()
                .map(|t| t.heard.clone())
                .unwrap_or_else(|| format!("(utterance {})", s.utterance));
            let _ = self.tx.send(LiveEvent::TranscriptIn {
                text: heard,
                final_: true,
            });
            let _ = self.tx.send(LiveEvent::Activity(false));
            if let Some(t) = turn {
                for (name, args) in t.calls {
                    s.calls += 1;
                    let _ = self.tx.send(LiveEvent::ToolCall {
                        call_id: format!("call_{}", s.calls),
                        name,
                        args,
                    });
                }
                let _ = self.tx.send(LiveEvent::TranscriptOut("On it.".into()));
                let _ = self.tx.send(LiveEvent::TurnComplete);
            }
        }
        Ok(())
    }

    fn send_frame(&self, _jpeg: &[u8]) -> Result<(), String> {
        self.frames.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn send_context(&self, text: &str, _respond: bool) -> Result<bool, String> {
        self.send_text(text)
    }

    fn send_text(&self, text: &str) -> Result<bool, String> {
        self.texts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(text.to_string());
        Ok(!self.duplex)
    }

    fn send_tool_result(&self, _call_id: &str, name: &str, result: &Value) -> Result<(), String> {
        self.results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((name.to_string(), result.clone()));
        let _ = self.tx.send(LiveEvent::Usage { input: 0, output: 0 });
        Ok(())
    }

    fn recv(&self, timeout: Duration) -> Option<LiveEvent> {
        self.rx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .recv_timeout(timeout)
            .ok()
    }

    fn close(&self) {
        let _ = self.tx.send(LiveEvent::Closed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::audio::{scripted_utterance, to_bytes};

    #[test]
    fn an_utterance_then_quiet_makes_the_scripted_calls() {
        let f = FakeBackend::new(
            vec![FakeTurn {
                heard: "save it".into(),
                calls: vec![("act".into(), json!({"lines": ["press ctrl+s"]}))],
            }],
            true,
        );
        for chunk in scripted_utterance(IN_RATE, 400, 400).chunks(640) {
            f.send_audio(&to_bytes(chunk)).unwrap();
        }
        let mut evs = Vec::new();
        while let Some(e) = f.recv(Duration::from_millis(10)) {
            evs.push(e);
        }
        assert_eq!(evs[0], LiveEvent::Activity(true));
        assert_eq!(
            evs[1],
            LiveEvent::TranscriptIn {
                text: "save it".into(),
                final_: true
            }
        );
        assert_eq!(evs[2], LiveEvent::Activity(false));
        assert!(matches!(&evs[3], LiveEvent::ToolCall { call_id, name, .. } if call_id == "call_1" && name == "act"));
        assert_eq!(evs.last(), Some(&LiveEvent::TurnComplete));
        assert_eq!(f.progress(), (1, 1));
        // Silence alone does nothing.
        f.send_audio(&vec![0u8; 6400]).unwrap();
        assert!(f.recv(Duration::from_millis(10)).is_none());
        assert!(!f.send_text("x").unwrap(), "duplex drops text turns");
        assert_eq!(f.texts(), vec!["x"]);
    }
}
