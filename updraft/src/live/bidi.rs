//! The Gemini Live `BidiGenerateContent` wire format: Freefall's default Live
//! transport (`live/gemini.py` + `providers/gemini_live.py`), pure so every
//! message is unit-tested.
//!
//! ```text
//! wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent
//! -> {setup: {model, generationConfig {responseModalities [AUDIO], mediaResolution LOW},
//!             systemInstruction, tools, input/outputAudioTranscription,
//!             realtimeInputConfig {START_OF_ACTIVITY_INTERRUPTS, silenceDurationMs 300},
//!             contextWindowCompression {slidingWindow}, sessionResumption {handle?}}}
//! <- {setupComplete}
//! -> {realtimeInput: {audio | video | text}}       16 kHz PCM16 / JPEG (<= 1 fps) / text
//! <- {serverContent: {inputTranscription, outputTranscription, modelTurn, interrupted, turnComplete}}
//! <- {toolCall: {functionCalls: [{id, name, args}]}}   -> {toolResponse: {functionResponses}}
//! <- {toolCallCancellation: {ids}}                     (the user talked over a running call)
//! <- {sessionResumptionUpdate: {newHandle}} / {goAway} -> a new socket, setup with the handle
//! ```
//!
//! What this buys over the Interactions endpoint (and why Freefall uses it):
//! end of speech after 300 ms of silence instead of the server default, low
//! media resolution (fewer tokens per frame, faster turns), the server's own
//! barge-in with tool-call cancellation, context compression past the
//! 2-minute audio+video cap and session resumption past the 10-minute socket
//! cap.

use data_encoding::BASE64;
use serde_json::{Value, json};

use super::{IN_RATE, LiveEvent};

/// The WebSocket URL for a REST base URL (`http`/`ws` give `ws://`, a loopback test server).
pub fn ws_url(base_url: &str) -> String {
    let base = if base_url.trim().is_empty() {
        super::protocol::DEFAULT_BASE_URL
    } else {
        base_url.trim()
    };
    let base = base.trim_end_matches('/');
    if (base.starts_with("ws://") || base.starts_with("wss://")) && base.contains("BidiGenerateContent") {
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
    format!("{ws}://{host}/ws/google.ai.generativelanguage.{version}.GenerativeService.BidiGenerateContent")
}

/// Session settings (Freefall's `LiveSessionConfig` as its Live backend sets it).
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub model: String,
    pub system: String,
    pub tools: Vec<Value>,
    pub thinking: Option<String>,
    pub voice: Option<String>,
    /// End of the user's turn after this much silence (Freefall: 300 ms).
    pub silence_ms: u32,
    pub media_resolution: Option<String>,
    /// Context compression: when the context passes `compress_trigger`
    /// tokens, the server's sliding window cuts it back to `compress_target`
    /// (oldest turns first; the system instruction stays). 0: the server
    /// default, which on this model fired only far past the free tier's
    /// 65K tokens a minute (21 Dec 2026: 1.28M input tokens in 430 s).
    pub compress_trigger: u64,
    pub compress_target: u64,
}

/// Default compression trigger (tokens). The prompt and tools alone are
/// about 10-11K, so the window (cut to 15K) keeps a few minutes of talk and
/// frames while capping what each reply re-reads.
pub const COMPRESS_TRIGGER: u64 = 25_000;

/// The `contextWindowCompression` object for a trigger (target = 60%).
pub fn compression(trigger: u64, target: u64) -> Value {
    if trigger == 0 {
        return json!({"slidingWindow": {}});
    }
    let target = if target == 0 || target >= trigger { trigger * 3 / 5 } else { target };
    json!({"triggerTokens": trigger.to_string(), "slidingWindow": {"targetTokens": target.to_string()}})
}

/// The `setup` message; `handle` resumes an earlier session.
pub fn setup_message(s: &Setup, handle: Option<&str>) -> Value {
    let model = s.model.trim_start_matches("models/");
    let mut gen_cfg = json!({"responseModalities": ["AUDIO"]});
    if let Some(m) = s.media_resolution.as_deref().filter(|m| !m.is_empty()) {
        gen_cfg["mediaResolution"] = json!(m);
    }
    if let Some(t) = s.thinking.as_deref().filter(|t| !t.is_empty()) {
        gen_cfg["thinkingConfig"] = json!({"thinkingLevel": t});
    }
    if let Some(v) = s.voice.as_deref().filter(|v| !v.is_empty()) {
        gen_cfg["speechConfig"] = json!({"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": v}}});
    }
    let mut setup = json!({
        "model": format!("models/{model}"),
        "generationConfig": gen_cfg,
        "outputAudioTranscription": {},
        "inputAudioTranscription": {},
        "realtimeInputConfig": {
            "activityHandling": "START_OF_ACTIVITY_INTERRUPTS",
            "automaticActivityDetection": {"silenceDurationMs": s.silence_ms},
        },
        "contextWindowCompression": compression(s.compress_trigger, s.compress_target),
        "sessionResumption": match handle {
            Some(h) if !h.is_empty() => json!({"handle": h}),
            _ => json!({}),
        },
    });
    if !s.system.is_empty() {
        setup["systemInstruction"] = json!({"parts": [{"text": s.system}]});
    }
    if !s.tools.is_empty() {
        let decls: Vec<Value> = s
            .tools
            .iter()
            .map(|t| json!({"name": t["name"], "description": t["description"], "parameters": t["parameters"]}))
            .collect();
        setup["tools"] = json!([{"functionDeclarations": decls}]);
    }
    json!({"setup": setup})
}

