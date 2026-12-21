//! `%USERPROFILE%\Updraft\config.toml` (or `UPDRAFT_HOME`): model, mode, limits and the block-list.
//!
//! Only a small TOML subset is read (no new dependency): `key = value` lines
//! with strings, integers, booleans and one-line or multi-line string arrays.
//! Unknown keys are ignored; a bad value keeps the default and is reported.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// SendInput and UIA patterns; the real pointer moves.
    Drive,
    /// Never acts: numbered marks and step text on the overlay.
    Guide,
    /// Plans and shows each line, does nothing.
    DryRun,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "drive" => Some(Mode::Drive),
            "guide" => Some(Mode::Guide),
            "dry-run" | "dryrun" | "dry_run" => Some(Mode::DryRun),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Drive => "drive",
            Mode::Guide => "guide",
            Mode::DryRun => "dry-run",
        }
    }
}

pub const DEFAULT_BLOCK_LIST: &[&str] = &[
    "1Password",
    "Bitwarden",
    "KeePass",
    "*bank*",
    "*HNB*",
    "*Sampath*",
    "*Commercial Bank*",
    "*Seylan*",
    "*NDB*",
    "*DFCC*",
    "*Nations Trust*",
    "QuickBooks",
    "payroll",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The light model: `haiku` (default) or `sonnet`. Used only for a
    /// clear one-step request (the brain router decides). Opus is never the default.
    pub model: String,
    /// The strong brain for multi-step or unclear work (Skydive brain,
    /// 21 Dec 2026): `sonnet` by default.
    pub brain_model: String,
    /// Claude model for jobs Gemini Live delegates (long, multi-step):
    /// `sonnet` by default, the careful brain where it matters. Typed tasks keep `model`.
    pub delegate_model: String,
    /// Typed tasks (the command box, `--text`).
    pub mode: Mode,
    /// Live sessions (Ctrl+Shift+Space). Drive by default, as Freefall's
    /// Live: it acts. Dry-run only when chosen for Live.
    pub live_mode: Mode,
    pub max_turns: u32,
    pub confirm_seconds: u64,
    /// Long edge of the frame sent to Claude.
    pub long_edge: u32,
    pub max_elements: usize,
    /// Process-name or window-title patterns (`*` wildcard; plain words match anywhere).
    pub block_list: Vec<String>,
    /// Extra risky words on top of the built-in list.
    pub extra_risky_words: Vec<String>,
    /// Path of claude.exe; empty: found on PATH.
    pub claude_path: String,
    /// Milliseconds the target ring shows before a click.
    pub ring_ms: u64,
    /// Gemini Live model: `gemini-live-1` (default) or `gemini-live-duplex-1` (talks over you, but in testing never ran its actions).
    pub live_model: String,
    /// Live: ask Gemini (then Claude haiku) on one frame when the UI tree has no match.
    pub live_vision: bool,
    /// The one-time Live notice was accepted.
    pub live_disclosure_accepted: bool,
    /// Updraft acts with its own pointer only: UI Automation and window
    /// messages, never the real mouse or keyboard. On: a line no app takes
    /// that way may briefly borrow the real pointer (put back at once) and
    /// the real keyboard for shortcuts. Off by default.
    pub use_my_mouse: bool,
    /// A soft glow on the screen edges while Updraft works (off by default).
    pub edge_glow: bool,
    /// Speak Claude's say/done lines (Piper, else the Windows voice).
    pub speak_replies: bool,
    /// Ctrl+Shift+Space talks to: "claude" (local speech to text, then
    /// Claude), "gemini" (Gemini Live) or "auto" (Gemini Live when a key is
    /// stored and its quota was not used up today, else Claude).
    pub voice: String,
    /// The whole UI's colours (pointer, orb, pills, glow, marks): "blue"
    /// (default) or "warm" (Freefall's coral, amber, red and green).
    pub pointer_color: String,
    /// Local memory (`memory\` in Updraft's folder): learn from each run
    /// and recall it in later prompts; replay jobs that worked twice. On by default.
    pub memory: bool,
    /// Gemini Live hands multi-step jobs to Claude (`delegate`), which works
    /// in the background while Gemini keeps talking. On by default.
    pub live_delegate: bool,
    /// Marks drawn on the screen: "auto" (clean in Drive, hand-drawn
    /// marker in Guide), "clean" or "marker".
    pub draw_style: String,
    /// The orb's birth, listening orbit, collapse, hand-off trail and glass
    /// sheen: "full" (default) or "calm" (short fades only). Windows'
    /// "Animation effects" off means calm too.
    pub ui_effects: String,
    /// Live: allow Gemini's screen video while Outlook or Excel is in front
    /// (off: their content goes to Claude only). Tray toggle.
    pub live_office_video: bool,
    /// Seconds one set-up Live session is kept idle after a session ends, so
    /// the next start needs no connect (0: off). It sends nothing while warm.
    pub live_warm_secs: u64,
    /// Gemini Live context compression: past this many tokens the oldest
    /// turns are dropped (sliding window to 60%). 0: the server default.
    pub live_compress_tokens: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            model: "haiku".into(),
            brain_model: "sonnet".into(),
            delegate_model: "sonnet".into(),
            mode: Mode::DryRun,
            live_mode: Mode::Drive,
            max_turns: 40,
            confirm_seconds: 10,
            long_edge: 1568,
            max_elements: 120,
            block_list: DEFAULT_BLOCK_LIST.iter().map(|s| s.to_string()).collect(),
            extra_risky_words: Vec::new(),
            claude_path: String::new(),
            ring_ms: 300,
            live_model: crate::live::DEFAULT_MODEL.into(),
            live_vision: true,
            live_disclosure_accepted: false,
            use_my_mouse: false,
            edge_glow: false,
            draw_style: "auto".into(),
            ui_effects: "full".into(),
            speak_replies: true,
            voice: "auto".into(),
            pointer_color: "blue".into(),
            memory: true,
            live_delegate: true,
            live_office_video: false,
            live_warm_secs: 300,
            live_compress_tokens: 25_000,
        }
    }
}

