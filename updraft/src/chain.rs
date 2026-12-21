//! Chained requests (Skydive brain, phase 1): one utterance with several
//! jobs ("open Excel, then sort by date, and after that email it to Kate")
//! becomes an ordered job list, run one after another; the chain stops on a
//! failure or a confirm. Splitting is local and simple: on "then", "and
//! then", "after that", "afterwards", "also" and ";", never inside quotes.
//! A plain "and" between two actions is left to Claude (`unclear`): the
//! item goes as one job and Claude is told to do every part in order.
//! Pure module.

/// The most jobs one sentence becomes.
pub const MAX_ITEMS: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct Chain {
    pub items: Vec<String>,
    /// An item still holds "and" between two actions: Claude splits it.
    pub unclear: bool,
}

/// Separators, longest first (lower case, with their spaces).
const SEPS: &[&str] = &[
    ", and after that ",
    " and after that ",
    ", after that ",
    " after that ",
    ", and then ",
    " and then ",
    ", afterwards ",
    " afterwards ",
    ", then ",
    " then ",
    ", also ",
    " also ",
    "; ",
];

/// Words that end a list item on their own ("..., and then").
const LEADS: &[&str] = &["and", "then", "also", "after", "that", "afterwards", "plus"];

fn clean(s: &str) -> String {
    let mut t = s.trim().trim_matches(|c: char| c == ',' || c == '.' || c == ';').trim().to_string();
    loop {
        let lower = t.to_lowercase();
        let first = lower.split_whitespace().next().unwrap_or("").to_string();
        if LEADS.contains(&first.as_str()) && t.split_whitespace().count() > 1 {
            t = t[first.len()..].trim_start().trim_start_matches(',').trim_start().to_string();
        } else {
            break;
        }
    }
    t
}

/// Byte ranges of `text` outside quotes.
fn outside_quotes(text: &str) -> Vec<bool> {
    let mut out = vec![true; text.len()];
    let mut inq = false;
    for (i, c) in text.char_indices() {
        if matches!(c, '"' | '\u{201C}' | '\u{201D}') {
            inq = !inq;
        }
        for o in &mut out[i..i + c.len_utf8()] {
            *o = !inq;
        }
    }
    out
}

/// Split one utterance into its jobs, in order.
pub fn split(utterance: &str) -> Chain {
    let text = utterance.trim();
    let lower = text.to_lowercase();
    // Lower-casing can change byte lengths for some scripts: only split when it does not.
    if lower.len() != text.len() {
        return Chain { items: vec![text.to_string()], unclear: false };
    }
    let free = outside_quotes(text);
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < lower.len() {
        let hit = SEPS
            .iter()
            .find(|s| lower[i..].starts_with(**s) && free.get(i).copied().unwrap_or(false));
        match hit {
            Some(s) => {
                cuts.push((i, i + s.len()));
                i += s.len();
            }
            None => {
                i += lower[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    let mut items = Vec::new();
    let mut start = 0;
    for (a, b) in cuts {
        items.push(clean(&text[start..a]));
        start = b;
    }
    items.push(clean(&text[start..]));
    items.retain(|s| !s.is_empty());
    if items.is_empty() {
        items.push(text.to_string());
    }
    // Too many pieces: the tail stays as one job.
    if items.len() > MAX_ITEMS {
        let tail = items.split_off(MAX_ITEMS - 1).join(", then ");
        items.push(tail);
    }
    let unclear = items.iter().any(|it| {
        let c = crate::brain::router::classify(it);
        c.verbs.len() >= 2 && it.to_lowercase().contains(" and ")
    });
    Chain { items, unclear }
}

/// The queue as the pill shows it: "1/3 Open Excel · next: sort by date".
pub fn queue_title(items: &[String], at: usize) -> String {
    let n = items.len();
    let cur = items.get(at).map(String::as_str).unwrap_or("");
    match items.get(at + 1) {
        Some(next) => format!("{}/{n} {cur} \u{00B7} then: {next}", at + 1),
        None => format!("{}/{n} {cur}", at + 1),
    }
}

/// Why the chain stops after item `at` (0-based), and what is left.
pub fn stopped_text(items: &[String], at: usize, why: &str) -> String {
    let left: Vec<&str> = items.iter().skip(at + 1).map(String::as_str).collect();
    if left.is_empty() {
        return String::new();
    }
    format!(
        "The list stopped after job {} of {} ({why}); not started: {}",
        at + 1,
        items.len(),
        left.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_then_and_after_that_in_order() {
        let c = split("Open Excel, then sort by date, and after that add a total row");
        assert_eq!(c.items, vec!["Open Excel", "sort by date", "add a total row"]);
        assert!(!c.unclear);
        let c = split("open notepad then type hello; also open calculator");
        assert_eq!(c.items, vec!["open notepad", "type hello", "open calculator"]);
    }

    #[test]
    fn one_job_stays_one() {
        assert_eq!(split("open calculator").items, vec!["open calculator"]);
        assert_eq!(split("  ").items.len(), 1);
    }

    #[test]
    fn never_splits_inside_quotes() {
        let c = split("type \"first then second\" then press enter");
        assert_eq!(c.items, vec!["type \"first then second\"", "press enter"]);
    }

    #[test]
    fn a_plain_and_between_two_actions_is_left_to_claude() {
        let c = split("open excel and sort the sheet");
        assert_eq!(c.items.len(), 1);
        assert!(c.unclear);
        let c = split("salt and pepper");
        assert!(!c.unclear);
    }

    #[test]
    fn long_lists_keep_their_tail_together() {
        let c = split("a1 then a2 then a3 then a4 then a5 then a6 then a7 then a8");
        assert_eq!(c.items.len(), MAX_ITEMS);
        assert_eq!(c.items[MAX_ITEMS - 1], "a6, then a7, then a8");
    }

    #[test]
    fn queue_and_stop_texts() {
        let items: Vec<String> = ["open excel", "sort by date", "email it"].iter().map(|s| s.to_string()).collect();
        assert_eq!(queue_title(&items, 0), "1/3 open excel \u{00B7} then: sort by date");
        assert_eq!(queue_title(&items, 2), "3/3 email it");
        assert_eq!(
            stopped_text(&items, 0, "it failed"),
            "The list stopped after job 1 of 3 (it failed); not started: sort by date; email it"
        );
        assert_eq!(stopped_text(&items, 2, "x"), "");
    }
}
