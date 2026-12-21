//! Loop guards: the same line three times in a row across turns (twelve
//! within one planned turn: "press backspace" five times is a plan, not a
//! loop), or a screen that did not change for three turns, stops the task
//! and asks the user. Each streamed line runs at most once (by turn and index).

use std::collections::HashSet;
use std::sync::OnceLock;

/// Test aid (`--test-lock app.exe`): Updraft may act only on this app's
/// windows and may only open this app. Set once at start; never in the tray app.
static TEST_LOCK: OnceLock<String> = OnceLock::new();

pub fn set_test_lock(exe: &str) {
    let _ = TEST_LOCK.set(exe_stem(exe));
}

pub fn test_lock() -> Option<&'static str> {
    TEST_LOCK.get().map(String::as_str)
}

/// "C:\\x\\CalculatorApp.exe" -> "calculatorapp".
pub fn exe_stem(exe: &str) -> String {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).trim().to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Under the test lock: a window of this program may be used.
pub fn lock_allows_window(lock: &str, exe: &str) -> bool {
    !exe.trim().is_empty() && exe_stem(exe) == exe_stem(lock)
}

/// Under the test lock: `open "text"` may run only when it names the locked
/// app itself (Calculator: "calc" or "calculator"); never a path, a URL or a
/// shell: / ms-settings: link.
pub fn lock_allows_open(lock: &str, text: &str) -> bool {
    let t = text.trim().trim_matches('"').trim().to_ascii_lowercase();
    if t.is_empty() || (t.contains([':', '/', '\\', ' ', '.']) && t != format!("{}.exe", exe_stem(lock))) {
        return false;
    }
    let t = t.strip_suffix(".exe").unwrap_or(&t);
    let stem = exe_stem(lock);
    let mut names = vec![stem.clone()];
    if stem.starts_with("calculator") {
        names.extend(["calc".to_string(), "calculator".to_string()]);
    }
    names.iter().any(|n| n == t)
}

pub const REPEAT_LIMIT: u32 = 3;
/// The same line in a row within one turn (a planned run of keys).
pub const IN_TURN_LIMIT: u32 = 12;
pub const UNCHANGED_LIMIT: u32 = 3;

#[derive(Debug, Default)]
pub struct Guards {
    last_line: Option<String>,
    repeats: u32,
    /// The turn of the last repeat, and whether the run crossed turns.
    last_turn: u32,
    crossed: bool,
    last_screen: Option<(u64, String)>,
    unchanged: u32,
    ran: HashSet<(u32, i64)>,
}

/// Lines that do not act do not count as repeats.
fn acts(line: &str) -> bool {
    let verb = line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    !matches!(verb.as_str(), "say" | "done" | "wait" | "point" | "note" | "inspect")
}

impl Guards {
    /// True the first time a (turn, index) is seen: a line never runs twice.
    pub fn once(&mut self, turn: u32, index: i64) -> bool {
        self.ran.insert((turn, index))
    }

    /// Call before running an acting line (canonical text) of `turn`.
    /// Some(reason) when it would be the third identical line in a row
    /// across turns, or the twelfth within one turn.
    pub fn line(&mut self, canonical: &str, turn: u32) -> Option<String> {
        if !acts(canonical) {
            return None;
        }
        let norm = canonical
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if self.last_line.as_deref() == Some(norm.as_str()) {
            self.repeats += 1;
            self.crossed |= turn != self.last_turn;
        } else {
            self.last_line = Some(norm);
            self.repeats = 1;
            self.crossed = false;
        }
        self.last_turn = turn;
        let limit = if self.crossed { REPEAT_LIMIT } else { IN_TURN_LIMIT };
        (self.repeats >= limit).then(|| format!("the same line ran {limit} times in a row: {canonical}"))
    }