/// The turn limit as older builds wrote it (one or two steps a turn).
const OLD_TURNS_DEFAULT: &str = "# A task stops after this many turns.\nmax_turns = 15\n";
/// The Live model as builds before 1.0 wrote it by default (not a choice).
const OLD_LIVE_MODEL_DEFAULT: &str =
    "# (talks over you, but in testing it only said it acted and never ran its actions).\nlive_model = \"gemini-live-1\"\n";

pub const DEFAULT_TOML: &str = if cfg!(feature = "claude") { CLAUDE_TOML } else { GEMINI_TOML };

/// The settings file of the default (Gemini only) build: no Claude settings.
/// The Gemini API key is never in this file (Windows Credential Manager).
const GEMINI_TOML: &str = r#"# Updraft settings. Delete this file to get the defaults back.
# Your Gemini API key is not kept here: it is in Windows Credential Manager
# (tray: Gemini API key...).

# Typed requests (Ctrl+Space): "drive" acts, "guide" only points, "dry-run" plans and does nothing.
mode = "dry-run"

# Voice (Ctrl+Shift+Space) acts by default: "drive". Risky clicks still ask
# first with the pill, Esc twice still stops. "guide" or "dry-run" if you want
# Live only to point or plan.
live_mode = "drive"

# A local job (a routine Updraft learned) stops after this many turns.
max_turns = 40

# Updraft acts with its own pointer only (UI Automation and window messages):
# your mouse and keyboard are never used. true: when an app takes neither,
# Updraft may briefly borrow your mouse (put back at once) and keyboard.
use_my_mouse = false

# A soft glow on the screen edges while Updraft works.
edge_glow = false

# Colours of the pointer, orb, pills and glow:
# "blue" (blue, violet, rose, teal) or "warm" (coral, amber, red, green).
pointer_color = "blue"

# The orb's birth when summoned, the listening orbit, the collapse when it
# goes and the glass sheen: "full", or "calm" for short fades only
# (Windows' Animation effects off is calm too). Tray: Futuristic effects.
ui_effects = "full"

# Speak short replies aloud.
speak_replies = true

# Local memory in the memory folder here (me.md, lessons.md, routines.json):
# Updraft learns from each task on this PC (never from private windows) and a
# job that worked twice replays with no model. Tray: Memory on/off.
memory = true

# Live starts at once: after a session, one set-up session waits idle this
# many seconds (it sends nothing while it waits). 0 turns it off.
live_warm_secs = 300

# Live forgets its oldest talk and frames past this many tokens, so each
# reply re-reads less (free tier: 65K tokens a minute). 0: Google's default.
live_compress_tokens = 25000

