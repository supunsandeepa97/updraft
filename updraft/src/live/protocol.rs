//! The Gemini Live Interactions wire format (port of Freefall's
//! `live/interactions.py`), pure so every event is unit-tested:
//!
//! ```text
//! wss://generativelanguage.googleapis.com/v1beta/interactions/live   (key in x-goog-api-key)
//! -> interaction.create {model, store: false, system_instruction, tools, generation_config}
//! <- interaction.created {interaction_id}
//! -> input.audio.append {data}            16 kHz PCM16, without a break (zero PCM when quiet)
//! -> input.video.append {data, mime_type} JPEG, at most 1 fps
//! <- output.audio.append {data}           24 kHz PCM16
//! <- output.transcript.start/delta/stop   {transcript_id, source: user|model, text}
//! <- function_call {call_id, name, arguments}
//! -> function_result {call_id, name, result, is_error}
//! <- interaction.requires_reconnection    -> a new socket with interaction.connect {id}
//! -> interaction.complete                 on close
//! ```

use std::collections::HashMap;

use data_encoding::BASE64;
use serde_json::{Map, Value, json};

use super::{IN_RATE, LiveEvent};

pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

/// The WebSocket URL for a REST base URL (or a ws(s) URL that already ends in
/// `/interactions/live`). `http`/`ws` give `ws://` (a loopback test server).
pub fn ws_url(base_url: &str) -> String {
    let base = if base_url.trim().is_empty() {
        DEFAULT_BASE_URL
    } else {
        base_url.trim()
    };
    let base = base.trim_end_matches('/');
    if (base.starts_with("ws://") || base.starts_with("wss://")) && base.ends_with("/interactions/live") {
        return base.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let version = path.split('/').find(|p| p.starts_with('v')).unwrap_or("v1beta");
    let ws = if scheme == "http" || scheme == "ws" {
        "ws"
    } else {
        "wss"
    };
    format!("{ws}://{host}/{version}/interactions/live")
}

/// `interaction.create`. `store: false` is required: nothing is kept after the session.
pub fn create_event(model: &str, system: &str, tools: &[Value], thinking: Option<&str>, voice: Option<&str>) -> Value {
    let mut gen_cfg = json!({"audio_config": {"input_stream": format!("audio/pcm;rate={IN_RATE}")}});
    if let Some(t) = thinking.filter(|t| !t.is_empty()) {
        gen_cfg["thinking_level"] = json!(t);
    }
    if let Some(v) = voice.filter(|v| !v.is_empty()) {
        gen_cfg["speech_config"] = json!([{"voice": v}]);
    }
    let mut ev = json!({
        "event_type": "interaction.create",
        "model": model.trim_start_matches("models/"),
        "store": false,
        "generation_config": gen_cfg,
    });
    if !system.is_empty() {
        ev["system_instruction"] = json!(system);
    }
    if !tools.is_empty() {
        ev["tools"] = Value::Array(
            tools
                .iter()
                .map(|t| {
                    json!({"type": "function", "name": t["name"], "description": t["description"], "parameters": t["parameters"]})
                })
                .collect(),
        );
    }
    ev
}

pub fn connect_event(interaction_id: &str) -> Value {
    json!({"event_type": "interaction.connect", "id": interaction_id})
}

pub fn complete_event() -> Value {
    json!({"event_type": "interaction.complete"})
}

/// Mic audio, already 16 kHz mono PCM16LE.
pub fn audio_event(pcm: &[u8]) -> Value {
    json!({"event_type": "input.audio.append", "data": BASE64.encode(pcm)})
}

/// The zero-PCM keepalive: `ms` of silence at 16 kHz. Duplex inference stalls
/// (and the session ends after 60 s idle) if the audio stream ever stops.
#[cfg_attr(not(test), allow(dead_code))]
pub fn silence_event(ms: u32) -> Value {
    audio_event(&vec![0u8; (IN_RATE * ms / 1000) as usize * 2])
}

pub fn video_event(jpeg: &[u8]) -> Value {
    json!({"event_type": "input.video.append", "mime_type": "image/jpeg", "stream_id": "screen", "data": BASE64.encode(jpeg)})
}

/// A text turn (gemini-live-1 only; duplex models take none).
pub fn text_event(text: &str) -> Value {
    json!({"event_type": "input", "content": [{"type": "text", "text": text}]})
}

pub fn function_result_event(call_id: &str, name: &str, result: &Value) -> Value {
    let mut ev = json!({"event_type": "function_result", "call_id": call_id, "name": name, "result": result});
    if result.get("ok") == Some(&Value::Bool(false)) {
        ev["is_error"] = json!(true);
    }
    ev
}

/// One server message: a single event or a batch `{"events": [...]}`.
pub fn decode(raw: &str) -> Result<Vec<Value>, String> {
    let data: Value = serde_json::from_str(raw).map_err(|e| format!("bad JSON from Gemini Live: {e}"))?;
    let events = match data.get("events").and_then(Value::as_array) {
        Some(list) => list.clone(),
        None => vec![data],
    };
    Ok(events.into_iter().filter(Value::is_object).collect())
}

/// The key never appears in any text Updraft shows or logs.
/// An event for the log: binary `data` fields dropped, the key redacted,
/// at most 500 characters.
pub fn summary(ev: &Value, key: &str) -> String {
    fn strip(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .map(|(k, v)| {
                        if k == "data" && v.as_str().is_some_and(|s| s.len() > 64) {
                            (k.clone(), Value::String(format!("<{} chars>", v.as_str().unwrap_or("").len())))
                        } else {
                            (k.clone(), strip(v))
                        }
                    })
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(strip).collect()),
            other => other.clone(),
        }
    }
    let s = redact(&strip(ev).to_string(), key);
    s.chars().take(500).collect()
}

