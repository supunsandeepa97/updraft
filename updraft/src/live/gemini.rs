//! The Gemini Live client over one WebSocket (TLS through Windows' schannel
//! via native-tls), on either of Google's two Live transports:
//!
//! - **BidiGenerateContent** (`bidi.rs`; Freefall's default, used for
//!   `gemini-live-1`): `setup`/`setupComplete`, 300 ms end of speech, low
//!   media resolution, server barge-in with tool-call cancellation, context
//!   compression, and session resumption (`goAway` or a dropped socket: a new
//!   socket, `setup` with the newest handle). Silence is sent only after 5 s
//!   with no audio, so an idle session is not closed.
//! - **Interactions** (`protocol.rs`; the only one `gemini-live-duplex-1`
//!   runs on): `interaction.create`, 100 ms zero-PCM keepalive (the duplex
//!   model stalls, and the session ends after 60 s idle, if the audio stream
//!   ever stops), `interaction.connect` to attach again.
//!
//! One thread owns the socket: it sends what the session queued, reads
//! events with a short timeout and reconnects. The key goes only in the
//! `x-goog-api-key` header, never in the URL, and is redacted from every error.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::bidi::{self, BidiMapper, Setup};
use super::protocol::{self, Mapper};
use super::{LiveBackend, LiveEvent, text_turns};

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

const KEEPALIVE: Duration = Duration::from_millis(100);
const BIDI_KEEPALIVE: Duration = Duration::from_secs(5);
const READ_POLL: Duration = Duration::from_millis(20);

/// Which Live endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Bidi,
    Interactions,
}