# Seconds the confirm pill waits; no answer means no.
confirm_seconds = 10

# Screen reading: long edge in pixels, and the element table cap.
long_edge = 1568
max_elements = 120

# Milliseconds the target ring shows before a click.
ring_ms = 300

# Windows Updraft never captures or acts on: process name or window title.
# A plain word matches anywhere (case ignored); * is a wildcard.
block_list = [
    "1Password",
    "Bitwarden",
    "KeePass",
    "*bank*",
    "*HNB*",
    "*Sampath*",
    "*Commercial Bank*",
    "*Seylan*",
    "*NDB*",
    "*DFCC*",
    "*Nations Trust*",
    "QuickBooks",
    "payroll",
]

# More words that make a click ask first (the built-in list always applies).
extra_risky_words = []

# Live mode (Ctrl+Shift+Space) and typed requests: the Gemini Live model.
# "gemini-4-live" (default; on Google's free tier it has no daily request cap
# listed, only 65,000 tokens a minute) or "gemini-live-1" (a small daily cap).
live_model = "gemini-4-live"

# Live: when the UI tree has no match, ask Gemini (your key, about a second)
# where the target is on one frame.
live_vision = true

# Live: Gemini's screen video pauses while Outlook or Excel is in front (they
# stay private). true allows it. Tray: Live video sees Outlook and Excel.
live_office_video = false

# Set to true by Updraft when you accept the one-time Live notice.
live_disclosure_accepted = false
"#;

/// The settings file with the Claude CLI brain (`--features claude`).
const CLAUDE_TOML: &str = r#"# Updraft settings. Delete this file to get the defaults back.

# Claude model for a clear one-step request ("open calculator"): "haiku" (fast, default) or "sonnet".
model = "haiku"
# Claude model for multi-step or unclear work (a local router decides per request): "sonnet" (default) or "haiku".
brain_model = "sonnet"
# Claude model for long jobs Gemini Live hands over (delegate): "sonnet" (default) or "haiku".
delegate_model = "sonnet"

# "drive" acts, "guide" only points, "dry-run" plans and does nothing.
mode = "dry-run"

# Live mode (voice and screen) acts by default: "drive". Risky clicks still ask
# first with the pill, Esc twice still stops. "guide" or "dry-run" if you want
# Live only to point or plan.
live_mode = "drive"

# A task stops after this many turns (Claude plans several steps a turn).
max_turns = 40

# Updraft acts with its own pointer only (UI Automation and window messages):
# your mouse and keyboard are never used. true: when an app takes neither,
# Updraft may briefly borrow your mouse (put back at once) and keyboard.
use_my_mouse = false

# A soft glow on the screen edges while Updraft works.
edge_glow = false

# Ctrl+Shift+Space is the voice key: "claude" (speech to text on this PC,
# then Claude; it ends when you pause), "gemini" (Gemini Live), or "auto"
# (Gemini Live when a key is stored and its quota is not used up today, else
# Claude). Ctrl+Space opens the typed box. The tray choice is saved here.
voice = "auto"

# Colours of the pointer (Freefall's drop), orb, pills and glow:
# "blue" (blue, violet, rose, teal) or "warm" (Freefall's coral, amber, red, green).
pointer_color = "blue"

# The orb's birth when summoned, the listening orbit, the collapse when it
# goes, the hand-off trail and the glass sheen: "full", or "calm" for short
# fades only (Windows' Animation effects off is calm too). Tray: Futuristic effects.
ui_effects = "full"

# Speak Claude's short replies aloud.
speak_replies = true

# Local memory in the memory folder here (me.md, lessons.md, routines.json):
# Updraft learns from each task on this PC (never from private windows) and a
# job that worked twice replays with no model. Tray: Memory on/off.
memory = true

# In Live, Gemini hands multi-step jobs to Claude, which works in the
# background while Gemini keeps talking. Tray: Voice hands long jobs to Claude.
live_delegate = true

# Live starts at once: after a session, one set-up session waits idle this
# many seconds (it sends nothing while it waits). 0 turns it off.
live_warm_secs = 300

# Live forgets its oldest talk and frames past this many tokens, so each
# reply re-reads less (free tier: 65K tokens a minute). 0: Google's default.
live_compress_tokens = 25000

# Seconds the confirm pill waits; no answer means no.
confirm_seconds = 10

# Frame sent to Claude: long edge in pixels, and the element table cap.
long_edge = 1568
max_elements = 120

