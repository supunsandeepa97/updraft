//! Conversation context (Skydive brain, phase 1): the last 5 requests of
//! this session, the window and element each one worked on, and how it
//! ended. Both brains get it, so "that one", "do it again", "the other
//! email" and "make it bigger" resolve. Kept in memory only (never on disk);
//! a private window is kept as "a private window", never its title.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Requests kept.
pub const KEEP: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub request: String,
    /// The window it worked on ("Calculator (CalculatorApp.exe)"), or "".
    pub window: String,
    /// The last element it acted on ("button \"Equals\""), or "".
    pub element: String,
    pub result: String,
    pub ok: bool,
}

#[derive(Debug, Default)]
pub struct Context {
    entries: VecDeque<Entry>,
}

impl Context {
    pub fn push(&mut self, e: Entry) {
        if self.entries.len() == KEEP {
            self.entries.pop_front();
        }
        self.entries.push_back(e);
    }

    /// Newest first.
    pub fn recent(&self) -> Vec<Entry> {
        self.entries.iter().rev().cloned().collect()
    }
}

static CTX: Mutex<Context> = Mutex::new(Context { entries: VecDeque::new() });

pub fn remember(e: Entry) {
    CTX.lock().unwrap_or_else(|p| p.into_inner()).push(e);
}

pub fn recent() -> Vec<Entry> {
    CTX.lock().unwrap_or_else(|p| p.into_inner()).recent()
}

/// The window as kept: its title and program, or "a private window (App)".
pub fn window_text(block_list: &[String], exe: &str, title: &str) -> String {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    if crate::memory::sensitive(block_list, exe, title) {
        return format!("a private window ({})", crate::memory::friendly_app(exe));
    }
    let t: String = title.chars().take(80).collect();
    format!("{t:?} ({name})")
}

/// Whole requests that mean "the last one again".
const AGAIN: &[&str] = &[
    "again", "do it again", "do that again", "repeat", "repeat that", "same again", "one more time", "do the same",
    "do the same again", "again please", "do it again please",
];

/// Words that point back at something earlier.
const REFERS: &[&str] = &[
    "it", "that", "this", "those", "these", "them", "there", "other", "same", "previous", "last", "bigger", "smaller",
    "again", "one",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// The request to run ("do it again" becomes the last request).
    pub request: String,
    /// Lines for the brain's first turn.
    pub notes: Vec<String>,
    /// The request leans on earlier context.
    pub refers: bool,
}

