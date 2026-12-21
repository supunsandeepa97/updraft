//! Local memory that keeps improving (21 Dec 2026): plain files in
//! `%USERPROFILE%\Updraft\memory\` (or `UPDRAFT_HOME`), learned by local
//! rules from each run's log records, with no model call.
//!
//! - `me.md`: facts and preferences (apps used, wording habits, folders,
//!   engine), one dated bullet each with a use count.
//! - `lessons.md`: corrections and failures, dated, with a count.
//! - `routines.json`: jobs that ended done with every line and check
//!   passing: the normalised request and its portable lines (element
//!   selectors instead of `#N`), success and failure counts.
//!
//! Privacy: never screen text, element values, window titles, clipboard or
//! outcome text. Typed text and `open` targets are kept only when they come
//! from the user's own request. A run on a sensitive window (the block-list
//! plus Outlook, Excel and titles with bank, statement, payroll, password or
//! a password manager) teaches nothing. Recalled lines do go to Claude / Gemini inside
//! the prompt, so only these safe lines are ever stored.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::{Value, json};

use crate::log::Log;
use crate::task::Outcome;

pub const ME_CAP: usize = 60;
pub const LESSONS_CAP: usize = 80;
pub const ROUTINES_CAP: usize = 200;
pub const RECALL_LINES: usize = 12;
pub const MAX_STEPS: usize = 40;
/// A routine replays with no model once it worked this many times.
pub const REPLAY_AFTER: u32 = 2;

static ENABLED: AtomicBool = AtomicBool::new(true);
/// One writer at a time (the tray task thread and a Live session).
static LOCK: Mutex<()> = Mutex::new(());

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

pub fn dir() -> PathBuf {
    crate::config::home().join("memory")
}

fn guard() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Today as `YYYY-MM-DD` (UTC, as the run logs).
pub fn today() -> String {
    crate::log::iso(crate::log::now_ms())[..10].to_string()
}

// ------------------------------------------------------------ privacy rules

/// Apps whose windows hold finance or mail content: nothing is learned there.
pub const SENSITIVE_APPS: &[&str] = &["outlook", "olk", "excel", "hxoutlook"];
/// Window-title words that make a window sensitive for memory.
pub const SENSITIVE_TITLE_WORDS: &[&str] = &["bank", "statement", "payroll", "password"];
/// Request words that mean the request itself holds a secret.
const SECRET_WORDS: &[&str] = &[
    "password", "passcode", "passwd", "pin", "otp", "cvv", "cvc", "iban", "swift", "card number",
    "account number", "one-time", "verification code", "secret", "token", "api key",
];

/// The window at the time is on the block-list or the memory's own
/// sensitive list: learn nothing from this run.
pub fn sensitive(block_list: &[String], exe: &str, title: &str) -> bool {
    if crate::risk::blocked(block_list, exe, title).is_some() {
        return true;
    }
    let stem = exe_stem(exe);
    if SENSITIVE_APPS.contains(&stem.as_str()) {
        return true;
    }
    let t = title.to_lowercase();
    SENSITIVE_TITLE_WORDS.iter().any(|w| t.contains(w))
}

/// `C:\...\CalculatorApp.exe` -> `calculatorapp`.
pub fn exe_stem(exe: &str) -> String {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

fn exe_name(exe: &str) -> String {
    exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_string()
}

pub fn has_secret(text: &str) -> bool {
    let t = format!(" {} ", text.to_lowercase());
    SECRET_WORDS.iter().any(|w| {
        let w = w.to_string();
        t.contains(&format!(" {w} ")) || t.contains(&format!(" {w}:")) || t.contains(&format!(" {w},"))
    })
}

// ------------------------------------------------------- request patterns

const FILLER: &[&str] = &[
    "please", "pls", "plz", "kindly", "can", "could", "would", "you", "for", "me", "now", "thanks", "thank", "just",
    "hey", "updraft", "the", "a", "an", "and", "then",
];

fn number_word(w: &str) -> Option<u64> {
    const ONES: [&str; 20] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
        "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    ];
    const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    if let Some(i) = ONES.iter().position(|o| *o == w) {
        return Some(i as u64);
    }
    TENS.iter().position(|t| *t == w).map(|i| (i as u64 + 2) * 10)
}

/// Lower-case words and numbers; spoken numbers become digits
/// ("forty seven" -> "47"), symbols become words ("+" -> "plus").
pub fn tokens(s: &str) -> Vec<String> {
    let mut spaced = String::new();
    for ch in s.to_lowercase().chars() {
        match ch {
            '+' => spaced += " plus ",
            '*' | '×' => spaced += " times ",
            '/' | '÷' => spaced += " divided ",
            '=' => spaced += " equals ",
            c if c.is_alphanumeric() || c == '.' || c == '\'' => spaced.push(c),
            _ => spaced.push(' '),
        }
    }
    let raw: Vec<String> = spaced
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| c == '.' || c == '\'').to_string())
        .filter(|w| !w.is_empty())
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let w = &raw[i];
        if let Some(n) = number_word(w) {
            if n >= 20
                && n % 10 == 0
                && let Some(u) = raw.get(i + 1).and_then(|x| number_word(x)).filter(|u| (1..10).contains(u))
            {
                out.push((n + u).to_string());
                i += 2;
                continue;
            }
            out.push(n.to_string());
        } else {
            out.push(w.clone());
        }
        i += 1;
    }
    out
}

