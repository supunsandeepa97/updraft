//! Live mode (v2): a Skydive-style always-on session. One realtime model
//! (Gemini Live) hears the user, watches the screen as video and talks back;
//! its function calls become Updraft command lines that run through exactly
//! the same gate, risk floor, block-list and loop guards as Claude's lines.
//! Bigger multi-step jobs are handed to the v1 Claude CLI task loop.
//!
//! ```text
//!  mic (WASAPI) ─► 16 kHz PCM16 ─┐
//!  WGC frames ─► change-gated,   ├─► LiveBackend (Gemini Live / scripted fake)
//!  ≤1 fps, block-list checked ───┘        │ function calls        │ voice, transcripts
//!                                         ▼                       ▼
//!                       act / find / check / draw / say / task   speaker (24 kHz), overlay
//!                         │ @"target" -> #N (UIA) or X Y (vision)
//!                         └─► Runner: gate -> risk floor -> confirm pill -> execute
//! ```
//!
//! Ported from Freefall's Python Live mode: `live/interactions.py` (wire
//! protocol, `protocol.rs` + `gemini.rs`), `live/agent.rs` (tools, barge-in,
//! stop words, call-id dedupe, delegation: `agent.rs`, `tools.rs`,
//! `stop.rs`), `live/resolve.py` (`resolve.rs`), `live/fake.py` (`fake.rs`),
//! `live/base.py` (`audio.rs` resampler) and the frame pacing of
//! `live/agent.py` / `providers/gemini_live.py` (`pacing.rs`).

pub mod agent;
pub mod audio;
pub mod bidi;
pub mod coach;
pub mod fake;
pub mod job;
pub mod pacing;
pub mod protocol;
pub mod resolve;
pub mod stop;
pub mod tools;
pub mod warm;

#[cfg(windows)]
pub mod creds;
#[cfg(windows)]
pub mod gemini;
#[cfg(windows)]
pub mod ground;
#[cfg(windows)]
pub mod probe;
#[cfg(windows)]
pub mod session;

use std::time::Duration;

use serde_json::Value;

/// Mic audio the model takes: 16 kHz mono PCM16LE.
pub const IN_RATE: u32 = 16_000;
/// The model's voice: 24 kHz mono PCM16LE.
pub const OUT_RATE: u32 = 24_000;
/// Default Live model: gemini-4-live on BidiGenerateContent (text turns for
/// typed requests, server barge-in). On the free tier it has no daily request
/// cap listed, only 65,000 tokens a minute (docs/FREE-REALTIME-VOICE-RESEARCH.md);
/// tested 21-22 Dec 2026 with tools, `--live-probe` and the coaching evals.
/// gemini-live-1 (Freefall's default) has a small daily cap on the free tier.
/// gemini-live-duplex-1 (and any model with a thinking level set) only calls
/// tools in the background and in tests never called one: it only said it had.
pub const DEFAULT_MODEL: &str = "gemini-4-live";
/// Models on the same protocol that accept text turns and send `output.interrupted`.
pub const TEXT_TURN_MODELS: &[&str] = &["gemini-live-1", "gemini-4-live"];
/// Screen frames: at most this many pixels on the longest edge.
pub const MAX_EDGE: u32 = 1280;
/// The generic credential that holds the Gemini API key.
pub const KEY_TARGET: &str = "Updraft/GEMINI_API_KEY";

/// Whether a model takes text turns (gemini-live-1) or is full duplex.
pub fn text_turns(model: &str) -> bool {
    TEXT_TURN_MODELS.iter().any(|m| model.starts_with(m))
}

/// One thing that happened in the live session.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    /// The user's words; `final_` carries the whole utterance.
    TranscriptIn {
        text: String,
        final_: bool,
    },
    /// The agent's words (a delta).
    TranscriptOut(String),
    /// The agent's voice: 24 kHz mono PCM16LE.
    AudioOut(Vec<u8>),
    ToolCall {
        call_id: String,
        name: String,
        args: Value,
    },
    /// The server cut the agent's reply (gemini-live-1 only).
    Interrupted,
    /// The server cancelled these running tool calls (Bidi: the user talked over them).
    Cancelled(Vec<String>),
    /// The user started (true) or stopped (false) talking.
    Activity(bool),
    TurnComplete,
    /// Token usage since the last report (thinking tokens on duplex).
    Usage {
        input: u64,
        output: u64,
    },
    Error(String),
    /// An event the mapper does not use (its type and a short summary,
    /// audio/video data stripped): logged so protocol changes show up.
    Other(String),
    Closed,
}

/// One persistent realtime session. Sends are `&self` and thread-safe; the
/// session is opened by the backend's constructor.
pub trait LiveBackend: Send + Sync {
    fn name(&self) -> String;
    /// Listens while it talks and sends no `interrupted`: the agent does barge-in.
    fn full_duplex(&self) -> bool;
    /// Frames per second the provider accepts.
    fn max_fps(&self) -> f64;
    /// Changed frames per second just after an action (never above what the provider accepts).
    fn burst_fps(&self) -> f64 {
        self.max_fps()
    }
    /// 16 kHz mono PCM16LE.
    fn send_audio(&self, pcm: &[u8]) -> Result<(), String>;
    /// One JPEG screen frame (long edge at most `MAX_EDGE`).
    fn send_frame(&self, jpeg: &[u8]) -> Result<(), String>;
    /// A text turn; Ok(false) when the model takes none (duplex) and it was dropped.
    fn send_text(&self, text: &str) -> Result<bool, String>;
    /// Context from Updraft (a delegated job's progress): `respond` true asks
    /// the model to answer it (it speaks); false only adds it to what the
    /// model knows. Ok(false) when it was dropped (no text turns).
    fn send_context(&self, text: &str, respond: bool) -> Result<bool, String> {
        if respond { self.send_text(text) } else { Ok(false) }
    }
    fn send_tool_result(&self, call_id: &str, name: &str, result: &Value) -> Result<(), String>;
    /// The next event, or None after `timeout`.
    fn recv(&self, timeout: Duration) -> Option<LiveEvent>;
    fn close(&self);
}

#[cfg(test)]
mod session_test;
