//! Local checks for long jobs: `expect "text"`, `expect #N "text"`,
//! `wait for "text"` and `wait for #N "text"`. Updraft checks these on the
//! UI Automation tree itself (window title, element names and values), so a
//! plan of many lines needs a new Claude turn only when something does not
//! go as planned.
//!
//! These lines are Updraft's own: they are taken out of the stream before the
//! shared line parser (freefall-lines does not know them), and this module
//! is pure.

use freefall_client_core::protocol::AxElement;

/// How long `expect` re-reads the screen before it fails.
pub const EXPECT_MS: u64 = 1500;
/// How long `wait for` waits.
pub const WAIT_FOR_MS: u64 = 60_000;
/// Pause between reads.
pub const POLL_MS: u64 = 150;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// `expect`: shows within 1.5 s.
    Expect { n: Option<u32>, text: String },
    /// `wait for`: shows within 60 s.
    WaitFor { n: Option<u32>, text: String },
}

impl Check {
    pub fn text(&self) -> &str {
        match self {
            Check::Expect { text, .. } | Check::WaitFor { text, .. } => text,
        }
    }

    pub fn n(&self) -> Option<u32> {
        match self {
            Check::Expect { n, .. } | Check::WaitFor { n, .. } => *n,
        }
    }

    pub fn limit_ms(&self) -> u64 {
        match self {
            Check::Expect { .. } => EXPECT_MS,
            Check::WaitFor { .. } => WAIT_FOR_MS,
        }
    }
}

fn unquote(s: &str) -> Option<String> {
    let s = s.trim();
    let open = s.chars().next()?;
    let close = match open {
        '"' => '"',
        '\u{201C}' => '\u{201D}',
        '\'' => '\'',
        _ => return None,
    };
    let inner = s.strip_prefix(open)?.strip_suffix(close)?;
    let inner = inner.trim();
    (!inner.is_empty()).then(|| inner.to_string())
}

/// `expect "x"`, `expect #N "x"`, `wait for "x"`, `wait for #N "x"`.
pub fn parse(line: &str) -> Option<Check> {
    let l = line.trim();
    let lower = l.to_ascii_lowercase();
    let (rest, wait) = if lower.starts_with("expect ") {
        (&l[7..], false)
    } else if lower.starts_with("wait for ") {
        (&l[9..], true)
    } else {
        return None;
    };
    let rest = rest.trim();
    let (n, rest) = match rest.strip_prefix('#') {
        Some(r) => {
            let digits: String = r.chars().take_while(char::is_ascii_digit).collect();
            let n: u32 = digits.parse().ok()?;
            (Some(n), &r[digits.len()..])
        }
        None => (None, rest),
    };
    let text = unquote(rest)?;
    Some(if wait {
        Check::WaitFor { n, text }
    } else {
        Check::Expect { n, text }
    })
}

/// Lower case, no spaces, the usual maths signs as ASCII: "12 × 3" and
/// "12*3" are the same text.
pub fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{200E}' && *c != '\u{200F}' && *c != '\u{202A}' && *c != '\u{202C}')
        .map(|c| match c {
            '\u{00D7}' => '*',
            '\u{00F7}' => '/',
            '\u{2212}' | '\u{2013}' => '-',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn texts(e: &AxElement) -> impl Iterator<Item = &str> {
    [&e.title, &e.label, &e.value, &e.placeholder]
        .into_iter()
        .flatten()
        .map(String::as_str)
}

/// The element of the new table that is `old` (same automation id and
/// role, else same role and box).
pub fn same<'a>(table: &'a [AxElement], old: &AxElement) -> Option<&'a AxElement> {
    let id = old.id.as_deref().filter(|s| !s.is_empty());
    table
        .iter()
        .find(|e| id.is_some() && e.id.as_deref() == id && e.role == old.role)
        .or_else(|| {
            table
                .iter()
                .find(|e| e.role == old.role && (e.x, e.y, e.w, e.h) == (old.x, old.y, old.w, old.h))
        })
}

