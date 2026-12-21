//! Claude CLI `--output-format stream-json` events, pure. One JSON object per
//! line; only what Updraft needs is read, every other event is ignored.

use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
}

impl Usage {
    /// Every input token the model read, cached or not.
    pub fn input_total(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }
    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.output += o.output;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The CLI is up: the model it runs and the tools it has (must be none).
    Init {
        model: String,
        tools: usize,
        mcp: usize,
    },
    /// A piece of the reply as it streams.
    Text(String),
    /// The reply's text is complete (end of the message).
    MessageStop,
    /// End of the turn.
    Result {
        text: String,
        is_error: bool,
        usage: Usage,
        duration_ms: u64,
        ttft_ms: Option<u64>,
    },
    /// A rate limit the account hit (status other than allowed).
    RateLimited(String),
    Ignored,
}

fn u(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

pub fn usage(v: &Value) -> Usage {
    Usage {
        input: u(v, "input_tokens"),
        cache_read: u(v, "cache_read_input_tokens"),
        cache_write: u(v, "cache_creation_input_tokens"),
        output: u(v, "output_tokens"),
    }
}

/// Parse one stdout line. Lines that are not JSON are ignored.
pub fn parse(line: &str) -> Event {
    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
        return Event::Ignored;
    };
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => Event::Init {
            model: v.get("model").and_then(Value::as_str).unwrap_or("").to_string(),
            tools: v.get("tools").and_then(Value::as_array).map_or(0, Vec::len),
            mcp: v.get("mcp_servers").and_then(Value::as_array).map_or(0, Vec::len),
        },
        "stream_event" => {
            let e = &v["event"];
            match e.get("type").and_then(Value::as_str) {
                Some("content_block_delta") if e["delta"]["type"] == "text_delta" => {
                    Event::Text(e["delta"]["text"].as_str().unwrap_or("").to_string())
                }
                Some("message_stop") => Event::MessageStop,
                _ => Event::Ignored,
            }
        }
        "result" => Event::Result {
            text: v.get("result").and_then(Value::as_str).unwrap_or("").to_string(),
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                || v.get("subtype").and_then(Value::as_str).is_some_and(|s| s != "success"),
            usage: usage(&v["usage"]),
            duration_ms: u(&v, "duration_ms"),
            ttft_ms: v.get("ttft_ms").and_then(Value::as_u64),
        },
        "rate_limit_event" => {
            let info = &v["rate_limit_info"];
            let status = info.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "allowed" || status == "allowed_warning" || status.is_empty() {
                Event::Ignored
            } else {
                let kind = info.get("rateLimitType").and_then(Value::as_str).unwrap_or("usage");
                Event::RateLimited(format!("Claude {kind} limit reached ({status})"))
            }
        }
        // The full message repeats the streamed text: never fed twice.
        _ => Event::Ignored,
    }
}

/// Base64 (standard alphabet, padded) for the JPEG in the image block.
pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// One stream-json user message: the frame (if any) then the text.
pub fn user_message(jpeg: Option<&[u8]>, text: &str) -> String {
    let mut content = Vec::new();
    if let Some(j) = jpeg {
        content.push(serde_json::json!({
            "type": "image",
            "source": {"type": "base64", "media_type": "image/jpeg", "data": base64(j)}
        }));
    }
    content.push(serde_json::json!({"type": "text", "text": text}));
    serde_json::json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/stream_click.jsonl");

    #[test]
    fn the_fixture_streams_one_line_and_a_result() {
        let events: Vec<Event> = FIXTURE.lines().map(parse).filter(|e| *e != Event::Ignored).collect();
        assert!(matches!(&events[0], Event::Init { model, tools: 0, mcp: 0 } if model == "claude-haiku-5-5"));
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                Event::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "click #1", "the assistant event is not fed twice");
        assert!(events.contains(&Event::MessageStop));
        let Some(Event::Result {
            text,
            is_error,
            usage,
            duration_ms,
            ttft_ms,
        }) = events.last()
        else {
            panic!("no result: {events:?}");
        };
        assert_eq!(text, "click #1");
        assert!(!is_error);
        assert_eq!(usage.input_total(), 2 + 1030);
        assert_eq!(usage.output, 5);
        assert!(*duration_ms > 0);
        assert!(ttft_ms.is_some());
    }

    #[test]
    fn the_warning_rate_limit_is_not_an_error_but_a_rejection_is() {
        assert_eq!(
            parse(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning"}}"#),
            Event::Ignored
        );
        assert!(matches!(
            parse(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour"}}"#),
            Event::RateLimited(m) if m.contains("five_hour")
        ));
        assert_eq!(parse("not json"), Event::Ignored);
        assert!(matches!(
            parse(r#"{"type":"result","subtype":"error_during_execution","is_error":false,"usage":{}}"#),
            Event::Result { is_error: true, .. }
        ));
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn a_user_message_holds_the_image_then_the_text() {
        let m: Value = serde_json::from_str(&user_message(Some(b"foo"), "hi \"x\"\n")).unwrap();
        assert_eq!(m["type"], "user");
        let c = &m["message"]["content"];
        assert_eq!(c[0]["source"]["data"], "Zm9v");
        assert_eq!(c[0]["source"]["media_type"], "image/jpeg");
        assert_eq!(c[1]["text"], "hi \"x\"\n");
        assert!(!user_message(None, "x").contains("image"));
    }
}