# Milliseconds the target ring shows before a click.
ring_ms = 300

# Windows Updraft never captures or acts on: process name or window title.
# A plain word matches anywhere (case ignored); * is a wildcard.
block_list = [
    "1Password",
    "Bitwarden",
    "KeePass",
    "*bank*",
    "*HNB*",
    "*Sampath*",
    "*Commercial Bank*",
    "*Seylan*",
    "*NDB*",
    "*DFCC*",
    "*Nations Trust*",
    "QuickBooks",
    "payroll",
]

# More words that make a click ask first (the built-in list always applies).
extra_risky_words = []

# Full path of claude.exe; empty means find it on PATH.
claude_path = ""

# Live mode (Ctrl+Shift+Space): Gemini Live sees the screen and hears you.
# "gemini-4-live" (default; no daily request cap listed on the free tier),
# "gemini-live-1", or "gemini-live-duplex-1" (talks over you, but in testing it
# only said it acted and never ran its actions).
live_model = "gemini-4-live"

# Live: when the UI tree has no match, ask Gemini (the Live key, about a second)
# where the target is on one frame; Claude (haiku) only if Gemini cannot be asked.
live_vision = true

# Live: Gemini's screen video pauses while Outlook or Excel is in front (their
# content goes to Claude only). true allows it. Tray: Live sees Outlook and Excel.
live_office_video = false

# Set to true by Updraft when you accept the one-time Live notice.
live_disclosure_accepted = false
"#;

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
    List(Vec<String>),
}

fn parse_string(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    let quote = s.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut chars = s[1..].char_indices();
    while let Some((i, c)) = chars.next() {
        if c == quote {
            return Some((out, &s[1 + i + 1..]));
        }
        if c == '\\' && quote == '"' {
            match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(c);
        }
    }
    None
}

fn strip_comment(s: &str) -> &str {
    // A # outside quotes starts a comment.
    let mut in_q: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (in_q, c) {
            (None, '"' | '\'') => in_q = Some(c),
            (Some(q), c) if c == q => in_q = None,
            (None, '#') => return &s[..i],
            _ => {}
        }
    }
    s
}

fn parse_list(body: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = body.trim();
    while !rest.is_empty() {
        let (item, after) = parse_string(rest)?;
        out.push(item);
        rest = after.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
    }
    Some(out)
}

/// Parse the TOML subset into key/value pairs. Errors name the line.
fn parse_pairs(text: &str) -> (Vec<(String, Value)>, Vec<String>) {
    let mut pairs = Vec::new();
    let mut errors = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((no, raw)) = lines.next() {
        let line = strip_comment(raw).trim();
        if line.is_empty() || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            errors.push(format!("line {}: expected key = value", no + 1));
            continue;
        };
        let key = k.trim().to_string();
        let mut v = v.trim().to_string();
        if v.starts_with('[') {
            // Multi-line array: read until the closing bracket.
            while !strip_comment(&v).trim_end().ends_with(']') {
                match lines.next() {
                    Some((_, more)) => {
                        v.push(' ');
                        v.push_str(strip_comment(more).trim());
                    }
                    None => break,
                }
            }
            let v = strip_comment(&v).trim();
            let inner = v.strip_prefix('[').and_then(|s| s.strip_suffix(']'));
            match inner.and_then(parse_list) {
                Some(list) => pairs.push((key, Value::List(list))),
                None => errors.push(format!("line {}: bad list for {key}", no + 1)),
            }
            continue;
        }
        if let Some((s, after)) = parse_string(&v) {
            if after.trim().is_empty() {
                pairs.push((key, Value::Str(s)));
            } else {
                errors.push(format!("line {}: text after the string", no + 1));
            }
        } else if v == "true" || v == "false" {
            pairs.push((key, Value::Bool(v == "true")));
        } else if let Ok(n) = v.replace('_', "").parse::<i64>() {
            pairs.push((key, Value::Int(n)));
        } else {
            errors.push(format!("line {}: cannot read the value of {key}", no + 1));
        }
    }
    (pairs, errors)
}