fn norm(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Resolve a request against the recent entries (newest first).
pub fn resolve(request: &str, recent: &[Entry]) -> Resolved {
    let n = norm(request);
    let words: Vec<&str> = n.split_whitespace().collect();
    let refers = words.iter().any(|w| REFERS.contains(w));
    let mut out = Resolved {
        request: request.trim().to_string(),
        notes: Vec::new(),
        refers,
    };
    if AGAIN.contains(&n.as_str()) {
        match recent.first() {
            Some(last) => {
                out.request = last.request.clone();
                out.notes.push(format!(
                    "The user said {:?}: this repeats their last request ({:?}), which worked on {}.",
                    request.trim(),
                    last.request,
                    if last.window.is_empty() { "the screen" } else { &last.window }
                ));
            }
            None => out.notes.push("The user asked to repeat, but nothing was done yet this session: ask what.".into()),
        }
        return out;
    }
    if recent.is_empty() {
        return out;
    }
    let shown: Vec<&Entry> = if refers { recent.iter().collect() } else { recent.iter().take(1).collect() };
    let mut block = String::from(if refers {
        "Recent requests this session, newest first (use them to resolve \"that one\", \"it\", \"the other\", \"again\"; \
         the screen wins when they differ):"
    } else {
        "The previous request this session (context only):"
    });
    for (i, e) in shown.iter().enumerate() {
        block += &format!("\n{}. {:?}", i + 1, e.request);
        if !e.window.is_empty() {
            block += &format!(" -> window {}", e.window);
        }
        if !e.element.is_empty() {
            block += &format!(", element {}", e.element);
        }
        block += &format!(" -> {} ({})", if e.ok { "done" } else { "not done" }, clip(&e.result, 100));
    }
    out.notes.push(block);
    out
}

fn clip(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n {
        one.chars().take(n - 1).collect::<String>() + "\u{2026}"
    } else {
        one
    }
}

/// The context for Gemini Live's system prompt at session start.
pub fn live_block(recent: &[Entry]) -> String {
    if recent.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n\nRecent requests on this PC (newest first; for \"that one\", \"do it again\", \"the other\"):",
    );
    for e in recent {
        s += &format!(
            "\n- {:?} on {} -> {}",
            e.request,
            if e.window.is_empty() { "the screen" } else { &e.window },
            if e.ok { "done" } else { "not done" }
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(req: &str, win: &str, el: &str, ok: bool) -> Entry {
        Entry {
            request: req.into(),
            window: win.into(),
            element: el.into(),
            result: if ok { "Done: 42".into() } else { "Failed: not found".into() },
            ok,
        }
    }

    #[test]
    fn keeps_the_last_five_newest_first() {
        let mut c = Context::default();
        for i in 0..7 {
            c.push(e(&format!("r{i}"), "", "", true));
        }
        let r = c.recent();
        assert_eq!(r.len(), KEEP);
        assert_eq!(r[0].request, "r6");
        assert_eq!(r[4].request, "r2");
    }

    #[test]
    fn do_it_again_becomes_the_last_request() {
        let recent = vec![e("open calculator", "\"Calculator\" (CalculatorApp.exe)", "", true)];
        let r = resolve("Do it again!", &recent);
        assert_eq!(r.request, "open calculator");
        assert!(r.notes[0].contains("repeats their last request"));
        let none = resolve("do it again", &[]);
        assert_eq!(none.request, "do it again");
        assert!(none.notes[0].contains("ask what"));
    }

    #[test]
    fn that_one_and_the_other_get_the_recent_targets() {
        let recent = vec![
            e("open the email from Kate", "a private window (Outlook)", "list item \"Kate\"", true),
            e("make the title bold", "\"Report.docx - Word\" (WINWORD.EXE)", "", false),
        ];
        let r = resolve("now the other email", &recent);
        assert!(r.refers);
        assert_eq!(r.request, "now the other email");
        let b = &r.notes[0];
        assert!(b.contains("1. \"open the email from Kate\" -> window a private window (Outlook), element list item"));
        assert!(b.contains("2. \"make the title bold\""));
        assert!(b.contains("not done"));
        let big = resolve("make it bigger", &recent);
        assert!(big.refers && big.notes[0].contains("Recent requests"));
    }

    #[test]
    fn a_plain_request_gets_only_the_previous_one() {
        let recent = vec![e("a", "", "", true), e("b", "", "", true)];
        let r = resolve("open notepad", &recent);
        assert!(!r.refers);
        assert!(r.notes[0].starts_with("The previous request"));
        assert!(!r.notes[0].contains("\"b\""));
        assert!(resolve("open notepad", &[]).notes.is_empty());
    }

    #[test]
    fn private_windows_keep_no_title() {
        let bl = vec!["*bank*".to_string()];
        assert_eq!(window_text(&bl, r"C:\x\OUTLOOK.EXE", "Inbox - me@x.lk"), "a private window (Outlook)");
        assert_eq!(window_text(&bl, "chrome.exe", "HNB bank"), "a private window (Chrome)");
        assert_eq!(window_text(&bl, "CalculatorApp.exe", "Calculator"), "\"Calculator\" (CalculatorApp.exe)");
        assert!(live_block(&[e("x", "", "", true)]).contains("- \"x\" on the screen -> done"));
    }
}