pub fn redact(text: &str, key: &str) -> String {
    let key = key.trim();
    if key.len() < 4 {
        return text.to_string();
    }
    text.replace(key, "[key]")
}

/// `error {code, message}` as one short line, the key redacted.
pub fn error_text(ev: &Value, key: &str) -> String {
    let err = ev.get("error").cloned().unwrap_or(Value::Null);
    let code = match err.get("code") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let msg = err.get("message").and_then(Value::as_str).unwrap_or("");
    let text = match (code.is_empty(), msg.is_empty()) {
        (true, true) => "error".to_string(),
        (false, true) => code,
        (true, false) => msg.to_string(),
        (false, false) => format!("{code}: {msg}"),
    };
    redact(&text, key).chars().take(300).collect()
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Function arguments arrive as an object or as a JSON string.
pub fn arguments(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Object(o)) => Value::Object(o.clone()),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(o)) => Value::Object(o),
            _ => json!({"_raw": s}),
        },
        _ => Value::Object(Map::new()),
    }
}

/// Server events to `LiveEvent`s. Keeps the transcript sources and the
/// user's words so far per transcript, and the cumulative usage seen.
#[derive(Debug, Default)]
pub struct Mapper {
    sources: HashMap<String, String>,
    said: HashMap<String, String>,
    usage_seen: (u64, u64),
    /// Set by `interaction.created` / `interaction.connected`.
    pub interaction_id: Option<String>,
    /// Set by `interaction.requires_reconnection`.
    pub needs_reconnect: bool,
}

