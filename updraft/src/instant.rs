//! Model-free commands, about 1 ms: `scroll down 3`, `next tab`, `press
//! ctrl+s`, `type hello`, `open notepad`, `again` ... They become ordinary
//! lines and go through the same gate and risk floor as Claude's lines.

use freefall_lines::commands::quote;
use freefall_lines::keys::parse_combo;

#[derive(Debug, Clone, PartialEq)]
pub enum Instant {
    /// Wheel at the screen centre; positive is down, in frame pixels.
    Scroll {
        dy: i64,
    },
    /// One key combination, as the line language writes it (`ctrl+tab`).
    Keys(String),
    Type(String),
    Open(String),
    /// Run the last instant command or task again.
    Again,
}

/// Pixels of one wheel notch (three lines of 40 px).
pub const NOTCH_PX: i64 = 120;

const KEY_PHRASES: &[(&str, &str)] = &[
    ("next tab", "ctrl+tab"),
    ("previous tab", "ctrl+shift+tab"),
    ("prev tab", "ctrl+shift+tab"),
    ("new tab", "ctrl+t"),
    ("close tab", "ctrl+w"),
    ("reopen tab", "ctrl+shift+t"),
    ("back", "alt+left"),
    ("go back", "alt+left"),
    ("forward", "alt+right"),
    ("go forward", "alt+right"),
    ("reload", "f5"),
    ("refresh", "f5"),
    ("zoom in", "ctrl+="),
    ("zoom out", "ctrl+-"),
    ("reset zoom", "ctrl+0"),
    ("copy", "ctrl+c"),
    ("paste", "ctrl+v"),
    ("cut", "ctrl+x"),
    ("undo", "ctrl+z"),
    ("redo", "ctrl+y"),
    ("select all", "ctrl+a"),
    ("find", "ctrl+f"),
];

/// Text that chains steps goes to Claude, not to an instant command.
fn chains(s: &str) -> bool {
    let l = format!(" {} ", s.to_lowercase());
    [" and ", " then ", ", ", "; "].iter().any(|w| l.contains(w))
}

fn unquoted(s: &str) -> Option<String> {
    let s = s.trim();
    for q in ['"', '\''] {
        if let Some(inner) = s.strip_prefix(q).and_then(|r| r.strip_suffix(q))
            && !inner.is_empty()
        {
            return Some(inner.to_string());
        }
    }
    None
}

/// The instant command this text asks for, or None (Claude handles it).
pub fn parse(text: &str) -> Option<Instant> {
    let t = text.trim().trim_end_matches(['.', '!']);
    let lower = t.to_lowercase();
    let lower = lower.trim();
    if lower.is_empty() {
        return None;
    }
    if ["again", "do it again", "repeat", "same again"].contains(&lower) {
        return Some(Instant::Again);
    }
    if let Some((_, keys)) = KEY_PHRASES.iter().find(|(p, _)| *p == lower) {
        return Some(Instant::Keys(keys.to_string()));
    }
    let mut words = lower.split_whitespace();
    let first = words.next()?;
    let rest_lower: Vec<&str> = words.collect();
    // The original text after the first word, case kept.
    let rest = t.trim_start()[first.len()..].trim();
    match first {
        "scroll" => {
            let (dir, n) = match rest_lower.as_slice() {
                [d] => (*d, 3),
                [d, n] => (*d, n.parse::<i64>().ok().filter(|n| (1..=50).contains(n))?),
                [] => ("down", 3),
                _ => return None,
            };
            let sign = match dir {
                "down" => 1,
                "up" => -1,
                _ => return None,
            };
            Some(Instant::Scroll {
                dy: sign * n * NOTCH_PX,
            })
        }
        "press" | "hit" => {
            if rest.is_empty() || chains(rest) {
                return None;
            }
            let combo = rest.replace(' ', "");
            parse_combo(&combo, true)?;
            Some(Instant::Keys(combo.to_lowercase()))
        }
        "type" | "write" => {
            if let Some(q) = unquoted(rest) {
                return Some(Instant::Type(q));
            }
            if rest.is_empty() || chains(rest) || first == "write" {
                return None; // "write a letter to ..." is a task
            }
            Some(Instant::Type(rest.to_string()))
        }
        "open" | "launch" | "start" => {
            let target = unquoted(rest).unwrap_or_else(|| rest.to_string());
            let is_link = target.starts_with("http://") || target.starts_with("https://");
            if target.is_empty() || chains(&target) || (!is_link && target.split_whitespace().count() > 3) {
                return None;
            }
            Some(Instant::Open(target))
        }
        _ => None,
    }
}

impl Instant {
    /// The lines this runs, for a frame of `width` x `height`.
    pub fn lines(&self, width: i64, height: i64) -> Vec<String> {
        match self {
            Instant::Scroll { dy } => vec![format!("scroll {} {} 0 {dy}", width / 2, height / 2)],
            Instant::Keys(k) => vec![format!("press {k}")],
            Instant::Type(t) => vec![format!("type {}", quote(t))],
            Instant::Open(o) => vec![format!("open {}", quote(o))],
            Instant::Again => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_and_keys() {
        assert_eq!(parse("next tab"), Some(Instant::Keys("ctrl+tab".into())));
        assert_eq!(parse("Close tab."), Some(Instant::Keys("ctrl+w".into())));
        assert_eq!(parse("press ctrl+s"), Some(Instant::Keys("ctrl+s".into())));
        assert_eq!(
            parse("press Ctrl + Shift + T"),
            Some(Instant::Keys("ctrl+shift+t".into()))
        );
        assert_eq!(parse("press nonsense+q"), None);
        assert_eq!(parse("again"), Some(Instant::Again));
    }

    #[test]
    fn scrolls() {
        assert_eq!(parse("scroll down"), Some(Instant::Scroll { dy: 360 }));
        assert_eq!(parse("scroll up 5"), Some(Instant::Scroll { dy: -600 }));
        assert_eq!(parse("scroll sideways"), None);
        assert_eq!(parse("scroll down 500"), None);
        assert_eq!(Instant::Scroll { dy: 360 }.lines(1568, 882), ["scroll 784 441 0 360"]);
    }

    #[test]
    fn type_and_open() {
        assert_eq!(parse("type hello world"), Some(Instant::Type("hello world".into())));
        assert_eq!(parse("type \"a and b\""), Some(Instant::Type("a and b".into())));
        assert_eq!(parse("type hello and press enter"), None);
        assert_eq!(parse("write a letter to the bank"), None);
        assert_eq!(parse("open notepad"), Some(Instant::Open("notepad".into())));
        assert_eq!(
            parse("open https://example.com/a b"),
            Some(Instant::Open("https://example.com/a b".into()))
        );
        assert_eq!(parse("open notepad and write hello"), None);
        assert_eq!(parse("open the report I was working on yesterday"), None);
        assert_eq!(
            Instant::Type("say \"hi\"".into()).lines(10, 10),
            ["type \"say \\\"hi\\\"\""]
        );
        assert_eq!(Instant::Open("notepad".into()).lines(10, 10), ["open \"notepad\""]);
    }

    #[test]
    fn tasks_are_not_instant() {
        for t in [
            "find the cheapest flight",
            "summarise this page",
            "click the blue button",
            "",
        ] {
            assert_eq!(parse(t), None, "{t}");
        }
    }
}