impl Transport {
    /// The duplex model runs only on Interactions; everything else on Bidi
    /// (as Freefall). `UPDRAFT_TRANSPORT=interactions|bidi` overrides it.
    pub fn for_model(model: &str) -> Transport {
        match std::env::var("UPDRAFT_TRANSPORT").ok().as_deref() {
            Some("interactions") => return Transport::Interactions,
            Some("bidi") => return Transport::Bidi,
            _ => {}
        }
        if model.contains("duplex") {
            Transport::Interactions
        } else {
            Transport::Bidi
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Transport::Bidi => "bidi",
            Transport::Interactions => "interactions",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Opts {
    pub model: String,
    pub base_url: String,
    pub thinking: Option<String>,
    pub voice: Option<String>,
    pub transport: Transport,
    /// Context compression trigger in tokens (0: the server default).
    pub compress_trigger: u64,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            model: super::DEFAULT_MODEL.into(),
            base_url: protocol::DEFAULT_BASE_URL.into(),
            // No thinking level: with one set, tool calls go to background
            // reasoning and never arrived in testing (see DEFAULT_MODEL).
            thinking: None,
            voice: None,
            transport: Transport::for_model(super::DEFAULT_MODEL),
            compress_trigger: bidi::COMPRESS_TRIGGER,
        }
    }
}

/// The wire format of one transport, and its mapper state.
enum Wire {
    Interactions(Mapper),
    Bidi { m: BidiMapper, setup: Setup },
}

impl Wire {
    fn new(opts: &Opts, system: &str, tools: &[Value]) -> Wire {
        match opts.transport {
            Transport::Interactions => Wire::Interactions(Mapper::default()),
            Transport::Bidi => Wire::Bidi {
                m: BidiMapper::default(),
                setup: Setup {
                    model: opts.model.clone(),
                    system: system.to_string(),
                    tools: tools.to_vec(),
                    thinking: opts.thinking.clone(),
                    voice: opts.voice.clone(),
                    silence_ms: 300,
                    media_resolution: Some("MEDIA_RESOLUTION_LOW".into()),
                    compress_trigger: opts.compress_trigger,
                    compress_target: 0,
                },
            },
        }
    }
    fn url(&self, base: &str) -> String {
        match self {
            Wire::Interactions(_) => protocol::ws_url(base),
            Wire::Bidi { .. } => bidi::ws_url(base),
        }
    }
    fn keepalive(&self) -> bool {
        matches!(self, Wire::Interactions(_))
    }
    /// The message that resumes the session on a new socket.
    fn resume(&self) -> Result<String, String> {
        match self {
            Wire::Interactions(m) => {
                let id = m
                    .interaction_id
                    .clone()
                    .ok_or("the Live connection dropped before it was set up")?;
                Ok(protocol::connect_event(&id).to_string())
            }
            Wire::Bidi { m, setup } => {
                let h = m
                    .handle
                    .clone()
                    .ok_or("the Live connection dropped before Gemini gave a resumption handle")?;
                Ok(bidi::setup_message(setup, Some(&h)).to_string())
            }
        }
    }
    fn decode(&self, raw: &str) -> Result<Vec<Value>, String> {
        match self {
            Wire::Interactions(_) => protocol::decode(raw),
            Wire::Bidi { .. } => {
                let v: Value = serde_json::from_str(raw).map_err(|e| format!("bad JSON from Gemini Live: {e}"))?;
                Ok(if v.is_object() { vec![v] } else { vec![] })
            }
        }
    }
    fn map(&mut self, ev: &Value, key: &str) -> Vec<LiveEvent> {
        match self {
            Wire::Interactions(m) => m.map(ev, key),
            Wire::Bidi { m, .. } => m.map(ev, key),
        }
    }
    /// One message during setup: Ok(true) when the session is ready.
    fn ready(&mut self, ev: &Value, key: &str, early: &mut Vec<LiveEvent>) -> Result<bool, String> {
        match self {
            Wire::Interactions(m) => match ev.get("event_type").and_then(Value::as_str) {
                Some("error") => Err(format!("Gemini Live setup error: {}", protocol::error_text(ev, key))),
                Some("interaction.created" | "interaction.connected") => {
                    m.map(ev, key);
                    Ok(true)
                }
                _ => {
                    early.extend(m.map(ev, key));
                    Ok(false)
                }
            },
            Wire::Bidi { m, .. } => {
                if ev.get("error").is_some() {
                    return Err(format!(
                        "Gemini Live setup error: {}",
                        protocol::error_text(ev, key)
                    ));
                }
                let evs = m.map(ev, key);
                if m.setup_complete {
                    m.setup_complete = false;
                    early.extend(evs);
                    return Ok(true);
                }
                early.extend(evs);
                Ok(false)
            }
        }
    }
    fn take_reconnect(&mut self) -> bool {
        let flag = match self {
            Wire::Interactions(m) => &mut m.needs_reconnect,
            Wire::Bidi { m, .. } => &mut m.needs_reconnect,
        };
        std::mem::replace(flag, false)
    }
    fn audio(&self, pcm: &[u8]) -> String {
        match self {
            Wire::Interactions(_) => protocol::audio_event(pcm).to_string(),
            Wire::Bidi { .. } => bidi::audio_message(pcm).to_string(),
        }
    }
}

/// The encoders the session uses (no mapper state: shared with the owner thread by value).
#[derive(Debug, Clone, Copy)]
struct Enc(Transport);

impl Enc {
    fn audio(self, pcm: &[u8]) -> String {
        match self.0 {
            Transport::Interactions => protocol::audio_event(pcm).to_string(),
            Transport::Bidi => bidi::audio_message(pcm).to_string(),
        }
    }
    fn video(self, jpeg: &[u8]) -> String {
        match self.0 {
            Transport::Interactions => protocol::video_event(jpeg).to_string(),
            Transport::Bidi => bidi::video_message(jpeg).to_string(),
        }
    }
    fn text(self, text: &str) -> String {
        match self.0 {
            Transport::Interactions => protocol::text_event(text).to_string(),
            Transport::Bidi => bidi::text_message(text).to_string(),
        }
    }
    /// Bidi only: a `clientContent` user turn (`turn_complete` false: no reply asked).
    fn context(self, text: &str, turn_complete: bool) -> Option<String> {
        match self.0 {
            Transport::Interactions => None,
            Transport::Bidi => Some(bidi::client_text(text, turn_complete).to_string()),
        }
    }
    fn tool_result(self, call_id: &str, name: &str, result: &Value) -> String {
        match self.0 {
            Transport::Interactions => protocol::function_result_event(call_id, name, result).to_string(),
            Transport::Bidi => bidi::tool_response(call_id, name, result).to_string(),
        }
    }
}

enum Out {
    Audio(String),
    Json(String),
    Close,
}

pub struct GeminiBackend {
    model: String,
    enc: Enc,
    out: Sender<Out>,
    events: Mutex<Receiver<LiveEvent>>,
    closed: Arc<AtomicBool>,
    /// Warm (pre-connected, not in use): no keepalive silence goes out.
    idle: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
    pub frames_sent: AtomicUsize,
    pub dropped_text: AtomicUsize,
    /// Legs attached again after a drop (tests read it).
    #[cfg_attr(not(test), allow(dead_code))]
    pub reconnects: Arc<AtomicUsize>,
}

fn io_quiet(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

fn tcp(ws: &Ws) -> Option<&TcpStream> {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => Some(s),
        MaybeTlsStream::NativeTls(s) => Some(s.get_ref()),
        _ => None,
    }
}
/// Open the socket and do the TLS and WebSocket handshakes.
fn open(url: &str, key: &str) -> Result<Ws, String> {
    let mut req = url.into_client_request().map_err(|e| format!("bad Live URL: {e}"))?;
    req.headers_mut().insert(
        "x-goog-api-key",
        HeaderValue::from_str(key)
            .map_err(|_| "the stored Gemini key has characters a header cannot carry".to_string())?,
    );
    let host = req.uri().host().unwrap_or("").to_string();
    let port = req
        .uri()
        .port_u16()
        .unwrap_or(if url.starts_with("wss://") { 443 } else { 80 });
    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot find {host}: {e}"))?
        .next()
        .ok_or(format!("cannot find {host}"))?;
    let stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| format!("cannot reach {host}: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    match tungstenite::client_tls_with_config(req, stream, None, None) {
        Ok((ws, _)) => Ok(ws),
        Err(tungstenite::HandshakeError::Failure(e)) => Err(handshake_error(e, key)),
        Err(tungstenite::HandshakeError::Interrupted(_)) => Err("the Live handshake was interrupted".into()),
    }
}

fn handshake_error(e: tungstenite::Error, key: &str) -> String {
    let text = match e {
        tungstenite::Error::Http(resp) => {
            let code = resp.status().as_u16();
            let body = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).to_string())
                .unwrap_or_default();
            let body: String = body
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(240)
                .collect();
            let hint = match code {
                400 | 401 | 403 => {
                    " Gemini refused the key or the request; check it, or store a new one with `updraft.exe --set-gemini-key`."
                }
                404 => " The Live model or endpoint was not found (check live_model in config.toml).",
                429 => " Gemini says too many requests or no quota left.",
                _ => "",
            };
            format!(
                "Gemini Live refused the connection (HTTP {code}){}{hint}",
                if body.is_empty() {
                    String::new()
                } else {
                    format!(": {body}")
                }
            )
        }
        tungstenite::Error::Tls(t) => format!("TLS with Gemini failed: {t}"),
        other => format!("Gemini Live connection failed: {other}"),
    };
    protocol::redact(&text, key)
}