/// Whether the text shows: in the element (when given) or anywhere in the
/// window (its title, every element's name and value).
pub fn seen(text: &str, title: &str, table: &[AxElement], element: Option<&AxElement>) -> bool {
    let want = norm(text);
    if want.is_empty() {
        return false;
    }
    match element {
        Some(e) => texts(e).any(|t| norm(t).contains(&want)),
        None => norm(title).contains(&want) || table.iter().flat_map(texts).any(|t| norm(t).contains(&want)),
    }
}

/// Splits streamed text into whole lines.
#[derive(Default)]
pub struct Lines {
    buf: String,
}

impl Lines {
    pub fn feed(&mut self, text: &str) -> Vec<String> {
        self.buf.push_str(text);
        let mut out = Vec::new();
        while let Some(i) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=i).collect();
            out.push(line);
        }
        out
    }

    /// What is left without a newline.
    pub fn rest(&mut self) -> Option<String> {
        let s = std::mem::take(&mut self.buf);
        (!s.trim().is_empty()).then_some(s)
    }
}

/// Whether a line's outcome means the plan went wrong (the rest of the
/// turn is skipped and Claude looks again).
pub fn went_wrong(outcome: &str) -> bool {
    ["failed", "refused", "rejected", "not run", "stopped", "expected"]
        .iter()
        .any(|p| outcome.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(role: &str, title: &str, value: Option<&str>) -> AxElement {
        let mut v = serde_json::json!({"role": role, "title": title, "x": 1, "y": 2, "w": 3, "h": 4});
        if let Some(val) = value {
            v["value"] = val.into();
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn the_four_forms_parse_and_others_do_not() {
        assert_eq!(
            parse("expect \"42\""),
            Some(Check::Expect {
                n: None,
                text: "42".into()
            })
        );
        assert_eq!(
            parse("  expect #12 \u{201C}Display is 42\u{201D} "),
            Some(Check::Expect {
                n: Some(12),
                text: "Display is 42".into()
            })
        );
        assert_eq!(
            parse("wait for \"Saved\""),
            Some(Check::WaitFor {
                n: None,
                text: "Saved".into()
            })
        );
        assert_eq!(parse("wait for #3 'Done'").map(|c| c.n()), Some(Some(3)));
        for bad in ["wait 500", "expect", "expect 42", "expect \"\"", "expected \"x\"", "click #3", "say \"expect\""] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn text_matches_ignoring_case_spaces_and_maths_signs() {
        assert_eq!(norm("12 \u{00D7} 3 = 36"), "12*3=36");
        let table = vec![el("text", "Display is 42", None), el("field", "Name", Some("Quarterly Plan"))];
        assert!(seen("display is 42", "Calculator", &table, None));
        assert!(seen("quarterly plan", "Calculator", &table, None));
        assert!(seen("calc", "Calculator", &table, None), "the window title counts");
        assert!(!seen("43", "Calculator", &table, None));
        assert!(seen("42", "x", &table, Some(&table[0])));
        assert!(!seen("plan", "x", &table, Some(&table[0])), "only the element asked for");
    }

    #[test]
    fn the_same_element_is_found_again_by_id_or_box() {
        let mut a = el("text", "Display is 0", None);
        a.id = Some("CalculatorResults".into());
        let mut b = el("text", "Display is 42", None);
        b.id = Some("CalculatorResults".into());
        b.x = 99;
        let table = vec![el("button", "Nine", None), b];
        assert_eq!(same(&table, &a).map(|e| e.x), Some(99));
        let c = el("button", "Nine", None);
        assert!(same(&table, &c).is_some(), "same role and box");
    }

    #[test]
    fn streamed_text_splits_into_lines() {
        let mut l = Lines::default();
        assert!(l.feed("click #3\nexp").len() == 1);
        assert_eq!(l.feed("ect \"4\"\ndone"), vec!["expect \"4\"\n".to_string()]);
        assert_eq!(l.rest().as_deref(), Some("done"));
        assert_eq!(l.rest(), None);
    }

    #[test]
    fn failures_halt_and_successes_do_not() {
        for o in [
            "failed: x",
            "refused by the safety gate: y",
            "rejected: z",
            "not run: the user said no",
            "expected \"42\": not seen",
        ] {
            assert!(went_wrong(o), "{o}");
        }
        for o in ["ok (ax-press)", "shown", "waited", "seen", "dry-run: not run", "opened"] {
            assert!(!went_wrong(o), "{o}");
        }
    }
}