pub fn audio_message(pcm: &[u8]) -> Value {
    json!({"realtimeInput": {"audio": {"mimeType": format!("audio/pcm;rate={IN_RATE}"), "data": BASE64.encode(pcm)}}})
}

pub fn video_message(jpeg: &[u8]) -> Value {
    json!({"realtimeInput": {"video": {"mimeType": "image/jpeg", "data": BASE64.encode(jpeg)}}})
}

pub fn text_message(text: &str) -> Value {
    json!({"realtimeInput": {"text": text}})
}

/// Context injected as a user turn (`clientContent`). `turn_complete` false
/// adds it to the conversation without asking for a reply.
pub fn client_text(text: &str, turn_complete: bool) -> Value {
    json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": text}]}], "turnComplete": turn_complete}})
}

pub fn tool_response(call_id: &str, name: &str, result: &Value) -> Value {
    json!({"toolResponse": {"functionResponses": [{"id": call_id, "name": name, "response": result}]}})
}

fn text_of(v: Option<&Value>) -> String {
    v.and_then(|t| t.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Server messages to `LiveEvent`s, plus the resumption state.
#[derive(Debug, Default)]
pub struct BidiMapper {
    /// The user's words so far in this utterance (`None`: not talking).
    said: Option<String>,
    /// The newest resumption handle the server gave.
    pub handle: Option<String>,
    /// `goAway`: the socket closes soon; open a new one with the handle.
    pub needs_reconnect: bool,
    pub setup_complete: bool,
}

impl BidiMapper {
    /// The user's utterance ended: the whole of it, then "stopped talking".
    fn end_utterance(&mut self, out: &mut Vec<LiveEvent>) {
        if let Some(said) = self.said.take() {
            if !said.trim().is_empty() {
                out.push(LiveEvent::TranscriptIn {
                    text: said.trim().to_string(),
                    final_: true,
                });
            }
            out.push(LiveEvent::Activity(false));
        }
    }

    pub fn map(&mut self, msg: &Value, key: &str) -> Vec<LiveEvent> {
        let mut out = Vec::new();
        if msg.get("setupComplete").is_some() {
            self.setup_complete = true;
        }
        if let Some(u) = msg.get("sessionResumptionUpdate")
            && let Some(h) = u.get("newHandle").and_then(Value::as_str)
            && !h.is_empty()
        {
            self.handle = Some(h.to_string());
        }
        if msg.get("goAway").is_some() {
            self.needs_reconnect = true;
        }
        if let Some(err) = msg.get("error") {
            out.push(LiveEvent::Error(super::protocol::error_text(&json!({"error": err}), key)));
        }
        // The server's voice activity (Freefall maps it too): the user started talking.
        if let Some(va) = msg.get("voiceActivity")
            && va.get("type").and_then(Value::as_str) == Some("ACTIVITY_START")
            && self.said.is_none()
        {
            self.said = Some(String::new());
            out.push(LiveEvent::Activity(true));
        }
        if let Some(sc) = msg.get("serverContent") {
            let heard = text_of(sc.get("inputTranscription"));
            if !heard.is_empty() {
                if self.said.is_none() {
                    self.said = Some(String::new());
                    out.push(LiveEvent::Activity(true));
                }
                if let Some(s) = self.said.as_mut() {
                    s.push_str(&heard);
                }
                out.push(LiveEvent::TranscriptIn {
                    text: heard,
                    final_: false,
                });
            }
            let interrupted = sc.get("interrupted").and_then(Value::as_bool).unwrap_or(false);
            if interrupted {
                out.push(LiveEvent::Interrupted);
            }
            let mut model_spoke = false;
            if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(Value::as_array) {
                for p in parts {
                    if p.get("thought").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(d) = p.pointer("/inlineData/data").and_then(Value::as_str)
                        && !d.is_empty()
                    {
                        model_spoke = true;
                        match BASE64.decode(d.as_bytes()) {
                            Ok(pcm) => out.push(LiveEvent::AudioOut(pcm)),
                            Err(_) => out.push(LiveEvent::Error("bad audio data from Gemini Live".into())),
                        }
                    }
                    if let Some(t) = p.get("text").and_then(Value::as_str)
                        && !t.is_empty()
                        && !interrupted
                    {
                        model_spoke = true;
                        out.push(LiveEvent::TranscriptOut(t.to_string()));
                    }
                }
            }
            let said = text_of(sc.get("outputTranscription"));
            if !said.is_empty() && !interrupted {
                model_spoke = true;
                out.push(LiveEvent::TranscriptOut(said));
            }
            // The model answering (or its turn ending) closes the user's utterance.
            if model_spoke || sc.get("turnComplete").is_some() || sc.get("generationComplete").is_some() {
                let mut tail = Vec::new();
                self.end_utterance(&mut tail);
                // The utterance goes first: it came before the reply.
                tail.append(&mut out);
                out = tail;
            }
            if sc.get("turnComplete").and_then(Value::as_bool) == Some(true) {
                out.push(LiveEvent::TurnComplete);
            }
        }
        if let Some(calls) = msg.pointer("/toolCall/functionCalls").and_then(Value::as_array) {
            // A call closes the utterance that asked for it (the stop words check runs first).
            let mut head = Vec::new();
            self.end_utterance(&mut head);
            head.append(&mut out);
            out = head;
            for fc in calls {
                out.push(LiveEvent::ToolCall {
                    call_id: fc.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                    name: fc.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    args: super::protocol::arguments(fc.get("args")),
                });
            }
        }
        if let Some(ids) = msg.pointer("/toolCallCancellation/ids").and_then(Value::as_array) {
            let ids: Vec<String> = ids
                .iter()
                .filter_map(|i| i.as_str().map(str::to_string).or_else(|| i.as_u64().map(|n| n.to_string())))
                .collect();
            if !ids.is_empty() {
                out.push(LiveEvent::Cancelled(ids));
            }
        }
        if let Some(u) = msg.get("usageMetadata") {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            out.push(LiveEvent::Usage {
                input: n("promptTokenCount"),
                output: n("responseTokenCount") + n("thoughtsTokenCount"),
            });
        }
        let known = [
            "setupComplete",
            "sessionResumptionUpdate",
            "goAway",
            "error",
            "serverContent",
            "toolCall",
            "toolCallCancellation",
            "usageMetadata",
            "voiceActivity",
        ];
        if let Some(o) = msg.as_object()
            && o.keys().any(|k| !known.contains(&k.as_str()))
        {
            out.push(LiveEvent::Other(super::protocol::summary(msg, key)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup {
            model: "models/gemini-live-1".into(),
            system: "sys".into(),
            tools: vec![json!({"name": "act", "description": "d", "parameters": {"type": "object"}})],
            thinking: None,
            voice: None,
            silence_ms: 300,
            media_resolution: Some("MEDIA_RESOLUTION_LOW".into()),
            compress_trigger: 20_000,
            compress_target: 12_000,
        }
    }

    #[test]
    fn urls() {
        assert_eq!(
            ws_url(""),
            "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        );
        assert_eq!(
            ws_url("http://127.0.0.1:9/v1beta"),
            "ws://127.0.0.1:9/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        );
    }

    #[test]
    fn the_setup_matches_freefalls() {
        let m = setup_message(&setup(), None);
        let s = &m["setup"];
        assert_eq!(s["model"], "models/gemini-live-1");
        assert_eq!(s["generationConfig"]["responseModalities"], json!(["AUDIO"]));
        assert_eq!(s["generationConfig"]["mediaResolution"], "MEDIA_RESOLUTION_LOW");
        assert!(s["generationConfig"].get("thinkingConfig").is_none(), "no thinking: tools come at once");
        assert_eq!(s["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(s["tools"][0]["functionDeclarations"][0]["name"], "act");
        assert!(s["tools"][0]["functionDeclarations"][0].get("behavior").is_none());
        assert_eq!(
            s["realtimeInputConfig"]["activityHandling"],
            "START_OF_ACTIVITY_INTERRUPTS"
        );
        assert_eq!(
            s["realtimeInputConfig"]["automaticActivityDetection"]["silenceDurationMs"],
            300
        );
        assert_eq!(
            s["contextWindowCompression"],
            json!({"triggerTokens": "20000", "slidingWindow": {"targetTokens": "12000"}})
        );
        assert_eq!(compression(0, 0), json!({"slidingWindow": {}}));
        assert_eq!(compression(10_000, 0)["slidingWindow"]["targetTokens"], "6000");
        assert_eq!(s["sessionResumption"], json!({}));
        assert_eq!(s["inputAudioTranscription"], json!({}));
        let m = setup_message(&setup(), Some("h1"));
        assert_eq!(m["setup"]["sessionResumption"]["handle"], "h1");
    }

    #[test]
    fn inputs_encode() {
        assert_eq!(
            audio_message(&[1, 2, 3])["realtimeInput"]["audio"],
            json!({"mimeType": "audio/pcm;rate=16000", "data": "AQID"})
        );
        assert_eq!(video_message(b"\xff\xd8")["realtimeInput"]["video"]["data"], "/9g=");
        assert_eq!(text_message("hi"), json!({"realtimeInput": {"text": "hi"}}));
        assert_eq!(
            tool_response("c1", "act", &json!({"ok": true})),
            json!({"toolResponse": {"functionResponses": [{"id": "c1", "name": "act", "response": {"ok": true}}]}})
        );
    }

    #[test]
    fn a_spoken_request_then_a_call_then_a_reply() {
        let mut m = BidiMapper::default();
        assert!(m.map(&json!({"setupComplete": {}}), "k").is_empty());
        assert!(m.setup_complete);
        let ev = m.map(&json!({"serverContent": {"inputTranscription": {"text": "open "}}}), "k");
        assert_eq!(
            ev,
            vec![
                LiveEvent::Activity(true),
                LiveEvent::TranscriptIn {
                    text: "open ".into(),
                    final_: false
                }
            ]
        );
        m.map(&json!({"serverContent": {"inputTranscription": {"text": "notepad"}}}), "k");
        let ev = m.map(
            &json!({"toolCall": {"functionCalls": [{"id": "f1", "name": "act", "args": {"lines": ["open \"notepad\""]}}]}}),
            "k",
        );
        assert_eq!(
            ev[0],
            LiveEvent::TranscriptIn {
                text: "open notepad".into(),
                final_: true
            }
        );
        assert_eq!(ev[1], LiveEvent::Activity(false));
        assert_eq!(
            ev[2],
            LiveEvent::ToolCall {
                call_id: "f1".into(),
                name: "act".into(),
                args: json!({"lines": ["open \"notepad\""]})
            }
        );
        let ev = m.map(
            &json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": "AQI="}}]},
                    "outputTranscription": {"text": "Opening"}}}),
            "k",
        );
        assert_eq!(ev, vec![LiveEvent::AudioOut(vec![1, 2]), LiveEvent::TranscriptOut("Opening".into())]);
        let ev = m.map(&json!({"serverContent": {"turnComplete": true}, "usageMetadata": {"promptTokenCount": 10, "responseTokenCount": 3}}), "k");
        assert_eq!(ev, vec![LiveEvent::TurnComplete, LiveEvent::Usage { input: 10, output: 3 }]);
    }

    #[test]
    fn barge_in_cancellation_and_resumption() {
        let mut m = BidiMapper::default();
        let ev = m.map(&json!({"serverContent": {"interrupted": true, "outputTranscription": {"text": "cut"}}}), "k");
        assert_eq!(ev, vec![LiveEvent::Interrupted], "text riding on the interruption is dropped");
        let ev = m.map(&json!({"toolCallCancellation": {"ids": ["f1", "f2"]}}), "k");
        assert_eq!(ev, vec![LiveEvent::Cancelled(vec!["f1".into(), "f2".into()])]);
        m.map(&json!({"sessionResumptionUpdate": {"newHandle": "h9", "resumable": true}}), "k");
        assert_eq!(m.handle.as_deref(), Some("h9"));
        m.map(&json!({"goAway": {"timeLeft": "10s"}}), "k");
        assert!(m.needs_reconnect);
        let ev = m.map(&json!({"voiceActivity": {"type": "ACTIVITY_START"}}), "k");
        assert_eq!(ev, vec![LiveEvent::Activity(true)]);
        let ev = m.map(&json!({"serverContent": {"inputTranscription": {"text": "stop"}}}), "k");
        assert_eq!(ev.len(), 1, "no second start: {ev:?}");
        let ev = m.map(&json!({"serverContent": {"turnComplete": true}}), "k");
        assert_eq!(ev[0], LiveEvent::TranscriptIn { text: "stop".into(), final_: true });
        let ev = m.map(&json!({"somethingNew": {"x": 1}}), "k");
        assert!(matches!(ev[0], LiveEvent::Other(_)));
        let ev = m.map(&json!({"error": {"code": 400, "message": "bad key KEY123456"}}), "KEY123456");
        assert_eq!(ev, vec![LiveEvent::Error("400: bad key [key]".into())]);
    }
}