/// Google's close reasons are cut at 123 bytes ("head to: h"); the common
/// ones get a plain sentence that says what to do instead.
pub(crate) fn plain_close(code: u16, reason: &str) -> Option<String> {
    let r = reason.to_ascii_lowercase();
    if (r.contains("quota") || r.contains("resource_exhausted") || code == 1011 && r.contains("exceeded"))
        && !cfg!(feature = "claude")
    {
        return Some(
            "Gemini key out of quota: Google refused Live for this model for now (too many tokens a minute, or a daily limit). \
             Wait a minute and try again; a daily limit resets the next day, or turn on billing for the key at aistudio.google.com."
                .into(),
        );
    }
    if r.contains("quota") || r.contains("resource_exhausted") || code == 1011 && r.contains("exceeded") {
        return Some(
            "Gemini key out of quota: Google refused Live for this model (its limit is used up). \
             A daily free-tier limit resets about 1:30 pm Sri Lanka time; or turn on billing for the key at aistudio.google.com. \
             Typed tasks (Ctrl+Space) still work."
                .into(),
        );
    }
    if r.contains("api key") || r.contains("permission") || code == 1008 {
        return Some(
            "Gemini refused the key: it may be wrong or revoked; store a new one with the tray's \"Gemini API key...\" (or updraft.exe --set-gemini-key)."
                .into(),
        );
    }
    None
}