impl Config {
    /// Read the TOML subset over the defaults. Returns the config and any
    /// problems found (each one kept the default).
    pub fn from_toml(text: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let (pairs, mut errors) = parse_pairs(text);
        for (k, v) in pairs {
            let bad = |errors: &mut Vec<String>| errors.push(format!("{k}: unexpected value, default kept"));
            match (k.as_str(), v) {
                ("model", Value::Str(s)) => {
                    let m = s.trim().to_ascii_lowercase();
                    if ["haiku", "sonnet", "opus"].contains(&m.as_str()) || m.starts_with("claude-") {
                        c.model = m;
                    } else {
                        bad(&mut errors);
                    }
                }
                ("brain_model", Value::Str(s)) => {
                    let m = s.trim().to_ascii_lowercase();
                    if ["haiku", "sonnet", "opus"].contains(&m.as_str()) || m.starts_with("claude-") {
                        c.brain_model = m;
                    } else {
                        bad(&mut errors);
                    }
                }
                ("delegate_model", Value::Str(s)) => {
                    let m = s.trim().to_ascii_lowercase();
                    if ["haiku", "sonnet", "opus"].contains(&m.as_str()) || m.starts_with("claude-") {
                        c.delegate_model = m;
                    } else {
                        bad(&mut errors);
                    }
                }
                ("mode", Value::Str(s)) => match Mode::parse(&s) {
                    Some(m) => c.mode = m,
                    None => bad(&mut errors),
                },
                ("live_mode", Value::Str(s)) => match Mode::parse(&s) {
                    Some(m) => c.live_mode = m,
                    None => bad(&mut errors),
                },
                ("max_turns", Value::Int(n)) if (1..=100).contains(&n) => c.max_turns = n as u32,
                ("confirm_seconds", Value::Int(n)) if (3..=120).contains(&n) => c.confirm_seconds = n as u64,
                ("long_edge", Value::Int(n)) if (640..=1920).contains(&n) => c.long_edge = n as u32,
                ("max_elements", Value::Int(n)) if (0..=150).contains(&n) => c.max_elements = n as usize,
                ("ring_ms", Value::Int(n)) if (0..=2000).contains(&n) => c.ring_ms = n as u64,
                ("block_list", Value::List(l)) => c.block_list = l,
                ("extra_risky_words", Value::List(l)) => c.extra_risky_words = l,
                ("claude_path", Value::Str(s)) => c.claude_path = s,
                ("live_model", Value::Str(s)) if s.trim().starts_with("gemini-") => c.live_model = s.trim().to_string(),
                ("live_vision", Value::Bool(b)) => c.live_vision = b,
                ("live_disclosure_accepted", Value::Bool(b)) => c.live_disclosure_accepted = b,
                ("use_my_mouse", Value::Bool(b)) => c.use_my_mouse = b,
                ("edge_glow", Value::Bool(b)) => c.edge_glow = b,
                ("speak_replies", Value::Bool(b)) => c.speak_replies = b,
                ("memory", Value::Bool(b)) => c.memory = b,
                ("live_delegate", Value::Bool(b)) => c.live_delegate = b,
                ("live_office_video", Value::Bool(b)) => c.live_office_video = b,
                ("live_warm_secs", Value::Int(n)) if (0..=3600).contains(&n) => c.live_warm_secs = n as u64,
                ("live_compress_tokens", Value::Int(n)) if n == 0 || (16_000..=1_000_000).contains(&n) => {
                    c.live_compress_tokens = n as u64
                }
                ("draw_style", Value::Str(v)) if ["auto", "clean", "marker"].contains(&v.as_str()) => c.draw_style = v,
                ("voice", Value::Str(v)) if v == "claude" || v == "gemini" || v == "auto" => c.voice = v,
                ("pointer_color", Value::Str(v)) if v == "blue" || v == "warm" => c.pointer_color = v,
                ("ui_effects", Value::Str(v)) if v == "full" || v == "calm" => c.ui_effects = v,
                // "cool" (pointer v3's blue) is the blue drop now.
                ("pointer_color", Value::Str(v)) if v == "cool" => c.pointer_color = "blue".into(),
                (
                    "model"
                    | "brain_model"
                    | "live_office_video"
                    | "live_warm_secs"
                    | "live_compress_tokens"
                    | "mode"
                    | "live_mode"
                    | "max_turns"
                    | "confirm_seconds"
                    | "long_edge"
                    | "max_elements"
                    | "ring_ms"
                    | "block_list"
                    | "extra_risky_words"
                    | "claude_path"
                    | "live_model"
                    | "live_vision"
                    | "live_disclosure_accepted"
                    | "use_my_mouse"
                    | "edge_glow"
                    | "speak_replies"
                    | "memory"
                    | "live_delegate"
                    | "draw_style"
                    | "voice"
                    | "ui_effects"
                    | "pointer_color",
                    _,
                ) => bad(&mut errors),
                _ => {} // unknown keys are ignored
            }
        }
        // A file written by an older build keeps the old default of 15
        // turns under its old comment: that was the default, not a choice.
        if text.replace("\r\n", "\n").contains(OLD_TURNS_DEFAULT) {
            c.max_turns = Config::default().max_turns;
        }
        // Likewise the old default Live model: the default now is gemini-4-live.
        if text.replace("\r\n", "\n").contains(OLD_LIVE_MODEL_DEFAULT) {
            c.live_model = Config::default().live_model;
        }
        (c, errors)
    }
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Updraft's own folder: `UPDRAFT_HOME`, else `%USERPROFILE%\Updraft`
/// (config.toml, runs\, usage.txt, models\). Not under AppData: apps
/// installed as packages see a private copy of AppData, so a folder there
/// can differ between the Updraft that one app starts and the one the user
/// starts.
pub fn home() -> PathBuf {
    env_dir("UPDRAFT_HOME").unwrap_or_else(|| {
        env_dir("USERPROFILE")
            .unwrap_or_else(std::env::temp_dir)
            .join("Updraft")
    })
}

pub fn config_dir() -> PathBuf {
    home()
}

pub fn data_dir() -> PathBuf {
    home()
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// The folder older builds used (`%APPDATA%\Updraft`).
fn old_config_path() -> Option<PathBuf> {
    env_dir("APPDATA").map(|d| d.join("Updraft").join("config.toml"))
}

/// Load the config file. When there is none, the one older builds kept in
/// `%APPDATA%\Updraft` is copied over (and today's usage with it), else
/// the defaults are written.
pub fn load() -> (Config, Vec<String>) {
    let path = config_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        return Config::from_toml(&text);
    }
    let _ = std::fs::create_dir_all(config_dir());
    if let Some(old) = old_config_path()
        && let Ok(text) = std::fs::read_to_string(&old)
    {
        let _ = std::fs::write(&path, &text);
        if let Some(dir) = env_dir("LOCALAPPDATA") {
            let _ = std::fs::copy(dir.join("Updraft").join("usage.txt"), data_dir().join("usage.txt"));
        }
        return Config::from_toml(&text);
    }
    // A new home starts in drive mode (own pointer; use_my_mouse stays off).
    let text = set_line(DEFAULT_TOML, "mode", "\"drive\"");
    let _ = std::fs::write(&path, &text);
    Config::from_toml(&text)
}

/// Set one `key = value` line in the config text: replaced where it stands,
/// appended when missing. Comments and other lines are kept.
pub fn set_line(text: &str, key: &str, value: &str) -> String {
    let mut out = Vec::new();
    let mut done = false;
    for line in text.lines() {
        let k = line.split('=').next().unwrap_or("").trim();
        if !done && k == key && !line.trim_start().starts_with('#') {
            out.push(format!("{key} = {value}"));
            done = true;
        } else {
            out.push(line.to_string());
        }
    }
    if !done {
        out.push(format!("{key} = {value}"));
    }
    out.join("\n") + "\n"
}

/// Remember that the Live notice was accepted.
/// Set one `key = value` line in config.toml (a tray choice).
pub fn save_setting(key: &str, value: &str) -> Result<(), String> {
    let path = config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_TOML.to_string());
    let _ = std::fs::create_dir_all(config_dir());
    std::fs::write(&path, set_line(&text, key, value)).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn accept_live_disclosure() -> Result<(), String> {
    let path = config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_TOML.to_string());
    let _ = std::fs::create_dir_all(config_dir());
    std::fs::write(&path, set_line(&text, "live_disclosure_accepted", "true"))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_live_notice_is_remembered_without_touching_other_lines() {
        let t = set_line(DEFAULT_TOML, "live_disclosure_accepted", "true");
        let (c, errors) = Config::from_toml(&t);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(c.live_disclosure_accepted);
        assert_eq!(
            Config {
                live_disclosure_accepted: false,
                ..c
            },
            Config::default()
        );
        assert!(t.contains("# Live mode (Ctrl+Shift+Space)"));
        let t2 = set_line("model = \"sonnet\"\n", "live_disclosure_accepted", "true");
        assert_eq!(t2, "model = \"sonnet\"\nlive_disclosure_accepted = true\n");
        let (c, _) = Config::from_toml("live_model = \"gpt-4\"\n");
        assert_eq!(c.live_model, crate::live::DEFAULT_MODEL);
        // A file from before 1.0 with the old default model moves to gemini-4-live; a chosen one stays.
        let old = "# (talks over you, but in testing it only said it acted and never ran its actions).\r\nlive_model = \"gemini-live-1\"\r\n";
        assert_eq!(Config::from_toml(old).0.live_model, "gemini-4-live");
        assert_eq!(Config::from_toml("live_model = \"gemini-live-1\"\n").0.live_model, "gemini-live-1");
        if !cfg!(feature = "claude") {
            assert!(!DEFAULT_TOML.contains("Claude") && !DEFAULT_TOML.contains("claude"));
            assert!(!DEFAULT_TOML.to_lowercase().contains("unlimited"));
        }
    }