impl Mapper {
    pub fn map(&mut self, ev: &Value, key: &str) -> Vec<LiveEvent> {
        let kind = ev.get("event_type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "interaction.created" | "interaction.connected" => {
                let id = s(ev, "interaction_id");
                if !id.is_empty() {
                    self.interaction_id = Some(id);
                }
                vec![]
            }
            "interaction.requires_reconnection" => {
                self.needs_reconnect = true;
                vec![]
            }
            "output.audio.append" => match ev.get("data").and_then(Value::as_str) {
                Some(d) if !d.is_empty() => match BASE64.decode(d.as_bytes()) {
                    Ok(pcm) => vec![LiveEvent::AudioOut(pcm)],
                    Err(_) => vec![LiveEvent::Error("bad audio data from Gemini Live".into())],
                },
                _ => vec![],
            },
            "function_call" => {
                let mut id = s(ev, "call_id");
                if id.is_empty() {
                    id = s(ev, "id");
                }
                vec![LiveEvent::ToolCall {
                    call_id: id,
                    name: s(ev, "name"),
                    args: arguments(ev.get("arguments")),
                }]
            }
            "step.start" => {
                let step = ev.get("step").cloned().unwrap_or(Value::Null);
                if step.get("type").and_then(Value::as_str) == Some("function_call") {
                    vec![LiveEvent::ToolCall {
                        call_id: s(&step, "id"),
                        name: s(&step, "name"),
                        args: arguments(step.get("arguments")),
                    }]
                } else {
                    vec![LiveEvent::Other(summary(ev, key))]
                }
            }
            "output.transcript.start" => {
                let (tid, src) = (s(ev, "transcript_id"), s(ev, "source"));
                let user = src == "user";
                self.sources.insert(tid, src);
                if user { vec![LiveEvent::Activity(true)] } else { vec![] }
            }
            "output.transcript.delta" => {
                if ev.get("transcription_type").and_then(Value::as_str) == Some("interim") {
                    return vec![];
                }
                let tid = s(ev, "transcript_id");
                let mut src = s(ev, "source");
                if src.is_empty() {
                    src = self.sources.get(&tid).cloned().unwrap_or_default();
                }
                let text = s(ev, "text");
                if text.is_empty() {
                    return vec![];
                }
                if src == "user" {
                    self.said.entry(tid).or_default().push_str(&text);
                    vec![LiveEvent::TranscriptIn { text, final_: false }]
                } else {
                    vec![LiveEvent::TranscriptOut(text)]
                }
            }
            "output.transcript.stop" => {
                let tid = s(ev, "transcript_id");
                let src = self.sources.remove(&tid).unwrap_or_else(|| s(ev, "source"));
                if src == "user" {
                    // The final transcript is the whole utterance, never empty.
                    let said = self.said.remove(&tid).unwrap_or_default();
                    let mut out = Vec::new();
                    if !said.is_empty() {
                        out.push(LiveEvent::TranscriptIn {
                            text: said,
                            final_: true,
                        });
                    }
                    out.push(LiveEvent::Activity(false));
                    out
                } else {
                    vec![LiveEvent::TurnComplete]
                }
            }
            "output.interrupted" => vec![LiveEvent::Interrupted],
            "interaction.status_update" | "interaction.completed" => {
                let mut out = Vec::new();
                if let Some(u) = ev.get("usage").filter(|u| u.is_object()) {
                    let n = |a: &str, b: &str| u.get(a).or(u.get(b)).and_then(Value::as_u64).unwrap_or(0);
                    let total = (
                        n("input_tokens", "total_input_tokens"),
                        n("output_tokens", "total_output_tokens"),
                    );
                    // Cumulative on the wire: report the delta.
                    out.push(LiveEvent::Usage {
                        input: total.0.saturating_sub(self.usage_seen.0),
                        output: total.1.saturating_sub(self.usage_seen.1),
                    });
                    self.usage_seen = total;
                }
                if kind == "interaction.completed" {
                    out.push(LiveEvent::Closed);
                }
                out
            }
            "interaction.cancelled" | "interaction.canceled" => vec![LiveEvent::Closed],
            "error" => vec![LiveEvent::Error(error_text(ev, key))],
            _ => vec![LiveEvent::Other(summary(ev, key))],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            ws_url(""),
            "wss://generativelanguage.googleapis.com/v1beta/interactions/live"
        );
        assert_eq!(
            ws_url("https://generativelanguage.googleapis.com/v1alpha/"),
            "wss://generativelanguage.googleapis.com/v1alpha/interactions/live"
        );
        assert_eq!(
            ws_url("http://127.0.0.1:9/v1beta"),
            "ws://127.0.0.1:9/v1beta/interactions/live"
        );
        assert_eq!(
            ws_url("ws://127.0.0.1:9/v1/interactions/live"),
            "ws://127.0.0.1:9/v1/interactions/live"
        );
    }

    #[test]
    fn create_event_carries_model_store_false_tools_and_audio_rate() {
        let tools = vec![json!({"name": "act", "description": "d", "parameters": {"type": "object"}})];
        let ev = create_event("models/gemini-live-duplex-1", "sys", &tools, Some("low"), None);
        assert_eq!(ev["event_type"], "interaction.create");
        assert_eq!(ev["model"], "gemini-live-duplex-1");
        assert_eq!(ev["store"], false);
        assert_eq!(ev["system_instruction"], "sys");
        assert_eq!(
            ev["generation_config"]["audio_config"]["input_stream"],
            "audio/pcm;rate=16000"
        );
        assert_eq!(ev["generation_config"]["thinking_level"], "low");
        assert!(ev["generation_config"].get("speech_config").is_none());
        assert_eq!(ev["tools"][0]["type"], "function");
        assert_eq!(ev["tools"][0]["name"], "act");
        let ev = create_event("gemini-live-1", "", &[], None, Some("Puck"));
        assert!(ev.get("tools").is_none() && ev.get("system_instruction").is_none());
        assert_eq!(ev["generation_config"]["speech_config"][0]["voice"], "Puck");
    }

    #[test]
    fn input_events_encode_base64() {
        let ev = audio_event(&[1, 2, 3]);
        assert_eq!(ev["event_type"], "input.audio.append");
        assert_eq!(ev["data"], "AQID");
        let ev = silence_event(100);
        assert_eq!(
            BASE64.decode(ev["data"].as_str().unwrap().as_bytes()).unwrap(),
            vec![0u8; 3200]
        );
        let ev = video_event(b"\xff\xd8");
        assert_eq!(
            (ev["mime_type"].as_str(), ev["stream_id"].as_str(), ev["data"].as_str()),
            (Some("image/jpeg"), Some("screen"), Some("/9g="))
        );
        assert_eq!(
            connect_event("i1"),
            json!({"event_type": "interaction.connect", "id": "i1"})
        );
        assert_eq!(text_event("hi")["content"][0]["text"], "hi");
    }

    #[test]
    fn function_results_flag_errors() {
        let ok = function_result_event("c1", "act", &json!({"ok": true}));
        assert!(ok.get("is_error").is_none());
        assert_eq!(ok["call_id"], "c1");
        let bad = function_result_event("c2", "act", &json!({"ok": false, "error": "x"}));
        assert_eq!(bad["is_error"], true);
        assert_eq!(bad["result"]["error"], "x");
    }

    #[test]
    fn decode_batches_and_singles() {
        assert_eq!(decode(r#"{"event_type":"a"}"#).unwrap().len(), 1);
        let b = decode(r#"{"events":[{"event_type":"a"},3,{"event_type":"b"}]}"#).unwrap();
        assert_eq!(b.len(), 2);
        assert!(decode("not json").is_err());
    }

    fn map(m: &mut Mapper, v: Value) -> Vec<LiveEvent> {
        m.map(&v, "SECRETKEY123")
    }

    #[test]
    fn transcripts_activity_and_final_utterance() {
        let mut m = Mapper::default();
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"output.transcript.start","transcript_id":"u1","source":"user"})
            ),
            vec![LiveEvent::Activity(true)]
        );
        assert!(map(&mut m, json!({"event_type":"output.transcript.delta","transcript_id":"u1","text":"st","transcription_type":"interim"})).is_empty());
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"output.transcript.delta","transcript_id":"u1","text":"open "})
            ),
            vec![LiveEvent::TranscriptIn {
                text: "open ".into(),
                final_: false
            }]
        );
        map(
            &mut m,
            json!({"event_type":"output.transcript.delta","transcript_id":"u1","text":"notepad"}),
        );
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"output.transcript.stop","transcript_id":"u1"})
            ),
            vec![
                LiveEvent::TranscriptIn {
                    text: "open notepad".into(),
                    final_: true
                },
                LiveEvent::Activity(false)
            ]
        );
        // The model's transcript: deltas, then turn complete.
        map(
            &mut m,
            json!({"event_type":"output.transcript.start","transcript_id":"m1","source":"model"}),
        );
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"output.transcript.delta","transcript_id":"m1","text":"OK"})
            ),
            vec![LiveEvent::TranscriptOut("OK".into())]
        );
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"output.transcript.stop","transcript_id":"m1"})
            ),
            vec![LiveEvent::TurnComplete]
        );
    }

    #[test]
    fn function_calls_in_both_shapes() {
        let mut m = Mapper::default();
        let a = map(
            &mut m,
            json!({"event_type":"function_call","call_id":"c1","name":"act","arguments":"{\"lines\":[\"press enter\"]}"}),
        );
        assert_eq!(
            a,
            vec![LiveEvent::ToolCall {
                call_id: "c1".into(),
                name: "act".into(),
                args: json!({"lines":["press enter"]})
            }]
        );
        let b = map(
            &mut m,
            json!({"event_type":"function_call","id":7,"name":"say","arguments":{"text":"hi"}}),
        );
        assert_eq!(
            b,
            vec![LiveEvent::ToolCall {
                call_id: "7".into(),
                name: "say".into(),
                args: json!({"text":"hi"})
            }]
        );
        let c = map(
            &mut m,
            json!({"event_type":"step.start","step":{"type":"function_call","id":"s1","name":"find","arguments":{"target":"x"}}}),
        );
        assert_eq!(
            c,
            vec![LiveEvent::ToolCall {
                call_id: "s1".into(),
                name: "find".into(),
                args: json!({"target":"x"})
            }]
        );
        assert!(matches!(map(&mut m, json!({"event_type":"step.start","step":{"type":"thought"}})).as_slice(), [LiveEvent::Other(_)]));
        let raw = map(
            &mut m,
            json!({"event_type":"function_call","call_id":"c2","name":"act","arguments":"not json"}),
        );
        assert_eq!(
            raw,
            vec![LiveEvent::ToolCall {
                call_id: "c2".into(),
                name: "act".into(),
                args: json!({"_raw":"not json"})
            }]
        );
    }

    #[test]
    fn audio_usage_lifecycle_and_errors() {
        let mut m = Mapper::default();
        assert_eq!(
            map(&mut m, json!({"event_type":"output.audio.append","data":"AQID"})),
            vec![LiveEvent::AudioOut(vec![1, 2, 3])]
        );
        assert!(map(&mut m, json!({"event_type":"output.audio.append"})).is_empty());
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"interaction.status_update","usage":{"input_tokens":10,"output_tokens":4}})
            ),
            vec![LiveEvent::Usage { input: 10, output: 4 }]
        );
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"interaction.status_update","usage":{"total_input_tokens":15,"total_output_tokens":4}})
            ),
            vec![LiveEvent::Usage { input: 5, output: 0 }],
            "cumulative on the wire, deltas out"
        );
        assert_eq!(
            map(&mut m, json!({"event_type":"output.interrupted"})),
            vec![LiveEvent::Interrupted]
        );
        assert_eq!(
            map(
                &mut m,
                json!({"event_type":"interaction.created","interaction_id":"i9"})
            ),
            vec![]
        );
        assert_eq!(m.interaction_id.as_deref(), Some("i9"));
        map(&mut m, json!({"event_type":"interaction.requires_reconnection"}));
        assert!(m.needs_reconnect);
        assert_eq!(
            map(&mut m, json!({"event_type":"interaction.cancelled"})),
            vec![LiveEvent::Closed]
        );
        let e = map(
            &mut m,
            json!({"event_type":"error","error":{"code":403,"message":"API key SECRETKEY123 not valid"}}),
        );
        assert_eq!(e, vec![LiveEvent::Error("403: API key [key] not valid".into())]);
        assert_eq!(
            map(&mut m, json!({"event_type":"error"})),
            vec![LiveEvent::Error("error".into())]
        );
        // Unknown events surface for the log, with long data fields stripped.
        let long = "A".repeat(100);
        assert_eq!(
            map(&mut m, json!({"event_type":"something.new","data":long})),
            vec![LiveEvent::Other(r#"{"data":"<100 chars>","event_type":"something.new"}"#.into())]
        );
    }

    #[test]
    fn redaction() {
        assert_eq!(redact("bad key AIzaXYZ in url", "AIzaXYZ"), "bad key [key] in url");
        assert_eq!(redact("x", ""), "x");
    }
}