#[cfg(test)]
mod close_tests {
    #[test]
    fn quota_close_reads_plainly() {
        let m = super::plain_close(1011, "You exceeded your current quota, please check your plan and billing details. For more information on this error, head to: h").unwrap();
        assert!(m.contains("out of quota"));
        assert_eq!(m.contains("Ctrl+Space"), cfg!(feature = "claude"), "no typed fallback without Claude");
        assert!(super::plain_close(1000, "bye").is_none());
    }
}

fn send(ws: &mut Ws, text: String) -> Result<(), tungstenite::Error> {
    ws.send(Message::text(text))
}

/// Read until the session is ready (`interaction.created`/`connected`, or
/// `setupComplete`); other early events are mapped and kept for the session.
fn await_ready(ws: &mut Ws, wire: &mut Wire, key: &str, early: &mut Vec<LiveEvent>) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if io_quiet(&e) => continue,
            Err(e) => return Err(protocol::redact(&format!("Gemini Live closed during setup: {e}"), key)),
        };
        let raw = match msg {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(f) => {
                if let Some(plain) = f.as_ref().and_then(|f| plain_close(u16::from(f.code), &f.reason)) {
                    return Err(plain);
                }
                let why = f
                    .map(|f| format!(" (code {}, {})", u16::from(f.code), f.reason))
                    .unwrap_or_default();
                return Err(protocol::redact(&format!("Gemini Live closed during setup{why}"), key));
            }
            _ => continue,
        };
        for ev in wire.decode(&raw)? {
            if wire.ready(&ev, key, early)? {
                return Ok(());
            }
        }
    }
    Err("Gemini Live did not answer within 30 s".into())
}

impl GeminiBackend {
    /// Connect and set the session up (blocking, up to ~40 s).
    pub fn connect(key: &str, opts: &Opts, system: &str, tools: &[Value]) -> Result<GeminiBackend, String> {
        let mut wire = Wire::new(opts, system, tools);
        let url = wire.url(&opts.base_url);
        let mut ws = open(&url, key)?;
        let mut early = Vec::new();
        let first = match &wire {
            Wire::Interactions(_) => protocol::create_event(
                &opts.model,
                system,
                tools,
                opts.thinking.as_deref(),
                opts.voice.as_deref(),
            )
            .to_string(),
            Wire::Bidi { setup, .. } => bidi::setup_message(setup, None).to_string(),
        };
        send(&mut ws, first).map_err(|e| protocol::redact(&format!("Gemini Live: {e}"), key))?;
        await_ready(&mut ws, &mut wire, key, &mut early)?;
        if let Some(t) = tcp(&ws) {
            let _ = t.set_read_timeout(Some(READ_POLL));
        }
        let (out_tx, out_rx) = channel();
        let (ev_tx, ev_rx) = channel();
        for e in early {
            let _ = ev_tx.send(e);
        }
        let closed = Arc::new(AtomicBool::new(false));
        let idle = Arc::new(AtomicBool::new(false));
        let reconnects = Arc::new(AtomicUsize::new(0));
        let (c2, r2, key2, i2) = (closed.clone(), reconnects.clone(), key.to_string(), idle.clone());
        let thread = std::thread::Builder::new()
            .name("updraft-gemini".into())
            .spawn(move || owner(ws, url, key2, wire, out_rx, ev_tx, c2, r2, i2))
            .map_err(|e| format!("Live thread: {e}"))?;
        Ok(GeminiBackend {
            model: opts.model.clone(),
            enc: Enc(opts.transport),
            out: out_tx,
            events: Mutex::new(ev_rx),
            closed,
            idle,
            thread: Mutex::new(Some(thread)),
            frames_sent: AtomicUsize::new(0),
            dropped_text: AtomicUsize::new(0),
            reconnects,
        })
    }

    /// Warm and unused (true): the socket stays set up and sends nothing,
    /// not even keepalive silence. False: in use again.
    pub fn set_idle(&self, on: bool) {
        self.idle.store(on, Ordering::SeqCst);
    }