    #[test]
    fn live_acts_by_default_while_typed_tasks_keep_their_mode() {
        // The user's file today: mode = "dry-run" and no live_mode key.
        let (c, errors) = Config::from_toml("mode = \"dry-run\"\n");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.mode, Mode::DryRun);
        assert_eq!(c.live_mode, Mode::Drive, "a missing live_mode means Drive");
        let (c, _) = Config::from_toml("live_mode = \"dry-run\"\n");
        assert_eq!(c.live_mode, Mode::DryRun, "Dry-run when chosen for Live");
        assert_eq!(c.mode, Mode::DryRun);
        let (c, errors) = Config::from_toml("live_mode = \"fast\"\n");
        assert_eq!(c.live_mode, Mode::Drive);
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn the_default_file_reads_as_the_defaults() {
        let (c, errors) = Config::from_toml(DEFAULT_TOML);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c, Config::default());
    }

    #[test]
    fn values_lists_and_comments() {
        let (c, errors) = Config::from_toml(
            "model = 'sonnet' # faster? no\nmode = \"dry-run\"\nmax_turns = 7\nblock_list = [\"A\", 'b#c'] # x\n\
             extra_risky_words = [\n  \"wipe\", # one\n  \"nuke\",\n]\nunknown = 3\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.model, "sonnet");
        assert_eq!(c.mode, Mode::DryRun);
        assert_eq!(c.max_turns, 7);
        // The old default under its old comment becomes the new default; a chosen 15 stays.
        let (old, _) = Config::from_toml("# A task stops after this many turns.\r\nmax_turns = 15\r\n");
        assert_eq!(old.max_turns, 40);
        let (chosen, _) = Config::from_toml("max_turns = 15\n");
        assert_eq!(chosen.max_turns, 15);
        let (fx, errors) = Config::from_toml("ui_effects = \"calm\"\n");
        assert!(errors.is_empty() && fx.ui_effects == "calm" && Config::default().ui_effects == "full");
        let (fx, errors) = Config::from_toml("ui_effects = \"wild\"\n");
        assert!(!errors.is_empty() && fx.ui_effects == "full");
        let (bg, _) = Config::from_toml("use_my_mouse = true\nedge_glow = true\n");
        assert!(bg.use_my_mouse && bg.edge_glow);
        assert!(!Config::default().use_my_mouse && !Config::default().edge_glow);
        assert_eq!(c.block_list, ["A", "b#c"]);
        let (b, errors) = Config::from_toml("brain_model = \"Haiku\"\nlive_office_video = true\n");
        assert!(errors.is_empty() && b.brain_model == "haiku" && b.live_office_video);
        assert_eq!(Config::default().brain_model, "sonnet");
        assert!(!Config::default().live_office_video);
        let (b, errors) = Config::from_toml("brain_model = \"gpt\"\n");
        assert_eq!((b.brain_model.as_str(), errors.len()), ("sonnet", 1));
        assert_eq!(c.extra_risky_words, ["wipe", "nuke"]);
    }

    #[test]
    fn bad_values_keep_the_default_and_say_so() {
        let (c, errors) = Config::from_toml("max_turns = 0\nmodel = \"gpt\"\nmode = 3\nnonsense\n");
        assert_eq!(c.max_turns, 40);
        assert_eq!(c.model, "haiku");
        assert_eq!(c.mode, Mode::DryRun);
        assert_eq!(errors.len(), 4, "{errors:?}");
    }
}