    /// Call with each new observation after a turn that acted. Some(reason)
    /// when the screen has not changed for UNCHANGED_LIMIT turns. The screen
    /// counts as unchanged when the frame bytes are identical, or when the
    /// non-empty element table and window title are identical.
    pub fn screen(&mut self, frame: u64, table: &str) -> Option<String> {
        let same = match &self.last_screen {
            Some((f, t)) => *f == frame || (!table.is_empty() && t == table),
            None => false,
        };
        self.last_screen = Some((frame, table.to_string()));
        if same {
            self.unchanged += 1;
        } else {
            self.unchanged = 0;
        }
        (self.unchanged >= UNCHANGED_LIMIT).then(|| format!("the screen did not change for {UNCHANGED_LIMIT} turns"))
    }

    /// Whether the last observation equalled the one before (for a note to Claude).
    pub fn unchanged_turns(&self) -> u32 {
        self.unchanged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_runs_once() {
        let mut g = Guards::default();
        assert!(g.once(1, 0));
        assert!(!g.once(1, 0));
        assert!(g.once(1, 1));
        assert!(g.once(2, 0));
    }

    #[test]
    fn three_identical_lines_stop() {
        let mut g = Guards::default();
        assert_eq!(g.line("click 10 20", 1), None);
        assert_eq!(g.line("click  10 20", 2), None);
        assert!(g.line("CLICK 10 20", 3).unwrap().contains("3 times"));
        // Something else in between resets the count.
        let mut g = Guards::default();
        g.line("press down", 1);
        g.line("press down", 2);
        g.line("type \"x\"", 2);
        assert_eq!(g.line("press down", 3), None);
        // Non-acting lines never count.
        let mut g = Guards::default();
        for _ in 0..5 {
            assert_eq!(g.line("wait 500", 1), None);
        }
        // Within one planned turn a run of the same key is allowed, up to twelve.
        let mut g = Guards::default();
        for _ in 0..11 {
            assert_eq!(g.line("press backspace", 4), None);
        }
        assert!(g.line("press backspace", 4).unwrap().contains("12 times"));
        // A run that carries on into the next turn is a loop again.
        let mut g = Guards::default();
        g.line("press down", 1);
        g.line("press down", 1);
        assert!(g.line("press down", 2).unwrap().contains("3 times"));
    }

    #[test]
    fn an_unchanged_screen_for_three_turns_stops() {
        let mut g = Guards::default();
        assert_eq!(g.screen(1, "t"), None); // baseline
        assert_eq!(g.screen(1, "t"), None);
        assert_eq!(g.screen(2, "t"), None, "table unchanged counts as unchanged");
        assert_eq!(g.unchanged_turns(), 2);
        assert!(g.screen(3, "t").is_some());
        let mut g = Guards::default();
        g.screen(1, "");
        g.screen(2, "");
        assert_eq!(g.unchanged_turns(), 0, "an empty table never counts as unchanged");
        g.screen(2, "");
        g.screen(3, "a");
        assert_eq!(g.unchanged_turns(), 0);
    }

    #[test]
    fn the_test_lock_allows_only_its_app() {
        let l = "CalculatorApp.exe";
        assert!(lock_allows_window(l, "C:\\Program Files\\WindowsApps\\x\\CalculatorApp.exe"));
        assert!(lock_allows_window(l, "calculatorapp"));
        for other in ["EXCEL.EXE", "Telegram.exe", "notepad.exe", "explorer.exe", "OUTLOOK.EXE", "msedge.exe", ""] {
            assert!(!lock_allows_window(l, other), "{other}");
        }
        for ok in ["calc", "Calculator", "\"calc\"", "calculatorapp.exe"] {
            assert!(lock_allows_open(l, ok), "{ok}");
        }
        for bad in ["excel", "telegram", "notepad", "https://calc.example", "shell:AppsFolder", "C:\\calc.exe",
                    "ms-settings:sound", "calc && excel", "calc.bat", "", "brave"] {
            assert!(!lock_allows_open(l, bad), "{bad}");
        }
        assert_eq!(exe_stem("C:\\a\\Foo.EXE"), "foo");
    }
}