    /// The socket is closed (by us, the server, or a failed resume).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn queue(&self, o: Out) -> Result<(), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("Gemini Live is not connected".into());
        }
        self.out.send(o).map_err(|_| "Gemini Live is not connected".to_string())
    }
}

/// The socket owner: send, keep alive, read, reconnect.
#[allow(clippy::too_many_arguments)]
fn owner(
    mut ws: Ws,
    url: String,
    key: String,
    mut wire: Wire,
    out: Receiver<Out>,
    events: Sender<LiveEvent>,
    closed: Arc<AtomicBool>,
    reconnects: Arc<AtomicUsize>,
    idle: Arc<AtomicBool>,
) {
    let silence = wire.audio(&vec![0u8; (super::IN_RATE / 10) as usize * 2]);
    let mut last_audio = Instant::now();
    let emit = |evs: Vec<LiveEvent>| {
        for e in evs {
            let _ = events.send(e);
        }
    };
    loop {
        // Outbound first: the queue never waits behind a read.
        let mut closing = false;
        loop {
            match out.try_recv() {
                Ok(Out::Audio(s)) => {
                    last_audio = Instant::now();
                    let _ = send(&mut ws, s);
                }
                Ok(Out::Json(s)) => {
                    let _ = send(&mut ws, s);
                }
                Ok(Out::Close) | Err(TryRecvError::Disconnected) => {
                    closing = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if closing || closed.load(Ordering::SeqCst) {
            closed.store(true, Ordering::SeqCst);
            if wire.keepalive() {
                let _ = send(&mut ws, protocol::complete_event().to_string());
            }
            let _ = ws.close(None);
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end && ws.read().is_ok() {}
            let _ = events.send(LiveEvent::Closed);
            return;
        }
        // Interactions: zero PCM every 100 ms whenever the mic is quiet. Bidi:
        // only after 5 s without any audio (no mic), so the server's idle
        // timer never closes the session (Freefall sends a frame for that).
        let every = if wire.keepalive() { KEEPALIVE } else { BIDI_KEEPALIVE };
        if last_audio.elapsed() >= every && !idle.load(Ordering::SeqCst) {
            last_audio = Instant::now();
            let _ = send(&mut ws, silence.clone());
        }
        let lost = match ws.read() {
            Ok(Message::Text(t)) => {
                handle(&t, &mut wire, &key, &emit);
                false
            }
            Ok(Message::Binary(b)) => {
                handle(&String::from_utf8_lossy(&b), &mut wire, &key, &emit);
                false
            }
            Ok(Message::Close(_)) => true,
            Ok(_) => false,
            Err(e) if io_quiet(&e) => false,
            Err(_) => true,
        };
        if wire.take_reconnect() || lost {
            match reconnect(&url, &key, &mut wire) {
                Ok((new_ws, early)) => {
                    ws = new_ws;
                    reconnects.fetch_add(1, Ordering::SeqCst);
                    emit(early);
                }
                Err(e) => {
                    closed.store(true, Ordering::SeqCst);
                    let _ = events.send(LiveEvent::Error(protocol::redact(&e, &key)));
                    let _ = events.send(LiveEvent::Closed);
                    return;
                }
            }
        }
    }
}

fn handle(raw: &str, wire: &mut Wire, key: &str, emit: &impl Fn(Vec<LiveEvent>)) {
    match wire.decode(raw) {
        Ok(evs) => {
            for ev in evs {
                emit(wire.map(&ev, key));
            }
        }
        Err(e) => emit(vec![LiveEvent::Error(e)]),
    }
}

/// Attach again to the same session on a new socket (three tries).
fn reconnect(url: &str, key: &str, wire: &mut Wire) -> Result<(Ws, Vec<LiveEvent>), String> {
    let resume = wire.resume()?;
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500 * attempt));
        }
        let r = open(url, key).and_then(|mut ws| {
            send(&mut ws, resume.clone()).map_err(|e| format!("{e}"))?;
            let mut early = Vec::new();
            await_ready(&mut ws, wire, key, &mut early)?;
            if let Some(t) = tcp(&ws) {
                let _ = t.set_read_timeout(Some(READ_POLL));
            }
            Ok((ws, early))
        });
        match r {
            Ok(x) => return Ok(x),
            Err(e) => last = e,
        }
    }
    Err(format!("the Live connection dropped and could not be resumed: {last}"))
}