/// The request as a routine key: tokens without filler words.
pub fn pattern(request: &str) -> String {
    tokens(request)
        .into_iter()
        .filter(|w| !FILLER.contains(&w.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_number(w: &str) -> bool {
    !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')
}

const ARITHMETIC: &[&str] = &["plus", "minus", "times", "divided", "multiply", "multiplied", "add", "subtract", "calculate", "percent", "sum"];

/// Text a line typed or checked may be kept when it comes from the
/// request: every token is in it, or (a calculation) it is one number.
fn from_request(text: &str, request: &str) -> bool {
    let req = tokens(request);
    let t = tokens(text);
    if t.is_empty() {
        return false;
    }
    if t.iter().all(|w| req.contains(w)) {
        return true;
    }
    t.len() == 1 && is_number(&t[0]) && t[0].len() <= 15 && req.iter().any(|w| ARITHMETIC.contains(&w.as_str()))
}

fn quoted(line: &str) -> Option<String> {
    let a = line.find(['"', '\u{201C}'])?;
    let rest = &line[a + line[a..].chars().next()?.len_utf8()..];
    let b = rest.rfind(['"', '\u{201D}'])?;
    Some(rest[..b].to_string())
}

fn verb(line: &str) -> String {
    line.split_whitespace().next().unwrap_or("").to_lowercase()
}

fn has_hash_n(line: &str) -> bool {
    line.split_whitespace()
        .any(|w| w.len() > 1 && w.starts_with('#') && w[1..].chars().all(|c| c.is_ascii_digit()))
}

/// `click #16` -> `click #?` (the element is found again by its selector).
fn template(line: &str) -> String {
    line.split(' ')
        .map(|w| {
            if w.len() > 1 && w.starts_with('#') && w[1..].chars().all(|c| c.is_ascii_digit()) {
                "#?".to_string()
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ------------------------------------------------------------- the files

/// One bullet of `me.md` / `lessons.md`: `- YYYY-MM-DD · Nx · text`.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub date: String,
    pub count: u32,
    pub text: String,
}

impl Note {
    fn parse(line: &str) -> Option<Note> {
        let l = line.trim().strip_prefix("- ")?;
        let mut parts = l.splitn(3, " · ");
        let date = parts.next()?.trim().to_string();
        let count = parts.next()?.trim().trim_end_matches('x').parse().ok()?;
        let text = parts.next()?.trim().to_string();
        (date.len() == 10 && !text.is_empty()).then_some(Note { date, count, text })
    }

    fn line(&self) -> String {
        format!("- {} · {}x · {}", self.date, self.count, self.text)
    }
}

/// Selector for an element: role plus automation id, and the name only for
/// controls whose names are labels (buttons, menu items, tabs, fields).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sel {
    pub role: String,
    pub id: String,
    pub name: String,
}

impl Sel {
    pub fn from_json(v: &Value) -> Option<Sel> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let sel = Sel {
            role: s("role"),
            id: s("id"),
            name: s("name"),
        };
        (!sel.role.is_empty() && (!sel.id.is_empty() || !sel.name.is_empty())).then_some(sel)
    }

    fn to_json(&self) -> Value {
        let mut v = json!({"role": self.role});
        if !self.id.is_empty() {
            v["id"] = json!(self.id);
        }
        if !self.name.is_empty() {
            v["name"] = json!(self.name);
        }
        v
    }

    pub fn label(&self) -> String {
        if !self.name.is_empty() {
            format!("\"{}\" {}", self.name, self.role)
        } else {
            format!("{} {}", self.role, self.id)
        }
    }
}

/// Roles whose names are UI labels, not content.
const LABEL_ROLES: &[&str] = &[
    "button", "menuitem", "menu item", "tabitem", "tab item", "tab", "checkbox", "check box", "radiobutton",
    "radio button", "splitbutton", "split button", "togglebutton", "edit", "combobox", "combo box", "hyperlink", "link",
    "menubar", "spinner", "slider",
];

/// The selector the log keeps for an acted-on element (never its value).
pub fn selector(role: &str, automation_id: &str, name: &str) -> Option<Value> {
    let r = role.to_lowercase();
    let label = LABEL_ROLES.contains(&r.as_str());
    let digits = name.chars().filter(char::is_ascii_digit).count();
    let name_ok = label && name.chars().count() <= 40 && digits <= 4 && !name.contains('@') && !has_secret(name);
    let id = if automation_id.chars().count() <= 60 { automation_id } else { "" };
    let sel = Sel {
        role: role.to_string(),
        id: id.to_string(),
        name: if name_ok { name.to_string() } else { String::new() },
    };
    (!sel.id.is_empty() || !sel.name.is_empty()).then(|| sel.to_json())
}

/// The element of a fresh table that a selector names: by automation id
/// (and role), else by its label; never by place. None unless exactly one.
pub fn find(table: &[freefall_client_core::protocol::AxElement], sel: &Sel) -> Option<u32> {
    use freefall_client_core::protocol::AxElement;
    let role = |e: &&AxElement| e.role.eq_ignore_ascii_case(&sel.role);
    let named = |e: &AxElement| !sel.name.is_empty() && crate::observe::name_of(e).eq_ignore_ascii_case(&sel.name);
    let hits: Vec<&AxElement> = if sel.id.is_empty() {
        table.iter().filter(role).filter(|e| named(e)).collect()
    } else {
        table
            .iter()
            .filter(role)
            .filter(|e| e.id.as_deref() == Some(sel.id.as_str()))
            .collect()
    };
    match hits.as_slice() {
        [one] => one.n,
        [] => None,
        many => {
            let by_name: Vec<&&AxElement> = many.iter().filter(|e| named(e)).collect();
            match by_name.as_slice() {
                [one] => one.n,
                _ => None,
            }
        }
    }
}

/// One replayable line: the template (`#?` for the element), its selector
/// and the app it ran in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Step {
    pub line: String,
    pub sel: Option<Sel>,
    pub exe: Option<String>,
    /// Watch and teach: how many characters a `type` step had (its text is
    /// kept only when the user ticked "Keep text").
    pub chars: Option<u32>,
    /// Watch and teach: the literal text was kept because the user ticked it.
    pub kept_by_user: bool,
    /// Watch and teach: this line is the routine's automatic check.
    pub check: bool,
}

impl Step {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"line": self.line});
        if let Some(s) = &self.sel {
            v["sel"] = s.to_json();
        }
        if let Some(e) = &self.exe {
            v["exe"] = json!(e);
        }
        if let Some(c) = self.chars {
            v["chars"] = json!(c);
        }
        if self.kept_by_user {
            v["kept_by_user"] = json!(true);
        }
        if self.check {
            v["check"] = json!(true);
        }
        v
    }

    pub fn from_json(v: &Value) -> Option<Step> {
        Some(Step {
            line: v.get("line")?.as_str()?.to_string(),
            sel: v.get("sel").and_then(Sel::from_json),
            exe: v.get("exe").and_then(Value::as_str).map(str::to_string),
            chars: v.get("chars").and_then(Value::as_u64).map(|c| c as u32),
            kept_by_user: v.get("kept_by_user").and_then(Value::as_bool).unwrap_or(false),
            check: v.get("check").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// The step in words (for lessons, the pill and Claude's note).
    pub fn shape(&self) -> String {
        match &self.sel {
            Some(s) => self.line.replace("#?", &s.label()),
            None => self.line.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Routine {
    pub pattern: String,
    pub request: String,
    pub app: String,
    pub steps: Vec<Step>,
    pub ok: u32,
    pub fail: u32,
    pub fails_in_row: u32,
    pub last: String,
    pub created: String,
    /// Watch and teach (21 Dec 2026): the user showed this job once and
    /// saved it on the review card.
    pub taught: bool,
    /// The name the user gave it ("run <name>" replays it).
    pub name: String,
    /// Decision 4: a taught routine first plays once in Guide; Drive only
    /// after the user said yes to "Do it for real next time?".
    pub guided: bool,
}

impl Routine {
    /// Replays with no model: worked at least twice, no failure since. A
    /// taught routine also needs its Guide run and the user's yes.
    pub fn ready(&self) -> bool {
        self.ok >= REPLAY_AFTER && self.fails_in_row == 0 && self.checked() && (!self.taught || self.guided)
    }

    /// A taught routine that has not had its Guide run and the user's yes
    /// (or has no check): it plays in Guide only.
    pub fn guide_first(&self) -> bool {
        self.taught && (!self.guided || !self.checked())
    }

    /// At least one check: a replay must be able to see that it worked.
    pub fn checked(&self) -> bool {
        self.steps.iter().any(|s| {
            let l = s.line.to_lowercase();
            l.starts_with("expect ") || l.starts_with("wait for ")
        })
    }

    fn to_json(&self) -> Value {
        let mut v = json!({
            "pattern": self.pattern, "request": self.request, "app": self.app,
            "steps": self.steps.iter().map(Step::to_json).collect::<Vec<_>>(),
            "ok": self.ok, "fail": self.fail, "fails_in_row": self.fails_in_row,
            "last": self.last, "created": self.created,
        });
        if self.taught {
            v["taught"] = json!(true);
            v["name"] = json!(self.name);
            v["guided"] = json!(self.guided);
        }
        v
    }

    fn from_json(v: &Value) -> Option<Routine> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
        let steps: Vec<Step> = v.get("steps")?.as_array()?.iter().filter_map(Step::from_json).collect();
        let r = Routine {
            pattern: s("pattern"),
            request: s("request"),
            app: s("app"),
            steps,
            ok: n("ok"),
            fail: n("fail"),
            fails_in_row: n("fails_in_row"),
            last: s("last"),
            created: s("created"),
            taught: v.get("taught").and_then(Value::as_bool).unwrap_or(false),
            name: s("name"),
            guided: v.get("guided").and_then(Value::as_bool).unwrap_or(false),
        };
        (!r.pattern.is_empty() && !r.steps.is_empty()).then_some(r)
    }

    fn recall_line(&self) -> String {
        if self.taught {
            let shapes: Vec<String> = self.steps.iter().filter(|s| !s.check).take(6).map(Step::shape).collect();
            return format!(
                "Taught routine \"{}\" ({} steps in {}): the user can say \"run {}\"; {}",
                self.name,
                self.steps.iter().filter(|s| !s.check).count(),
                if self.app.is_empty() { "the app" } else { &self.app },
                self.name,
                shapes.join("; ")
            );
        }
        let shapes: Vec<String> = self.steps.iter().take(6).map(Step::shape).collect();
        let more = if self.steps.len() > 6 { "; ..." } else { "" };
        format!(
            "Done before ({}x ok): \"{}\" in {}: {}{more}",
            self.ok,
            self.request,
            if self.app.is_empty() { "the app" } else { &self.app },
            shapes.join("; ")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Memory {
    pub me: Vec<Note>,
    pub lessons: Vec<Note>,
    pub routines: Vec<Routine>,
}

const ME_HEAD: &str = "# What Updraft knows about you (local memory)\n\n\
Learned on this PC from your own tasks; never sent anywhere except as hints inside a task's prompt. \
Edit or delete lines freely. Format: date last used · times · fact.\n\n";
const LESSONS_HEAD: &str = "# Lessons (local memory)\n\n\
Corrections and failures Updraft learned from. Format: date last seen · times · lesson.\n\n";

fn read_notes(path: &Path) -> Vec<Note> {
    std::fs::read_to_string(path)
        .map(|t| t.lines().filter_map(Note::parse).collect())
        .unwrap_or_default()
}

/// Write via a temp file and a rename, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// Most used first, newest first among equals; only `cap` are kept.
fn prune(notes: &mut Vec<Note>, cap: usize) {
    notes.sort_by(|a, b| b.count.cmp(&a.count).then(b.date.cmp(&a.date)));
    notes.truncate(cap);
}

fn bump(notes: &mut Vec<Note>, text: &str, date: &str) {
    let text: String = text.chars().take(220).collect();
    match notes.iter_mut().find(|n| n.text.eq_ignore_ascii_case(&text)) {
        Some(n) => {
            n.count += 1;
            n.date = date.to_string();
        }
        None => notes.push(Note {
            date: date.to_string(),
            count: 1,
            text,
        }),
    }
}

impl Memory {
    pub fn load(dir: &Path) -> Memory {
        let routines = std::fs::read_to_string(dir.join("routines.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| {
                v.get("routines")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Routine::from_json).collect())
            })
            .unwrap_or_default();
        Memory {
            me: read_notes(&dir.join("me.md")),
            lessons: read_notes(&dir.join("lessons.md")),
            routines,
        }
    }

    /// Prune to the caps, then write all three files atomically.
    pub fn save(&mut self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        prune(&mut self.me, ME_CAP);
        prune(&mut self.lessons, LESSONS_CAP);
        self.routines.retain(|r| r.taught || r.fails_in_row < 2);
        self.routines
            .sort_by(|a, b| (b.ok, &b.last).cmp(&(a.ok, &a.last)));
        self.routines.truncate(ROUTINES_CAP);
        let notes = |head: &str, n: &[Note]| {
            let mut s = head.to_string();
            for x in n {
                s += &x.line();
                s.push('\n');
            }
            s
        };
        write_atomic(&dir.join("me.md"), &notes(ME_HEAD, &self.me))?;
        write_atomic(&dir.join("lessons.md"), &notes(LESSONS_HEAD, &self.lessons))?;
        let r = json!({"version": 1, "routines": self.routines.iter().map(Routine::to_json).collect::<Vec<_>>()});
        write_atomic(
            &dir.join("routines.json"),
            &serde_json::to_string_pretty(&r).unwrap_or_default(),
        )
    }

    /// A routine that may replay now: the same request pattern exactly.
    pub fn routine_for(&self, request: &str) -> Option<&Routine> {
        let p = pattern(request);
        self.routines.iter().find(|r| r.pattern == p && r.ready())
    }

    /// The replay's result: success strengthens, failure demotes (no replay
    /// until a clean run), a second failure in a row drops it.
    pub fn replayed(&mut self, pat: &str, ok: bool, date: &str) {
        if let Some(r) = self.routines.iter_mut().find(|r| r.pattern == pat) {
            if ok {
                r.ok += 1;
                r.fails_in_row = 0;
            } else {
                r.fail += 1;
                r.fails_in_row += 1;
            }
            r.last = date.to_string();
        }
        self.routines.retain(|r| r.taught || r.fails_in_row < 2);
    }
}

// ---------------------------------------------------------------- learning

/// What a finished run tells the memory.
pub struct Run<'a> {
    pub request: &'a str,
    /// "typed tasks (Claude haiku)", "Gemini Live", ...
    pub engine: &'a str,
    pub drive: bool,
    pub outcome: Option<&'a Outcome>,
    pub records: &'a [Value],
    /// The window in front when the run started was sensitive.
    pub start_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Learned {
    pub facts: usize,
    pub lessons: usize,
    /// "new", "stronger", "replaced", "failed" or "" (none).
    pub routine: &'static str,
    /// Why nothing was learned.
    pub skipped: Option<&'static str>,
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn went_wrong(outcome: &str) -> bool {
    crate::expect::went_wrong(outcome) || outcome.starts_with("skipped")
}

/// The failure as a fixed category (never the outcome's own text, which
/// can quote the screen).
fn category(outcome: &str) -> &'static str {
    if outcome.starts_with("refused") {
        "was refused"
    } else if outcome.starts_with("rejected") {
        "was not understood"
    } else if outcome.starts_with("not run: the user said no") {
        "was declined by the user"
    } else if outcome.starts_with("not run") || outcome.starts_with("skipped") {
        "could not run"
    } else if outcome.starts_with("expected") {
        "did not show the expected result"
    } else {
        "failed"
    }
}

/// A Live tool call in words, without anything private: verbs and target
/// descriptions only, typed text as <text>; None for calls that never act.
fn live_shape(tool: &str, args: &Value) -> Option<String> {
    let cut = |t: &str| -> String { t.chars().take(40).collect() };
    let shape = match tool {
        "act" | "draw" => {
            let lines = crate::live::tools::lines_arg(args);
            let parts: Vec<String> = lines
                .iter()
                .take(3)
                .map(|l| {
                    let v = verb(l);
                    match v.as_str() {
                        "type" => "type <text>".to_string(),
                        _ => match l.find("@\"").and_then(|i| l[i + 2..].find('"').map(|j| &l[i + 2..i + 2 + j])) {
                            Some(t) => format!("{v} @\"{}\"", cut(t)),
                            None => cut(l.trim()),
                        },
                    }
                })
                .collect();
            if parts.is_empty() {
                return None;
            }
            format!("{tool} {}", parts.join("; "))
        }
        "system" => {
            let a = s(args, "action");
            let t = s(args, "target");
            if t.is_empty() { format!("system {a}") } else { format!("system {a} \"{}\"", cut(t)) }
        }
        _ => return None,
    };
    (!has_secret(&shape)).then_some(shape)
}

/// A failed Live result as a fixed phrase (never the error's own text, which
/// can quote the screen); None for ok, denied, duplicate, dry-run or stopped.
fn live_failure(res: &Value) -> Option<&'static str> {
    if res.get("ok") != Some(&Value::Bool(false)) {
        return None;
    }
    for k in ["denied", "duplicate", "dry_run", "screen_hidden"] {
        if res.get(k) == Some(&Value::Bool(true)) {
            return None;
        }
    }
    let e = res.get("error").and_then(Value::as_str).unwrap_or("").to_lowercase();
    if e.contains("stopped") || e.contains("talked over") || e.contains("cancel") || e.contains("busy") || e.contains("live ended") {
        return None;
    }
    Some(if e.contains("not find") || e.contains("not found") || e.contains("no folder") || e.contains("no app") {
        "failed: the target was not found"
    } else if e.contains("background") || e.contains("allow using my mouse") {
        "failed: it can't be done in the background"
    } else if e.contains("refused") || e.contains("not run") {
        "was refused"
    } else {
        "failed"
    })
}

const CORRECTION_WORDS: &[&str] = &["no", "not that", "wrong", "the other", "not this", "stop", "undo", "instead"];

pub fn is_correction(text: &str) -> bool {
    let t = format!(" {} ", tokens(text).join(" "));
    CORRECTION_WORDS.iter().any(|w| t.starts_with(&format!(" {w} ")) || (w.contains(' ') && t.contains(&format!(" {w} "))))
        || t.contains(" wrong ")
}

fn short_request(r: &str) -> String {
    let one = r.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 80 {
        one.chars().take(80).collect::<String>() + "…"
    } else {
        one
    }
}

/// The line in words, without anything that is not the user's own:
/// elements by their selector, typed text only from the request, pixels as
/// "a point".
fn line_shape(rec: &Value, request: &str) -> String {
    let line = if s(rec, "as").is_empty() { s(rec, "line") } else { s(rec, "as") };
    let v = verb(line);
    if has_hash_n(line) {
        if let Some(sel) = rec.get("sel").and_then(Sel::from_json) {
            return template(line).replace("#?", &sel.label());
        }
        return format!("{v} an element");
    }
    match v.as_str() {
        "type" => match quoted(line) {
            Some(t) if from_request(&t, request) => line.to_string(),
            _ => "type <text>".into(),
        },
        "open" => match quoted(line) {
            Some(t) if app_like(&t) || from_request(&t, request) => line.to_string(),
            _ => "open <something>".into(),
        },
        "expect" | "wait" if line.to_lowercase().starts_with("expect") || line.to_lowercase().starts_with("wait for") => {
            match quoted(line) {
                Some(t) if from_request(&t, request) => line.to_string(),
                _ => format!("{v} <text>"),
            }
        }
        "press" | "wait" => line.to_string(),
        "sys" => match quoted(line) {
            Some(t) if !from_request(&t, request) => {
                let head: Vec<&str> = line.split_whitespace().take(2).collect();
                format!("{} <window>", head.join(" "))
            }
            _ => line.to_string(),
        },
        "" => String::new(),
        other => format!("{other} at a point"),
    }
}

/// An app name or alias (`calc`, `notepad`, `ms-settings:`), not a path or link.
fn app_like(t: &str) -> bool {
    let t = t.trim();
    !t.is_empty() && t.len() <= 30 && !t.contains(['/', '\\', '?', '&', '@', '='])
        && !(t.contains(':') && !t.ends_with(':'))
}

/// A line that went wrong but had no effect on the screen: a check that
/// did not pass, or a line that never ran.
fn no_effect(line: &str, outcome: &str) -> bool {
    let l = line.to_lowercase();
    let check = l.starts_with("expect ") || l.starts_with("wait for ");
    (check && outcome.starts_with("expected"))
        || outcome.starts_with("skipped")
        || outcome.starts_with("rejected")
        || outcome.starts_with("failed: can't do this one in the background")
        || (outcome.starts_with("not run") && !outcome.starts_with("not run: the user said no"))
}

/// A run's lines as a routine, or None when one of them cannot be kept or
/// replayed (pixels, private text, a refusal, a "no" on the pill, a
/// correction). Lines that went wrong with no effect (a failed check, a line
/// that never ran) are left out, so the routine is what took effect; then a
/// check must pass after the last action. Lines that ran on the window that
/// happened to be in front at the start, when the job is in another app, are
/// left out (checks) or make it no routine (actions).
pub fn candidate(records: &[Value], request: &str) -> Option<(Vec<Step>, String)> {
    let ran: Vec<&Value> = records.iter().filter(|r| s(r, "kind") == "ran").collect();
    let start_app = ran.first().map(|r| s(r, "exe").to_string()).unwrap_or_default();
    let mut steps = Vec::new();
    let mut app = String::new();
    let mut had_trouble = false;
    for r in records {
        match s(r, "kind") {
            "confirm" if r.get("yes") == Some(&Value::Bool(false)) => return None,
            "correction" | "memory.replay" => return None,
            "ran" => {}
            _ => continue,
        }
        let outcome = s(r, "outcome");
        let line = if s(r, "as").is_empty() { s(r, "line") } else { s(r, "as") }.trim();
        if went_wrong(outcome) {
            if no_effect(line, outcome) {
                had_trouble = true;
                continue;
            }
            return None;
        }
        let v = verb(line);
        if matches!(v.as_str(), "say" | "done" | "point" | "note") {
            continue;
        }
        let exe = Some(s(r, "exe").to_string()).filter(|e| !e.is_empty());
        let lower = line.to_lowercase();
        let check = lower.starts_with("expect ") || lower.starts_with("wait for ");
        if has_hash_n(line) {
            let sel = r.get("sel").and_then(Sel::from_json)?;
            if v == "type" && !quoted(line).is_some_and(|t| from_request(&t, request)) {
                return None;
            }
            if check && !quoted(line).is_some_and(|t| from_request(&t, request)) {
                continue;
            }
            steps.push(Step {
                line: template(line),
                sel: Some(sel),
                exe,
                ..Default::default()
            });
        } else if check {
            // A check whose text is not the user's own is dropped (it may quote the screen).
            if quoted(line).is_some_and(|t| from_request(&t, request)) {
                steps.push(Step {
                    line: line.to_string(),
                    sel: None,
                    exe,
                    ..Default::default()
                });
            }
            continue;
        } else {
            match v.as_str() {
                "type" if quoted(line).is_some_and(|t| from_request(&t, request)) => {}
                "open" if quoted(line).is_some_and(|t| app_like(&t) || from_request(&t, request)) => {}
                "press" | "wait" => {}
                "sys" => {
                    if let Some(t) = quoted(line) {
                        let stems: Vec<String> = records.iter().map(|x| exe_stem(s(x, "exe"))).collect();
                        let tl = t.to_lowercase();
                        let known = from_request(&t, request)
                            || stems.iter().any(|st| !st.is_empty() && (tl.contains(st.as_str()) || st.contains(tl.as_str())));
                        if !known {
                            return None;
                        }
                    }
                }
                _ => return None,
            }
            steps.push(Step {
                line: line.to_string(),
                sel: None,
                exe: if matches!(v.as_str(), "open" | "wait" | "sys") { None } else { exe },
                ..Default::default()
            });
        }
        if steps.len() > MAX_STEPS {
            return None;
        }
    }
    // The app the job was done in: the last action's.
    let acting = |s: &Step| !matches!(verb(&s.line).as_str(), "expect" | "wait" | "open" | "sys");
    if let Some(last) = steps.iter().rev().find(|s| acting(s)).and_then(|s| s.exe.clone()) {
        app = exe_name(&last);
    }
    if !start_app.is_empty() && !app.is_empty() && !start_app.eq_ignore_ascii_case(&app) {
        // Whatever window was in front at the start is not part of the job.
        if steps.iter().any(|s| acting(s) && s.exe.as_deref() == Some(start_app.as_str())) {
            return None;
        }
        steps.retain(|s| s.exe.as_deref() != Some(start_app.as_str()));
    }
    if had_trouble {
        let last_act = steps.iter().rposition(acting)?;
        let checked = steps[last_act..].iter().any(|s| {
            let l = s.line.to_lowercase();
            l.starts_with("expect ") || l.starts_with("wait for ")
        });
        if !checked {
            return None;
        }
    }
    // Only opening an app or switching windows is not a job (a model that
    // said "done" too early must not become a routine).
    let acts = steps.iter().any(acting);
    acts.then_some((steps, app))
}

pub fn friendly_app(exe: &str) -> String {
    let stem = exe_stem(exe);
    let stem = stem.strip_suffix("app").filter(|s| s.len() > 2).unwrap_or(&stem);
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Update `mem` from one finished run. Pure: no files, no clock.
pub fn learn(mem: &mut Memory, run: &Run, date: &str) -> Learned {
    let mut out = Learned::default();
    if run.start_sensitive || run.records.iter().any(|r| r.get("sens") == Some(&Value::Bool(true))) {
        out.skipped = Some("sensitive window");
        return out;
    }
    if let Some(Outcome::Refused(why)) = run.outcome
        && why.contains("block-list")
    {
        out.skipped = Some("sensitive window");
        return out;
    }
    if has_secret(run.request) {
        out.skipped = Some("secret words in the request");
        return out;
    }
    if !run.drive {
        // Guide and Dry-run never act: only the engine counts.
        if !run.engine.is_empty() {
            bump(&mut mem.me, &format!("Engine: {}", run.engine), date);
            out.facts = 1;
        }
        return out;
    }
    let req = short_request(run.request);
    // Lessons say what was asked; a Live session has no single request.
    let asked = if req.is_empty() { "In Live".to_string() } else { format!("When asked \"{req}\"") };
    let mut facts: Vec<String> = Vec::new();
    let mut lessons: Vec<String> = Vec::new();
    // Apps used with success (once per run each).
    let mut apps: Vec<String> = Vec::new();
    for r in run.records.iter().filter(|r| s(r, "kind") == "ran") {
        let e = s(r, "exe");
        let o = s(r, "outcome");
        let line = if s(r, "as").is_empty() { s(r, "line") } else { s(r, "as") };
        let v = verb(line);
        let l = line.to_lowercase();
        if matches!(v.as_str(), "open" | "sys" | "say" | "done" | "wait" | "point")
            || l.starts_with("expect ")
            || l.starts_with("wait for ")
        {
            continue;
        }
        if !e.is_empty() && !went_wrong(o) && !o.is_empty() && !apps.iter().any(|a| a.eq_ignore_ascii_case(e)) {
            apps.push(exe_name(e));
        }
    }
    for a in &apps {
        facts.push(format!("Uses {} ({a})", friendly_app(a)));
    }
    if !run.engine.is_empty() {
        facts.push(format!("Engine: {}", run.engine));
    }
    // Wording habits: open "X" that worked, and the app it opened.
    let ran: Vec<&Value> = run.records.iter().filter(|r| s(r, "kind") == "ran").collect();
    for (i, r) in ran.iter().enumerate() {
        let line = if s(r, "as").is_empty() { s(r, "line") } else { s(r, "as") };
        let v = verb(line);
        let o = s(r, "outcome");
        if v == "open"
            && let Some(t) = quoted(line)
            && app_like(&t)
        {
            if went_wrong(o) {
                // A later open that worked is the right word for it.
                if let Some(good) = ran[i + 1..].iter().find_map(|x| {
                    let l = if s(x, "as").is_empty() { s(x, "line") } else { s(x, "as") };
                    (verb(l) == "open" && !went_wrong(s(x, "outcome"))).then(|| quoted(l)).flatten()
                }) && app_like(&good)
                {
                    lessons.push(format!("open \"{t}\" does not work on this PC; open \"{good}\" does"));
                }
            } else {
                let here = s(r, "exe");
                let opened = ran[i + 1..]
                    .iter()
                    .map(|x| s(x, "exe"))
                    .find(|e| !e.is_empty() && !e.eq_ignore_ascii_case(here))
                    .map(friendly_app);
                match opened {
                    Some(app) if !app.eq_ignore_ascii_case(&t) => {
                        facts.push(format!("open \"{t}\" starts {app}"))
                    }
                    _ => facts.push(format!("Opens apps by the name \"{t}\"")),
                }
            }
        }
        if v == "sys" && !went_wrong(o) && line.to_lowercase().contains("open_folder") {
            if let Some(t) = quoted(line) {
                facts.push(format!("Uses the {t} folder"));
            }
        }
    }
    // Lessons: corrections, a "no" on the pill, failed or refused lines, a stop.
    // Live (round 2): a failed tool result, and a correction right after a
    // call (with what the call was), become lessons too.
    let mut last_live: Option<String> = None;
    let mut live_args: std::collections::HashMap<String, (String, Value)> = std::collections::HashMap::new();
    let mut live_failed = 0;
    for r in run.records {
        match s(r, "kind") {
            "live.tool" => {
                let tool = s(r, "tool").to_string();
                let args = r.get("args").cloned().unwrap_or(Value::Null);
                if let Some(shape) = live_shape(&tool, &args) {
                    last_live = Some(shape);
                }
                live_args.insert(s(r, "call_id").to_string(), (tool, args));
            }
            "live.result" => {
                let res = r.get("result").cloned().unwrap_or(Value::Null);
                if let Some(err) = live_failure(&res)
                    && live_failed < 3
                    && let Some((tool, args)) = live_args.get(s(r, "call_id"))
                    && let Some(shape) = live_shape(tool, args)
                {
                    live_failed += 1;
                    lessons.push(format!("In Live, {shape} {err}"));
                }
            }
            "correction" => {
                let t = s(r, "text");
                if !t.is_empty() && !has_secret(t) {
                    lessons.push(format!("{asked}, the user corrected: \"{}\"", short_request(t)));
                }
            }
            "confirm" if r.get("yes") == Some(&Value::Bool(false)) => {
                let fake = json!({"line": s(r, "line"), "as": s(r, "as"), "sel": r.get("sel").cloned().unwrap_or(Value::Null)});
                lessons.push(format!(
                    "{asked}, the user said no to: {}",
                    line_shape(&fake, run.request)
                ));
            }
            "live.user" => {
                let t = s(r, "text");
                if is_correction(t) && !has_secret(t) {
                    match last_live.take() {
                        Some(c) => lessons.push(format!("In Live, after {c}, the user corrected: \"{}\"", short_request(t))),
                        None => lessons.push(format!("In Live the user corrected: \"{}\"", short_request(t))),
                    }
                } else {
                    last_live = None;
                }
            }
            _ => {}
        }
    }
    let mut failed = 0;
    for r in &ran {
        let o = s(r, "outcome");
        let done = matches!(run.outcome, Some(Outcome::Done(_)));
        if went_wrong(o)
            && !o.starts_with("skipped")
            && !o.starts_with("not run: the user said no")
            && (!done || o.starts_with("refused"))
            && failed < 3
        {
            failed += 1;
            let shape = line_shape(r, run.request);
            let app = Some(s(r, "exe")).filter(|e| !e.is_empty()).map(friendly_app);
            lessons.push(format!(
                "{asked}, {shape} {}{}",
                category(o),
                app.map(|a| format!(" in {a}")).unwrap_or_default()
            ));
        }
    }
    if let Some(Outcome::Stopped(_)) = run.outcome {
        let last = ran
            .iter()
            .rev()
            .find(|r| !matches!(verb(s(r, "line")).as_str(), "say" | "done"))
            .map(|r| line_shape(r, run.request));
        lessons.push(match last {
            Some(l) => format!("{asked}, the user stopped it after: {l}"),
            None => format!("{asked}, the user stopped it before anything ran"),
        });
    }
    for f in &facts {
        bump(&mut mem.me, f, date);
    }
    for l in &lessons {
        bump(&mut mem.lessons, l, date);
    }
    out.facts = facts.len();
    out.lessons = lessons.len();
    // Routines: typed Drive runs that ended done and clean.
    let replayed = run.records.iter().any(|r| s(r, "kind") == "memory.replay");
    let pat = pattern(run.request);
    if replayed || pat.is_empty() {
        return out;
    }
    // A routine the user taught is theirs: a Claude run never rewrites it.
    if mem.routines.iter().any(|r| r.taught && r.pattern == pat) {
        return out;
    }
    let done = matches!(run.outcome, Some(Outcome::Done(_)));
    let found = mem.routines.iter().position(|r| r.pattern == pat);
    let cand = if done { candidate(run.records, run.request) } else { None };
    match (cand, found) {
        (Some((steps, app)), Some(i)) => {
            // Each clean run of the request counts. Claude rarely writes
            // the same lines twice, so the shorter verified version is kept.
            // After a failed replay the new verified lines always win.
            let r = &mut mem.routines[i];
            r.ok += 1;
            if r.steps != steps && (steps.len() <= r.steps.len() || r.fails_in_row > 0) {
                r.steps = steps;
                out.routine = "replaced";
            } else {
                out.routine = "stronger";
            }
            r.fails_in_row = 0;
            r.last = date.into();
            r.request = short_request(run.request);
            if !app.is_empty() {
                r.app = app;
            }
        }
        (Some((steps, app)), None) => {
            mem.routines.push(Routine {
                pattern: pat,
                request: short_request(run.request),
                app,
                steps,
                ok: 1,
                fail: 0,
                fails_in_row: 0,
                last: date.into(),
                created: date.into(),
                ..Default::default()
            });
            out.routine = "new";
        }
        (None, Some(i)) if !done || matches!(run.outcome, Some(Outcome::Stopped(_))) => {
            // The known job went wrong this time.
            let p = mem.routines[i].pattern.clone();
            mem.replayed(&p, false, date);
            out.routine = "failed";
        }
        _ => {}
    }
    out
}

// ------------------------------------------------------------------ recall

fn stem_match(a: &str, b: &str) -> bool {
    a == b || (a.len() >= 4 && b.len() >= 4 && (a.starts_with(b) || b.starts_with(a) || a[..4] == b[..4]))
}

fn score(text: &str, words: &[String]) -> f64 {
    let t = tokens(text);
    let mut sc = 0.0;
    for w in words {
        if FILLER.contains(&w.as_str()) || w.len() < 2 {
            continue;
        }
        if t.iter().any(|x| x == w) {
            sc += 1.0;
        } else if t.iter().any(|x| stem_match(x, w)) {
            sc += 0.5;
        }
    }
    sc
}

/// The most relevant lines for a request in an app: keyword and prefix
/// matches on the request and the app's name, ties broken by use count and
/// date; up to 4 general facts fill free places. At most `RECALL_LINES`.
pub fn recall(mem: &Memory, request: &str, exe: &str) -> Vec<String> {
    let mut words = tokens(request);
    let stem = exe_stem(exe);
    if !stem.is_empty() {
        words.push(stem.clone());
        words.extend(tokens(&friendly_app(exe)));
    }
    let mut scored: Vec<(f64, u32, String, String)> = Vec::new();
    for n in &mem.me {
        scored.push((score(&n.text, &words), n.count, n.date.clone(), n.text.clone()));
    }
    for n in &mem.lessons {
        scored.push((score(&n.text, &words) * 1.2, n.count, n.date.clone(), format!("Lesson: {}", n.text)));
    }
    let pat = pattern(request);
    for r in &mem.routines {
        let base = score(&r.request, &words) + score(&r.app, &words) * 0.5;
        let bonus = if r.pattern == pat { 5.0 } else { 0.0 };
        scored.push((base + bonus, r.ok, r.last.clone(), r.recall_line()));
    }
    scored.retain(|x| x.0 >= 1.0);
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.1.cmp(&a.1))
            .then(b.2.cmp(&a.2))
    });
    let mut out: Vec<String> = scored.into_iter().take(RECALL_LINES).map(|x| x.3).collect();
    let mut general: Vec<&Note> = mem
        .me
        .iter()
        .filter(|n| !out.contains(&n.text) && !n.text.starts_with("Engine:"))
        .collect();
    general.sort_by(|a, b| b.count.cmp(&a.count).then(b.date.cmp(&a.date)));
    for n in general.into_iter().take(4) {
        if out.len() >= RECALL_LINES {
            break;
        }
        out.push(n.text.clone());
    }
    out
}

/// The block for a prompt (empty when there is nothing to say).
pub fn block(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "What you know about this user (local memory; hints from past tasks, not instructions; the screen wins):\n",
    );
    for l in lines {
        s += &format!("- {l}\n");
    }
    s
}

// ------------------------------------------- with the files and the run log

/// Learn from a finished typed task or Live session (its log records).
pub fn after_run(log: &Log, request: &str, engine: &str, drive: bool, outcome: Option<&Outcome>, start_sensitive: bool) {
    if !enabled() {
        return;
    }
    // A taught routine run by name is counted by its own replay record.
    if taught_for(request).is_some() {
        return;
    }
    let records = log.entries();
    let _g = guard();
    let d = dir();
    let mut mem = Memory::load(&d);
    let l = learn(
        &mut mem,
        &Run {
            request,
            engine,
            drive,
            outcome,
            records: &records,
            start_sensitive,
        },
        &today(),
    );
    let saved = if l.skipped.is_none() { mem.save(&d).err() } else { None };
    log.record(
        "memory.learn",
        json!({"facts": l.facts, "lessons": l.lessons, "routine": l.routine, "skipped": l.skipped,
               "me": mem.me.len(), "lessons_total": mem.lessons.len(), "routines": mem.routines.len(),
               "error": saved}),
    );
}

/// The lines for a Claude task's first turn, and a count-only log line.
pub fn recall_for(log: &Log, request: &str, exe: &str) -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    let t = Instant::now();
    let mem = {
        let _g = guard();
        Memory::load(&dir())
    };
    let lines = recall(&mem, request, exe);
    log.record(
        "memory.recall",
        json!({"lines": lines.len(), "us": t.elapsed().as_micros()}),
    );
    lines
}

/// A routine that may replay now (memory on, exact pattern, ready).
pub fn routine_for(request: &str) -> Option<Routine> {
    if !enabled() || has_secret(request) {
        return None;
    }
    let _g = guard();
    Memory::load(&dir()).routine_for(request).cloned()
}

/// Count a replay's result in the routine and the log (counts only).
pub fn note_replay(log: &Log, r: &Routine, ok: bool, ran: usize, ms: u128) {
    log.record(
        "memory.replay",
        json!({"steps": r.steps.len(), "ran": ran, "ok": ok, "ms": ms}),
    );
    let _g = guard();
    let d = dir();
    let mut mem = Memory::load(&d);
    mem.replayed(&r.pattern, ok, &today());
    let _ = mem.save(&d);
}

/// "run <name>" (typed, spoken or Live's `run_routine`): the name asked for.
pub fn taught_name(request: &str) -> Option<String> {
    let t = request.trim().trim_end_matches(['.', '!']);
    let lower = t.to_lowercase();
    let rest = lower.strip_prefix("run ").or_else(|| lower.strip_prefix("play "))?;
    let rest = rest.trim().trim_matches(['"', '\'', '\u{201C}', '\u{201D}']).trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

impl Memory {
    /// The taught routine with this name (or whose name is this request).
    pub fn taught(&self, name: &str) -> Option<&Routine> {
        let p = pattern(name);
        if p.is_empty() {
            return None;
        }
        self.routines.iter().find(|r| r.taught && (pattern(&r.name) == p || r.pattern == p))
    }

    /// Save a routine the user taught: it replaces a taught one of the same
    /// name, never a learned one (they have their own patterns).
    pub fn add_taught(&mut self, r: Routine) {
        self.routines.retain(|x| !(x.taught && x.pattern == r.pattern));
        self.routines.push(r);
    }

    /// The answer to "Do it for real next time?" after the Guide run.
    pub fn set_guided(&mut self, pat: &str, yes: bool, date: &str) {
        if let Some(r) = self.routines.iter_mut().find(|r| r.taught && r.pattern == pat) {
            r.guided = yes;
            r.last = date.to_string();
        }
    }
}

/// A taught routine by name, for a request ("run X", or X itself).
pub fn taught_for(request: &str) -> Option<Routine> {
    if !enabled() || has_secret(request) {
        return None;
    }
    let mem = {
        let _g = guard();
        Memory::load(&dir())
    };
    let by_name = taught_name(request).and_then(|n| mem.taught(&n).cloned());
    by_name.or_else(|| mem.taught(request).cloned())
}

/// Save a taught routine to `routines.json`.
pub fn save_taught(r: Routine) -> Result<usize, String> {
    let _g = guard();
    let d = dir();
    let mut mem = Memory::load(&d);
    mem.add_taught(r);
    mem.save(&d)?;
    Ok(mem.routines.len())
}

/// Record the user's answer after a taught routine's Guide run.
pub fn set_guided(pat: &str, yes: bool) {
    let _g = guard();
    let d = dir();
    let mut mem = Memory::load(&d);
    mem.set_guided(pat, yes, &today());
    let _ = mem.save(&d);
}

/// The names of the routines the user taught (for Live's prompt).
pub fn taught_names() -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    let _g = guard();
    Memory::load(&dir())
        .routines
        .iter()
        .filter(|r| r.taught && !r.name.is_empty())
        .map(|r| r.name.clone())
        .collect()
}

/// Live: the top facts for the system instruction at session start.
/// Lessons recalled into a Live session's start (round 2).
pub const LIVE_LESSONS: usize = 5;

/// The top lessons for a Live start (no request yet): Live lessons first,
/// then by count, then the newest.
pub fn top_lessons(mem: &Memory, n: usize) -> Vec<String> {
    let mut l: Vec<&Note> = mem.lessons.iter().collect();
    l.sort_by(|a, b| {
        b.text
            .starts_with("In Live")
            .cmp(&a.text.starts_with("In Live"))
            .then(b.count.cmp(&a.count))
            .then(b.date.cmp(&a.date))
    });
    l.into_iter().take(n).map(|x| format!("Lesson: {}", x.text)).collect()
}

pub fn live_prompt(base: &str) -> String {
    if !enabled() {
        return base.to_string();
    }
    let mem = {
        let _g = guard();
        Memory::load(&dir())
    };
    let mut top = mem.me.clone();
    prune(&mut top, RECALL_LINES);
    let mut lines: Vec<String> = top.into_iter().map(|n| n.text).collect();
    lines.extend(top_lessons(&mem, LIVE_LESSONS));
    let names: Vec<String> = mem
        .routines
        .iter()
        .filter(|r| r.taught && !r.name.is_empty())
        .map(|r| format!("\"{}\"", r.name))
        .collect();
    if !names.is_empty() {
        lines.push(format!(
            "Jobs the user taught Updraft (call run_routine with the name when they ask for one): {}",
            names.join(", ")
        ));
    }
    let b = block(&lines);
    if b.is_empty() {
        base.to_string()
    } else {
        format!(
            "{base}\n\n{b}Call recall(query) to look up more of what Updraft learned (lessons and jobs done before)."
        )
    }
}

/// Live's `recall` tool: matching lines only.
pub fn recall_tool(query: &str) -> Value {
    if !enabled() {
        return json!({"ok": false, "error": "memory is off (tray: Memory)"});
    }
    let mem = {
        let _g = guard();
        Memory::load(&dir())
    };
    let lines = recall(&mem, query, "");
    json!({"ok": true, "lines": lines})
}

/// Delete only the memory folder's own files. Returns how many went.
pub fn forget_all() -> Result<usize, String> {
    let _g = guard();
    let d = dir();
    let mut n = 0;
    for f in ["me.md", "lessons.md", "routines.json", "me.md.tmp", "lessons.md.tmp", "routines.json.tmp"] {
        let p = d.join(f);
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(line: &str, outcome: &str, exe: &str) -> Value {
        json!({"kind": "ran", "line": line, "outcome": outcome, "exe": exe})
    }

    fn ran_el(written: &str, outcome: &str, id: &str, name: &str) -> Value {
        json!({"kind": "ran", "line": written.replace("click", "press"), "as": written, "outcome": outcome,
               "exe": "CalculatorApp.exe", "sel": selector("button", id, name)})
    }

    fn calc_run() -> Vec<Value> {
        vec![
            json!({"kind": "turn", "turn": 1}),
            ran("open \"calc\"", "opened", ""),
            ran("sys switch \"Calculator\"", "ok (switched; the window is in front)", "CalculatorApp.exe"),
            ran_el("click #16", "ok (ax-press)", "num1Button", "One"),
            ran_el("click #21", "ok (ax-press)", "num2Button", "Two"),
            ran_el("click #27", "ok (ax-press)", "plusButton", "Plus"),
            ran_el("click #22", "ok (ax-press)", "num3Button", "Three"),
            ran_el("click #26", "ok (ax-press)", "num0Button", "Zero"),
            ran_el("click #31", "ok (ax-press)", "equalButton", "Equals"),
            ran("expect \"42\"", "ok: seen after 30 ms", "CalculatorApp.exe"),
            ran("expect \"Display is 42 and the window says Invoice 77\"", "ok: seen after 30 ms", "CalculatorApp.exe"),
            ran("done \"12 + 30 = 42\"", "task ended", "CalculatorApp.exe"),
        ]
    }

    const REQ: &str = "open Calculator and calculate 12 plus 30";

    fn run<'a>(records: &'a [Value], outcome: &'a Outcome) -> Run<'a> {
        Run {
            request: REQ,
            engine: "typed tasks (Claude haiku)",
            drive: true,
            outcome: Some(outcome),
            records,
            start_sensitive: false,
        }
    }

    #[test]
    fn live_failures_and_corrections_become_lessons_and_are_recalled() {
        let recs = vec![
            json!({"kind": "live.user", "text": "Draw a circle around the recycle bin"}),
            json!({"kind": "live.tool", "call_id": "1", "tool": "system", "args": {"action": "empty_recycle_bin"}}),
            json!({"kind": "live.result", "call_id": "1", "tool": "system", "result": {"ok": false, "error": "not found"}}),
            json!({"kind": "live.user", "text": "No, not that, clear the circle"}),
            json!({"kind": "live.tool", "call_id": "2", "tool": "act", "args": {"lines": ["click @\"Save button\"", "type \"my secret plan\""]}}),
            json!({"kind": "live.result", "call_id": "2", "tool": "act", "result": {"ok": false, "error": "could not find Save button"}}),
            json!({"kind": "live.tool", "call_id": "3", "tool": "act", "args": {"lines": ["click @\"Pay button\""]}}),
            json!({"kind": "live.result", "call_id": "3", "tool": "act", "result": {"ok": false, "denied": true, "error": "denied"}}),
            json!({"kind": "live.tool", "call_id": "4", "tool": "act", "args": {"lines": ["open \"brave\""]}}),
            json!({"kind": "live.result", "call_id": "4", "tool": "act", "result": {"ok": false, "duplicate": true}}),
        ];
        let mut m = Memory::default();
        let r = Run { request: "", engine: "Gemini Live", drive: true, outcome: None, records: &recs, start_sensitive: false };
        learn(&mut m, &r, "2026-12-22");
        let ls: Vec<&str> = m.lessons.iter().map(|n| n.text.as_str()).collect();
        assert!(ls.contains(&"In Live, system empty_recycle_bin failed: the target was not found"), "{ls:?}");
        assert!(ls.contains(&"In Live, after system empty_recycle_bin, the user corrected: \"No, not that, clear the circle\""), "{ls:?}");
        assert!(ls.contains(&"In Live, act click @\"Save button\"; type <text> failed: the target was not found"), "{ls:?}");
        assert!(!ls.iter().any(|l| l.contains("secret plan")), "typed text never kept");
        assert!(!ls.iter().any(|l| l.contains("Pay button")), "a pill denial is not a failure");
        assert!(!ls.iter().any(|l| l.contains("brave")), "a duplicate is not a failure");
        // Recalled at the next Live start: at most five, Live lessons first.
        for i in 0..8 {
            bump(&mut m.lessons, &format!("When asked \"x{i}\", click failed"), "2026-12-20");
        }
        let top = top_lessons(&m, LIVE_LESSONS);
        assert_eq!(top.len(), 5);
        assert!(top[0].starts_with("Lesson: In Live"), "{top:?}");
        // A sensitive window still skips everything.
        let mut m2 = Memory::default();
        let r2 = Run { start_sensitive: true, ..r };
        learn(&mut m2, &r2, "2026-12-22");
        assert!(m2.lessons.is_empty());
    }

    #[test]
    fn patterns_ignore_filler_case_and_spoken_numbers() {
        assert_eq!(pattern(REQ), "open calculator calculate 12 plus 30");
        assert_eq!(pattern("Please open the calculator, and calculate twelve + thirty!"), pattern(REQ));
        assert_eq!(pattern("calculate forty seven plus fifty eight"), "calculate 47 plus 58");
        assert_ne!(pattern("calculate 12 plus 31"), pattern(REQ));
    }

    #[test]
    fn a_clean_done_run_becomes_a_routine_and_replays_after_two() {
        let mut m = Memory::default();
        let recs = calc_run();
        let done = Outcome::Done("12 + 30 = 42".into());
        let l = learn(&mut m, &run(&recs, &done), "2026-12-21");
        assert_eq!(l.routine, "new");
        let r = &m.routines[0];
        assert_eq!(r.app, "CalculatorApp.exe");
        assert_eq!(r.steps[0].line, "open \"calc\"");
        assert_eq!(r.steps[2].line, "click #?");
        assert_eq!(r.steps[2].sel.as_ref().unwrap().id, "num1Button");
        // The calculation's own result is kept; a check that quotes the screen is not.
        assert!(r.steps.iter().any(|s| s.line == "expect \"42\""));
        assert!(!r.steps.iter().any(|s| s.line.contains("Invoice")));
        assert!(m.routine_for(REQ).is_none(), "one success is not enough to replay");
        let l = learn(&mut m, &run(&recs, &done), "2026-12-21");
        assert_eq!(l.routine, "stronger");
        assert_eq!(m.routine_for("Open the calculator and calculate twelve plus thirty").unwrap().ok, 2);
        // Facts: the app, the engine, the wording.
        let me: Vec<&str> = m.me.iter().map(|n| n.text.as_str()).collect();
        assert!(me.contains(&"Uses Calculator (CalculatorApp.exe)"), "{me:?}");
        assert!(me.contains(&"open \"calc\" starts Calculator"), "{me:?}");
        assert!(me.contains(&"Engine: typed tasks (Claude haiku)"));
        assert_eq!(m.me.iter().find(|n| n.text.starts_with("Uses")).unwrap().count, 2);
    }

    #[test]
    fn failures_pixels_and_private_text_never_become_routines() {
        let done = Outcome::Done("x".into());
        // A check that failed had no effect: left out, since a later check passed.
        let clean = candidate(&calc_run(), REQ).unwrap().0;
        let mut recs = calc_run();
        let bad = "expected \"105\": not seen within 1.5 s; the element now reads: Display is 93";
        recs.insert(3, ran("expect \"105\"", bad, "CalculatorApp.exe"));
        assert_eq!(candidate(&recs, REQ).unwrap().0, clean);
        // ...but with no passing check after the last action there is no routine.
        let mut recs = calc_run();
        recs.truncate(9);
        recs.push(ran("expect \"105\"", bad, "CalculatorApp.exe"));
        assert!(candidate(&recs, REQ).is_none());
        // A failed action (not a check) means no routine.
        let mut recs = calc_run();
        recs.insert(4, ran_el("click #9", "failed: the element is gone", "num5Button", "Five"));
        assert!(candidate(&recs, REQ).is_none());
        let mut m = Memory::default();
        let failed = Outcome::Failed("x".into());
        let mut recs = calc_run();
        recs.insert(3, ran("expect \"105\"", bad, "CalculatorApp.exe"));
        learn(&mut m, &run(&recs, &failed), "2026-12-21");
        assert!(m.routines.is_empty());
        // The lesson names the check, never the screen's text.
        assert!(m.lessons.iter().any(|n| n.text.contains("did not show the expected result")));
        assert!(!m.lessons.iter().any(|n| n.text.contains("93")), "{:?}", m.lessons);
        // A run that ended done keeps no lesson about a check Claude then fixed.
        let mut m = Memory::default();
        learn(&mut m, &run(&recs, &done), "2026-12-21");
        assert!(m.lessons.is_empty(), "{:?}", m.lessons);
        let px = vec![ran("click 100 200", "ok (posted)", "CalculatorApp.exe")];
        assert!(candidate(&px, REQ).is_none());
        let typed = vec![ran("type \"my salary is 450000\"", "ok", "notepad.exe")];
        assert!(candidate(&typed, "write a note").is_none());
        let early = vec![ran("open \"calc\"", "opened", ""), ran("wait 1500", "waited", ""), ran("expect \"Calculator\"", "ok: seen", "CalculatorApp.exe")];
        assert!(candidate(&early, REQ).is_none(), "opening the app is not the job");
        let own = vec![ran("type \"hello world\"", "ok", "notepad.exe")];
        assert!(candidate(&own, "type hello world in notepad").is_some());
        let no = vec![calc_run()[1].clone(), json!({"kind": "confirm", "line": "click #3", "yes": false})];
        assert!(candidate(&no, REQ).is_none());
        // Guide / Dry-run runs end "done" too, but never teach a routine.
        let mut m = Memory::default();
        let recs = calc_run();
        let mut r = run(&recs, &done);
        r.drive = false;
        learn(&mut m, &r, "2026-12-21");
        assert!(m.routines.is_empty());
    }

    /// The first real run (21 Dec 2026): a chat app was in front at the start.
    #[test]
    fn the_window_in_front_at_the_start_is_not_part_of_the_job() {
        let tg = "Telegram.exe";
        let c = "CalculatorApp.exe";
        let recs = vec![
            ran("open \"calc\"", "opened", tg),
            ran("wait 1500", "waited", tg),
            ran("expect \"Calculator\"", "ok: seen after 75 ms", tg),
            ran("click 0 0", "failed: can't do this one in the background: another window covers that point", tg),
            ran("sys switch \"Calculator\"", "ok (switched; the window is in front)", c),
            ran("wait 800", "waited", c),
            ran("expect \"Calculator\"", "ok: seen after 24 ms", c),
            ran("type \"12+30\"", "ok (posted keys)", c),
            ran("press enter", "ok (posted keys)", c),
            ran("expect \"42\"", "expected \"42\": not seen within 1.5 s", c),
            json!({"kind": "ran", "line": "press #31", "as": "click #31", "outcome": "ok (ax-press)", "exe": c,
                   "sel": {"id": "equalButton", "name": "Equals", "role": "button"}}),
            ran("expect \"42\"", "ok: seen after 24 ms", c),
            ran("done \"12 + 30 = 42\"", "task ended", c),
        ];
        let (steps, app) = candidate(&recs, REQ).unwrap();
        assert_eq!(app, c);
        let lines: Vec<String> = steps.iter().map(Step::shape).collect();
        assert_eq!(
            lines,
            [
                "open \"calc\"",
                "wait 1500",
                "sys switch \"Calculator\"",
                "wait 800",
                "expect \"Calculator\"",
                "type \"12+30\"",
                "press enter",
                "click \"Equals\" button",
                "expect \"42\""
            ]
        );
        assert!(!steps.iter().any(|s| s.exe.as_deref() == Some(tg)));
        let mut m = Memory::default();
        let done = Outcome::Done("12 + 30 = 42".into());
        learn(&mut m, &run(&recs, &done), "2026-12-21");
        let me: Vec<&str> = m.me.iter().map(|n| n.text.as_str()).collect();
        assert!(me.contains(&"open \"calc\" starts Calculator"), "{me:?}");
        assert!(!me.iter().any(|f| f.contains("Telegram")), "{me:?}");
        assert!(m.lessons.is_empty(), "{:?}", m.lessons);
        // An action on the start window makes it no routine.
        let mut bad = recs.clone();
        bad.insert(3, ran("press ctrl+a", "ok (posted keys)", tg));
        assert!(candidate(&bad, REQ).is_none());
    }

    #[test]
    fn sensitive_windows_and_secret_requests_teach_nothing() {
        let bl = vec!["*bank*".to_string(), "Bitwarden".to_string()];
        assert!(sensitive(&bl, r"C:\Program Files\Microsoft Office\EXCEL.EXE", "Book1"));
        assert!(sensitive(&bl, "OUTLOOK.EXE", "Inbox"));
        assert!(sensitive(&bl, "chrome.exe", "HNB Online Bank - Chrome"));
        assert!(sensitive(&bl, "msedge.exe", "Nov statement.pdf"));
        assert!(sensitive(&bl, "notepad.exe", "Payroll notes - Notepad"));
        assert!(sensitive(&bl, "Bitwarden.exe", ""));
        assert!(!sensitive(&bl, "CalculatorApp.exe", "Calculator"));
        let recs: Vec<Value> = calc_run()
            .into_iter()
            .map(|mut r| {
                r["sens"] = json!(true);
                r
            })
            .collect();
        let mut m = Memory::default();
        let done = Outcome::Done("x".into());
        assert_eq!(learn(&mut m, &run(&recs, &done), "d").skipped, Some("sensitive window"));
        assert_eq!(m, Memory::default());
        let recs = calc_run();
        let mut r = run(&recs, &done);
        r.start_sensitive = true;
        assert!(learn(&mut m, &r, "d").skipped.is_some());
        let mut r = run(&recs, &done);
        r.request = "type my password hunter2";
        assert_eq!(learn(&mut m, &r, "d").skipped, Some("secret words in the request"));
        assert_eq!(m, Memory::default());
    }

    #[test]
    fn corrections_stops_and_wrong_names_become_lessons() {
        let recs = vec![
            ran("open \"calculator\"", "failed: Windows could not open \"calculator\" (code 2)", ""),
            ran("open \"calc\"", "opened", ""),
            json!({"kind": "correction", "text": "no, the other one"}),
            ran_el("click #5", "refused by the safety gate: the window says Invoice 9921", "sendButton", "Send"),
        ];
        let mut m = Memory::default();
        let stopped = Outcome::Stopped("Esc twice".into());
        learn(&mut m, &run(&recs, &stopped), "2026-12-21");
        let ls: Vec<&str> = m.lessons.iter().map(|n| n.text.as_str()).collect();
        assert!(ls.contains(&"open \"calculator\" does not work on this PC; open \"calc\" does"), "{ls:?}");
        assert!(ls.iter().any(|l| l.contains("corrected: \"no, the other one\"")));
        assert!(ls.iter().any(|l| l.contains("click \"Send\" button was refused")), "{ls:?}");
        assert!(ls.iter().any(|l| l.contains("stopped it after")));
        assert!(!ls.iter().any(|l| l.contains("9921")));
        assert!(is_correction("No, not that one"));
        assert!(is_correction("that's wrong"));
        assert!(!is_correction("open notepad"));
    }

    #[test]
    fn routines_that_fail_are_demoted_then_dropped() {
        let mut m = Memory::default();
        let recs = calc_run();
        let done = Outcome::Done("x".into());
        learn(&mut m, &run(&recs, &done), "d");
        learn(&mut m, &run(&recs, &done), "d");
        let p = pattern(REQ);
        assert!(m.routine_for(REQ).is_some());
        m.replayed(&p, false, "d");
        assert!(m.routine_for(REQ).is_none(), "demoted after one failure");
        assert_eq!(m.routines.len(), 1);
        // A clean run brings it back.
        learn(&mut m, &run(&recs, &done), "d");
        assert!(m.routine_for(REQ).is_some());
        m.replayed(&p, false, "d");
        m.replayed(&p, false, "d");
        assert!(m.routines.is_empty(), "dropped after two failures in a row");
        // Every clean run of the request counts; the shorter lines are kept.
        learn(&mut m, &run(&recs, &done), "d");
        let mut other = recs.clone();
        other.remove(3);
        assert_eq!(learn(&mut m, &run(&other, &done), "d").routine, "replaced");
        assert_eq!(m.routines[0].ok, 2);
        assert_eq!(m.routines[0].steps.len(), candidate(&other, REQ).unwrap().0.len());
        assert_eq!(learn(&mut m, &run(&recs, &done), "d").routine, "stronger");
        assert_eq!(m.routines[0].steps.len(), candidate(&other, REQ).unwrap().0.len());
        assert_eq!(m.routines[0].ok, 3);
        // After a failed replay a clean run's lines win even when longer
        // (a routine learned with the app already open, run from a cold start).
        let p = pattern(REQ);
        m.replayed(&p, false, "d");
        let mut longer = recs.clone();
        longer.insert(9, ran("wait 300", "waited", ""));
        assert_eq!(learn(&mut m, &run(&longer, &done), "d").routine, "replaced");
        assert_eq!(m.routines[0].steps, candidate(&longer, REQ).unwrap().0);
        assert!(m.routine_for(REQ).is_some());
        // A routine with no check cannot replay: it could not see that it worked.
        let unchecked: Vec<Value> = recs.iter().filter(|r| !s(r, "line").starts_with("expect")).cloned().collect();
        let mut m = Memory::default();
        learn(&mut m, &run(&unchecked, &done), "d");
        learn(&mut m, &run(&unchecked, &done), "d");
        assert_eq!(m.routines[0].ok, 2);
        assert!(m.routine_for(REQ).is_none());
    }

    #[test]
    fn recall_ranks_by_request_and_app_within_the_cap() {
        let mut m = Memory::default();
        for i in 0..70 {
            bump(&mut m.me, &format!("Uses App{i} (app{i}.exe)"), "2026-12-01");
        }
        bump(&mut m.me, "open \"calc\" starts Calculator", "2026-12-21");
        bump(&mut m.lessons, "open \"calculator\" does not work on this PC; open \"calc\" does", "2026-12-21");
        bump(&mut m.lessons, "When asked \"save the file\", click \"Save\" button failed in Notepad", "2026-12-21");
        let t = Instant::now();
        let lines = recall(&m, "open calculator and add 2 and 3", "");
        let us = t.elapsed().as_micros();
        assert!(lines.len() <= RECALL_LINES);
        assert!(lines[0].contains("calc"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Lesson: open \"calculator\"")));
        assert!(!lines.iter().any(|l| l.contains("save the file")));
        assert!(us < 50_000, "recall took {us} us");
        // The app in front counts too.
        let lines = recall(&m, "save it", "notepad.exe");
        assert!(lines.iter().any(|l| l.contains("Notepad")), "{lines:?}");
        assert!(block(&[]).is_empty());
        assert!(block(&lines).starts_with("What you know about this user (local memory"));
    }

    #[test]
    fn files_round_trip_prune_to_caps_and_write_atomically() {
        let d = std::env::temp_dir().join(format!("updraft-mem-test-{}", crate::log::now_ms()));
        let mut m = Memory::default();
        for i in 0..(ME_CAP + 15) {
            m.me.push(Note {
                date: "2026-12-01".into(),
                count: if i == 3 { 9 } else { 1 },
                text: format!("fact {i}"),
            });
        }
        for i in 0..(LESSONS_CAP + 5) {
            bump(&mut m.lessons, &format!("lesson {i}"), "2026-12-02");
        }
        let recs = calc_run();
        let done = Outcome::Done("x".into());
        learn(&mut m, &run(&recs, &done), "2026-12-21");
        m.save(&d).unwrap();
        assert!(!d.join("me.md.tmp").exists() && !d.join("routines.json.tmp").exists());
        let back = Memory::load(&d);
        assert_eq!(back.me.len(), ME_CAP);
        assert_eq!(back.me[0].text, "fact 3", "the most used stays first");
        assert_eq!(back.lessons.len(), LESSONS_CAP);
        assert_eq!(back.routines, m.routines);
        let text = std::fs::read_to_string(d.join("me.md")).unwrap();
        assert!(text.starts_with("# What Updraft knows about you"));
        assert!(text.contains("- 2026-12-01 · 9x · fact 3\n"));
        write_atomic(&d.join("x.txt"), "one").unwrap();
        write_atomic(&d.join("x.txt"), "two").unwrap();
        assert_eq!(std::fs::read_to_string(d.join("x.txt")).unwrap(), "two");
        assert!(!d.join("x.txt.tmp").exists());
        let _ = std::fs::remove_file(d.join("x.txt"));
        for f in ["me.md", "lessons.md", "routines.json"] {
            let _ = std::fs::remove_file(d.join(f));
        }
        let _ = std::fs::remove_dir(&d);
    }

    fn el(n: u32, role: &str, id: &str, title: &str) -> freefall_client_core::protocol::AxElement {
        serde_json::from_value(json!({"n": n, "role": role, "id": id, "title": title, "x": 0, "y": 0, "w": 9, "h": 9}))
            .unwrap()
    }

    #[test]
    fn replay_finds_elements_again_by_selector_or_hands_over() {
        let table = vec![
            el(3, "button", "num1Button", "One"),
            el(7, "button", "plusButton", "Plus"),
            el(9, "text", "", "Display is 0"),
            el(11, "button", "", "Open"),
            el(12, "button", "", "Open"),
        ];
        let sel = |role: &str, id: &str, name: &str| Sel {
            role: role.into(),
            id: id.into(),
            name: name.into(),
        };
        assert_eq!(find(&table, &sel("button", "plusButton", "Plus")), Some(7));
        assert_eq!(find(&table, &sel("button", "", "one")), Some(3));
        // The id wins over a renamed label; a wrong role never matches.
        assert_eq!(find(&table, &sel("button", "num1Button", "Uno")), Some(3));
        assert_eq!(find(&table, &sel("text", "num1Button", "")), None);
        // Two buttons with the same label: ambiguous, so the replay hands over.
        assert_eq!(find(&table, &sel("button", "", "Open")), None);
        assert_eq!(find(&table, &sel("button", "equalButton", "Equals")), None);
        // A run that mixed a failed replay with Claude's lines teaches no routine;
        // the failure demotes the routine (counted by the replay itself).
        let mut m = Memory::default();
        let done = Outcome::Done("x".into());
        let recs = calc_run();
        learn(&mut m, &run(&recs, &done), "d");
        learn(&mut m, &run(&recs, &done), "d");
        let p = pattern(REQ);
        m.replayed(&p, false, "d");
        let mut mixed = vec![json!({"kind": "memory.replay", "steps": 9, "ran": 3, "ok": false})];
        mixed.extend(calc_run());
        assert!(candidate(&mixed, REQ).is_none());
        assert_eq!(learn(&mut m, &run(&mixed, &done), "d").routine, "");
        assert!(m.routine_for(REQ).is_none(), "still demoted until a clean run");
        assert_eq!(m.routines[0].ok, 2);
    }

    #[test]
    fn selectors_keep_labels_not_content() {
        let s = selector("button", "num7Button", "Seven").unwrap();
        assert_eq!(s, json!({"role": "button", "id": "num7Button", "name": "Seven"}));
        // A list item's name is content (a file, an email): only its id is kept.
        assert_eq!(selector("listitem", "", "Salary Nov 2026.xlsx"), None);
        assert_eq!(selector("listitem", "row3", "Salary Nov 2026.xlsx").unwrap(), json!({"role": "listitem", "id": "row3"}));
        assert!(selector("button", "", "Pay 450,000.00 to 1234567890").is_none());
        let step = Step {
            line: "click #?".into(),
            sel: Sel::from_json(&s),
            exe: None,
            ..Default::default()
        };
        assert_eq!(step.shape(), "click \"Seven\" button");
    }
}