impl LiveBackend for GeminiBackend {
    fn name(&self) -> String {
        format!("gemini:{} ({})", self.model, self.enc.0.as_str())
    }
    fn full_duplex(&self) -> bool {
        self.enc.0 == Transport::Interactions && !text_turns(&self.model)
    }
    fn max_fps(&self) -> f64 {
        1.0
    }
    fn send_audio(&self, pcm: &[u8]) -> Result<(), String> {
        if pcm.is_empty() {
            return Ok(());
        }
        self.queue(Out::Audio(self.enc.audio(pcm)))
    }
    fn send_frame(&self, jpeg: &[u8]) -> Result<(), String> {
        self.queue(Out::Json(self.enc.video(jpeg)))?;
        self.frames_sent.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn send_text(&self, text: &str) -> Result<bool, String> {
        if text.is_empty() {
            return Ok(false);
        }
        if self.full_duplex() {
            // The duplex model takes no text turns.
            self.dropped_text.fetch_add(1, Ordering::SeqCst);
            return Ok(false);
        }
        self.queue(Out::Json(self.enc.text(text)))?;
        Ok(true)
    }
    fn send_context(&self, text: &str, respond: bool) -> Result<bool, String> {
        if text.is_empty() || self.full_duplex() {
            return self.send_text(text).map(|_| false);
        }
        // UPDRAFT_CONTEXT=client|realtime picks the message (test aid).
        let how = std::env::var("UPDRAFT_CONTEXT").unwrap_or_default();
        if respond && how != "client" {
            return self.send_text(text);
        }
        match self.enc.context(text, respond) {
            Some(m) => {
                self.queue(Out::Json(m))?;
                Ok(true)
            }
            None => Ok(false),
        }
    }
    fn send_tool_result(&self, call_id: &str, name: &str, result: &Value) -> Result<(), String> {
        self.queue(Out::Json(self.enc.tool_result(call_id, name, result)))
    }
    fn recv(&self, timeout: Duration) -> Option<LiveEvent> {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .recv_timeout(timeout)
            .ok()
    }
    fn close(&self) {
        let _ = self.out.send(Out::Close);
        self.closed.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = t.join();
        }
    }
}

impl Drop for GeminiBackend {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;
    use tungstenite::handshake::server::{Request, Response};

    fn read_json(ws: &mut WebSocket<TcpStream>) -> Value {
        loop {
            match ws.read().unwrap() {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    // Skip the keepalive audio.
                    if v["event_type"] != "input.audio.append" {
                        return v;
                    }
                }
                _ => continue,
            }
        }
    }

    /// The real client against a scripted loopback server: create/created,
    /// a batched string-argument call, a result, a reconnect asked by the
    /// server, the same call id sent again, and interaction.complete on close.
    #[test]
    fn the_client_speaks_the_protocol_to_a_loopback_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            // Leg 1.
            let (s, _) = listener.accept().unwrap();
            let mut hdr = (String::new(), String::new());
            let mut ws = tungstenite::accept_hdr(s, |req: &Request, resp: Response| {
                hdr = (
                    req.uri().to_string(),
                    req.headers()
                        .get("x-goog-api-key")
                        .map(|v| v.to_str().unwrap().to_string())
                        .unwrap_or_default(),
                );
                Ok(resp)
            })
            .unwrap();
            let create = read_json(&mut ws);
            seen.push(create.clone());
            ws.send(Message::text(
                json!({"events": [
                    {"event_type": "interaction.created", "interaction_id": "int-1"},
                ]})
                .to_string(),
            ))
            .unwrap();
            ws.send(Message::text(json!({"events": [
                {"event_type": "output.transcript.start", "transcript_id": "u", "source": "user"},
                {"event_type": "function_call", "call_id": "c1", "name": "act", "arguments": "{\"lines\":[\"press enter\"]}"}
            ]}).to_string())).unwrap();
            let result = read_json(&mut ws);
            seen.push(result);
            // A zero-PCM keepalive arrives without any audio being sent.
            let mut keepalive = false;
            for _ in 0..20 {
                if let Message::Text(t) = ws.read().unwrap() {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["event_type"] == "input.audio.append" {
                        keepalive = true;
                        break;
                    }
                }
            }
            ws.send(Message::text(
                json!({"event_type": "interaction.requires_reconnection"}).to_string(),
            ))
            .unwrap();
            // Leg 2: the client attaches again.
            let (s, _) = listener.accept().unwrap();
            let mut ws2 = tungstenite::accept(s).unwrap();
            let connect = read_json(&mut ws2);
            seen.push(connect);
            ws2.send(Message::text(
                json!({"event_type": "interaction.connected", "interaction_id": "int-1"}).to_string(),
            ))
            .unwrap();
            ws2.send(Message::text(json!({"event_type": "function_call", "call_id": "c1", "name": "act", "arguments": {"lines": ["press enter"]}}).to_string())).unwrap();
            let complete = read_json(&mut ws2);
            seen.push(complete);
            (hdr, seen, keepalive)
        });
        let opts = Opts {
            base_url: format!("http://127.0.0.1:{port}/v1beta"),
            model: "gemini-live-duplex-1".into(),
            transport: Transport::Interactions,
            ..Opts::default()
        };
        let b = GeminiBackend::connect("TESTKEY-0123456789", &opts, "sys", &crate::live::tools::tools()).unwrap();
        let mut evs = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while evs.len() < 2 && Instant::now() < end {
            if let Some(e) = b.recv(Duration::from_millis(50)) {
                evs.push(e);
            }
        }
        assert_eq!(evs[0], LiveEvent::Activity(true));
        assert_eq!(
            evs[1],
            LiveEvent::ToolCall {
                call_id: "c1".into(),
                name: "act".into(),
                args: json!({"lines": ["press enter"]})
            }
        );
        b.send_tool_result("c1", "act", &json!({"ok": true})).unwrap();
        // After the reconnect the server resends c1.
        let mut again = None;
        let end = Instant::now() + Duration::from_secs(10);
        while again.is_none() && Instant::now() < end {
            if let Some(e @ LiveEvent::ToolCall { .. }) = b.recv(Duration::from_millis(50)) {
                again = Some(e);
            }
        }
        assert_eq!(
            again,
            Some(evs[1].clone()),
            "the resent call reaches the agent, which dedupes it"
        );
        assert_eq!(b.reconnects.load(Ordering::SeqCst), 1);
        assert!(!b.send_text("note").unwrap(), "duplex: no text turns");
        b.close();
        let ((uri, key), seen, keepalive) = server.join().unwrap();
        assert_eq!(uri, "/v1beta/interactions/live", "the key is never in the URL");
        assert_eq!(key, "TESTKEY-0123456789");
        assert_eq!(seen[0]["event_type"], "interaction.create");
        assert_eq!(seen[0]["store"], false);
        assert_eq!(seen[0]["tools"].as_array().unwrap().len(), 8);
        assert_eq!(seen[1]["event_type"], "function_result");
        assert_eq!(seen[1]["call_id"], "c1");
        assert!(keepalive, "silence keeps the audio stream going");
        assert_eq!(seen[2], json!({"event_type": "interaction.connect", "id": "int-1"}));
        assert_eq!(seen[3]["event_type"], "interaction.complete");
    }

    fn read_bidi(ws: &mut WebSocket<TcpStream>) -> Value {
        loop {
            if let Message::Text(t) = ws.read().unwrap() {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v.pointer("/realtimeInput/audio").is_none() {
                    return v;
                }
            }
        }
    }

    /// BidiGenerateContent against a loopback server: setup/setupComplete,
    /// a call and its toolResponse, a resumption handle, goAway, a new
    /// socket that resumes with that handle, and no 100 ms zero-PCM keepalive.
    #[test]
    fn the_bidi_client_resumes_with_the_handle_after_go_away() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let (s, _) = listener.accept().unwrap();
            let mut uri = String::new();
            let mut ws = tungstenite::accept_hdr(s, |req: &Request, resp: Response| {
                uri = req.uri().to_string();
                Ok(resp)
            })
            .unwrap();
            seen.push(read_bidi(&mut ws));
            ws.send(Message::text(json!({"setupComplete": {}}).to_string())).unwrap();
            ws.send(Message::text(json!({"sessionResumptionUpdate": {"newHandle": "H1", "resumable": true}}).to_string()))
                .unwrap();
            ws.send(Message::text(json!({"toolCall": {"functionCalls": [{"id": "f1", "name": "act", "args": {"lines": ["press enter"]}}]}}).to_string()))
                .unwrap();
            seen.push(read_bidi(&mut ws));
            ws.send(Message::text(json!({"goAway": {"timeLeft": "1s"}}).to_string())).unwrap();
            let (s, _) = listener.accept().unwrap();
            let mut ws2 = tungstenite::accept(s).unwrap();
            seen.push(read_bidi(&mut ws2));
            ws2.send(Message::text(json!({"setupComplete": {}}).to_string())).unwrap();
            ws2.send(Message::text(json!({"serverContent": {"outputTranscription": {"text": "done"}}}).to_string()))
                .unwrap();
            // Any audio arriving now would be a keepalive: Bidi sends none.
            let _ = ws2.get_mut().set_read_timeout(Some(Duration::from_millis(400)));
            let mut audio = 0;
            while let Ok(m) = ws2.read() {
                if let Message::Text(t) = m
                    && t.contains("realtimeInput")
                {
                    audio += 1;
                }
            }
            (uri, seen, audio)
        });
        let opts = Opts {
            base_url: format!("http://127.0.0.1:{port}/v1beta"),
            model: "gemini-live-1".into(),
            transport: Transport::Bidi,
            ..Opts::default()
        };
        let b = GeminiBackend::connect("TESTKEY-0123456789", &opts, "sys", &crate::live::tools::tools()).unwrap();
        assert!(!b.full_duplex());
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while got.is_empty() && Instant::now() < end {
            if let Some(e @ LiveEvent::ToolCall { .. }) = b.recv(Duration::from_millis(50)) {
                got.push(e);
            }
        }
        b.send_tool_result("f1", "act", &json!({"ok": true})).unwrap();
        let mut said = None;
        let end = Instant::now() + Duration::from_secs(10);
        while said.is_none() && Instant::now() < end {
            if let Some(LiveEvent::TranscriptOut(t)) = b.recv(Duration::from_millis(50)) {
                said = Some(t);
            }
        }
        assert_eq!(said.as_deref(), Some("done"));
        assert_eq!(b.reconnects.load(Ordering::SeqCst), 1);
        let (uri, seen, audio) = server.join().unwrap();
        b.close();
        assert!(uri.ends_with("GenerativeService.BidiGenerateContent"), "{uri}");
        assert_eq!(seen[0]["setup"]["model"], "models/gemini-live-1");
        assert_eq!(seen[0]["setup"]["sessionResumption"], json!({}));
        assert_eq!(seen[1]["toolResponse"]["functionResponses"][0]["id"], "f1");
        assert_eq!(seen[2]["setup"]["sessionResumption"]["handle"], "H1");
        assert_eq!(audio, 0, "no keepalive on Bidi");
        assert_eq!(
            got[0],
            LiveEvent::ToolCall {
                call_id: "f1".into(),
                name: "act".into(),
                args: json!({"lines": ["press enter"]})
            }
        );
    }

    #[test]
    fn a_refused_handshake_names_the_status_and_hides_the_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let body = "API key SECRET-KEY-XYZ-123 not valid";
            let _ = write!(
                s,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        });
        let opts = Opts {
            base_url: format!("http://127.0.0.1:{port}/v1beta"),
            ..Opts::default()
        };
        let e = GeminiBackend::connect("SECRET-KEY-XYZ-123", &opts, "", &[])
            .err()
            .unwrap();
        assert!(e.contains("HTTP 403"), "{e}");
        assert!(!e.contains("SECRET-KEY-XYZ-123"), "{e}");
    }

    /// schannel works with this toolchain: a TLS handshake with a public
    /// host (not Google, no key) ends in an HTTP answer, not a TLS error.
    #[test]
    #[ignore = "network"]
    fn tls_smoke() {
        let e = open("wss://index.crates.io/", "x-test").err().unwrap_or_default();
        assert!(e.contains("HTTP"), "{e}");
    }
}
