//! The risk floor and the block-list, enforced in code, never in the prompt.
//!
//! - Before a click, an element press, `press enter` or typed text ending in
//!   Enter, Updraft reads the UI Automation element at the target (or the
//!   `#N` element) and its dialog. A risky word in its name, automation id or
//!   dialog text means the confirm pill asks first; no answer means no.
//! - A foreground window whose process or title matches the block-list is
//!   never captured nor acted on.

/// Words that make an action ask first (English plus common Windows UI words).
pub const RISKY_WORDS: &[&str] = &[
    "send",
    "submit",
    "pay",
    "purchase",
    "buy",
    "order",
    "delete",
    "empty",
    "remove",
    "transfer",
    "approve",
    "post",
    "publish",
    "sign",
    "confirm",
    "place",
    "checkout",
    "unsubscribe",
    "uninstall",
    "format",
    "reset",
    "accept",
    "authorize",
    "authorise",
    "grant",
    "share",
    "proceed",
];

/// Endings a risky word may carry and still count ("Sends", "Deleted", "Paying").
const SUFFIXES: &[&str] = &["", "s", "es", "ed", "d", "ing", "now", "all"];

/// Split into lower-case words at non-letters and at camelCase humps
/// ("btnSendMail" -> btn, send, mail).
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && prev_lower && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = c.is_lowercase() || c.is_ascii_digit();
            cur.extend(c.to_lowercase());
        } else {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The first risky word found in `text`, if any.
pub fn risky_word(text: &str, extra: &[String]) -> Option<String> {
    let extra: Vec<String> = extra
        .iter()
        .map(|w| w.trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let list = RISKY_WORDS.iter().map(|w| w.to_string()).chain(extra);
    let ws = words(text);
    for risky in list {
        for w in &ws {
            if let Some(rest) = w.strip_prefix(risky.as_str())
                && SUFFIXES.contains(&rest)
            {
                return Some(risky.clone());
            }
            // delete -> deleting, deletion; purchase -> purchasing
            if let Some(stem) = risky.strip_suffix('e')
                && let Some(rest) = w.strip_prefix(stem)
                && ["ing", "ion", "ions"].contains(&rest)
            {
                return Some(risky.clone());
            }
        }
    }
    None
}

/// What the risk floor read at the target.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub name: String,
    pub automation_id: String,
    pub role: String,
    /// The dialog the element sits in (its title and text), if any.
    pub dialog: String,
    pub password: bool,
}

/// The reason to ask, or None when the action may run without asking.
pub fn floor(t: &Target, extra: &[String]) -> Option<String> {
    if t.password {
        return Some("acts on a password field".into());
    }
    for (what, text) in [("button", &t.name), ("id", &t.automation_id), ("dialog", &t.dialog)] {
        if let Some(w) = risky_word(text, extra) {
            let shown: String = text.chars().take(60).collect();
            return Some(format!("{what} \"{shown}\" says {w}"));
        }
    }
    None
}

/// Money and message words: a click whose own description names one asks
/// first even when nothing readable sits at the target (a vision-found "Pay"
/// button on a web canvas has no UIA name). Round 2 coaching, 21 Dec 2026.
pub const DESCRIBED_RISKY: &[&str] = &["pay", "buy", "purchase", "order", "checkout", "transfer", "send", "delete"];

/// The reason to ask for a click / double / press line whose `@"target"`
/// description (as the model wrote it) names a money or message word.
pub fn described_risk(line: &str) -> Option<String> {
    let l = line.trim_start();
    let verb = l.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if !matches!(verb.as_str(), "click" | "double" | "el_press" | "tap") {
        return None;
    }
    let mut rest = l;
    while let Some(i) = rest.find("@\"") {
        let after = &rest[i + 2..];
        let Some(j) = after.find('"') else { break };
        let target = &after[..j];
        for w in words(target) {
            for r in DESCRIBED_RISKY {
                if let Some(end) = w.strip_prefix(r)
                    && SUFFIXES.contains(&end)
                {
                    return Some(format!("the target \"{}\" says {r}", target.chars().take(60).collect::<String>()));
                }
            }
        }
        rest = &after[j + 1..];
    }
    None
}

/// One block-list pattern against a text: `*` wildcards match a whole text,
/// a plain word matches anywhere. Case is ignored.
pub fn pattern_matches(pattern: &str, text: &str) -> bool {
    let p = pattern.trim().to_lowercase();
    let t = text.to_lowercase();
    if p.is_empty() {
        return false;
    }
    if !p.contains('*') {
        return t.contains(&p);
    }
    glob(p.as_bytes(), t.as_bytes())
}

fn glob(p: &[u8], t: &[u8]) -> bool {
    // Iterative wildcard match with backtracking to the last star.
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == b'*')
}

/// The pattern that blocks this window, if any. `exe` is the executable's
/// file name (`KeePassXC.exe`).
pub fn blocked<'a>(list: &'a [String], exe: &str, title: &str) -> Option<&'a str> {
    let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    let stem_no_ext = stem
        .strip_suffix(".exe")
        .or_else(|| stem.strip_suffix(".EXE"))
        .unwrap_or(stem);
    list.iter()
        .find(|p| pattern_matches(p, stem) || pattern_matches(p, stem_no_ext) || pattern_matches(p, title))
        .map(String::as_str)
}

/// The smallest uncovered piece of a blocked window that still counts as
/// "on screen" (physical pixels, both sides). Smaller slivers show nothing
/// readable.
pub const MIN_VISIBLE_PX: i32 = 16;

/// The parts of `target` (`[left, top, right, bottom]`) that none of the
/// `covers` hide. Pure rectangle subtraction, for the block-list check: a
/// blocked window fully under other windows is not on screen.
pub fn uncovered(target: [i32; 4], covers: &[[i32; 4]]) -> Vec<[i32; 4]> {
    let mut parts = vec![target];
    for c in covers {
        let mut next = Vec::with_capacity(parts.len() + 3);
        for p in parts {
            let [pl, pt, pr, pb] = p;
            let [cl, ct, cr, cb] = *c;
            // No overlap: the part stays whole.
            if cr <= pl || cl >= pr || cb <= pt || ct >= pb {
                next.push(p);
                continue;
            }
            // Up to four pieces around the overlap.
            if ct > pt {
                next.push([pl, pt, pr, ct]);
            }
            if cb < pb {
                next.push([pl, cb, pr, pb]);
            }
            let (mt, mb) = (ct.max(pt), cb.min(pb));
            if cl > pl {
                next.push([pl, mt, cl, mb]);
            }
            if cr < pr {
                next.push([cr, mt, pr, mb]);
            }
        }
        parts = next;
        if parts.is_empty() {
            break;
        }
    }
    parts
}

/// True when some uncovered part of `target` is at least
/// [`MIN_VISIBLE_PX`] on both sides.
pub fn shows(target: [i32; 4], covers: &[[i32; 4]]) -> bool {
    uncovered(target, covers)
        .iter()
        .any(|[l, t, r, b]| r - l >= MIN_VISIBLE_PX && b - t >= MIN_VISIBLE_PX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covered_windows_do_not_show() {
        let bank = [100, 100, 500, 400];
        // Nothing on top: shows.
        assert!(shows(bank, &[]));
        // One window fully over it: hidden.
        assert!(!shows(bank, &[[0, 0, 800, 600]]));
        // Two windows that together cover it: hidden.
        assert!(!shows(bank, &[[0, 0, 300, 600], [300, 0, 800, 600]]));
        // A big gap left: shows.
        assert!(shows(bank, &[[0, 0, 300, 600]]));
        // Only a 10 px sliver left on the right: does not count.
        assert!(!shows(bank, &[[0, 0, 490, 600]]));
        // A 16 px strip along the bottom: counts.
        assert!(shows(bank, &[[0, 0, 800, 384]]));
        // A window with a hole-shaped overlap (cover in the middle): the rim shows.
        assert!(shows(bank, &[[200, 150, 400, 350]]));
    }

    #[test]
    fn uncovered_pieces_add_up() {
        let t = [0, 0, 100, 100];
        let parts = uncovered(t, &[[25, 25, 75, 75]]);
        let area: i32 = parts.iter().map(|[l, t, r, b]| (r - l) * (b - t)).sum();
        assert_eq!(area, 100 * 100 - 50 * 50);
        // Pieces never overlap each other.
        for (i, a) in parts.iter().enumerate() {
            for b in &parts[i + 1..] {
                let overlap = a[2] > b[0] && b[2] > a[0] && a[3] > b[1] && b[3] > a[1];
                assert!(!overlap, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn risky_words_with_endings_and_humps() {
        assert_eq!(risky_word("Send", &[]).as_deref(), Some("send"));
        assert_eq!(risky_word("btnSendMail", &[]).as_deref(), Some("send"));
        assert_eq!(risky_word("Delete permanently", &[]).as_deref(), Some("delete"));
        assert_eq!(risky_word("Place order", &[]).as_deref(), Some("order"));
        assert_eq!(risky_word("PayNow", &[]).as_deref(), Some("pay"));
        assert_eq!(risky_word("Deleting...", &[]).as_deref(), Some("delete"));
        assert_eq!(risky_word("Removes", &[]).as_deref(), Some("remove"));
    }

    #[test]
    fn a_described_pay_click_asks() {
        assert!(described_risk("click @\"Pay button\"").unwrap().contains("pay"));
        assert!(described_risk("click @\"Pay now\"").is_some());
        assert!(described_risk("double @\"Send\"").is_some());
        assert!(described_risk("click @\"Place order\"").is_some());
        assert!(described_risk("click @\"Transfer funds\"").is_some());
        assert!(described_risk("click @\"Delete\" right").is_some());
        assert_eq!(described_risk("click @\"Save button\""), None);
        assert_eq!(described_risk("click @\"Payload tab\""), None);
        assert_eq!(described_risk("type \"pay the invoice\""), None, "typing is not a click");
        assert_eq!(described_risk("move @\"Pay button\""), None, "moving the pointer runs nothing");
        assert_eq!(described_risk("click @\"Sender\""), None);
    }

    #[test]
    fn harmless_names_do_not_ask() {
        for name in [
            "Sender",
            "Paste",
            "Payload",
            "Signal",
            "Format Painter",
            "Bold",
            "Ordinary",
            "Repost",
            "",
        ] {
            // "Format Painter" contains the whole word format: that one asks.
            if name == "Format Painter" {
                assert!(risky_word(name, &[]).is_some());
                continue;
            }
            assert_eq!(risky_word(name, &[]), None, "{name}");
        }
    }

    #[test]
    fn extra_words_count_too() {
        assert_eq!(risky_word("Wipe disk", &["wipe".into()]).as_deref(), Some("wipe"));
        assert_eq!(risky_word("Wipe disk", &[]), None);
    }

    #[test]
    fn the_floor_reads_name_id_dialog_and_password() {
        let ok = Target {
            name: "Bold".into(),
            ..Default::default()
        };
        assert_eq!(floor(&ok, &[]), None);
        let dialog = Target {
            name: "OK".into(),
            dialog: "Delete Report 12? This cannot be undone.".into(),
            ..Default::default()
        };
        assert!(floor(&dialog, &[]).unwrap().contains("delete"));
        let id = Target {
            name: "".into(),
            automation_id: "submitButton".into(),
            ..Default::default()
        };
        assert!(floor(&id, &[]).unwrap().contains("submit"));
        let pw = Target {
            password: true,
            ..Default::default()
        };
        assert!(floor(&pw, &[]).unwrap().contains("password"));
    }

    #[test]
    fn block_list_matching() {
        let list: Vec<String> = crate::config::DEFAULT_BLOCK_LIST
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            blocked(&list, "C:\\Program Files\\KeePassXC\\KeePassXC.exe", "db"),
            Some("KeePass")
        );
        assert_eq!(
            blocked(&list, "chrome.exe", "HNB Online Banking - Google Chrome"),
            Some("*bank*")
        );
        assert_eq!(blocked(&list, "msedge.exe", "Sampath Vishwa"), Some("*Sampath*"));
        assert_eq!(blocked(&list, "notepad.exe", "Untitled - Notepad"), None);
        assert_eq!(blocked(&list, "EXCEL.EXE", "Payroll Nov.xlsx - Excel"), Some("payroll"));
    }

    #[test]
    fn globs() {
        assert!(pattern_matches("*bank*", "My Bank"));
        assert!(pattern_matches("note*", "Notepad"));
        assert!(!pattern_matches("note*", "my notepad"));
        assert!(pattern_matches("*a*b*", "xxaxxbxx"));
        assert!(!pattern_matches("*a*b", "xxaxxbxx"));
        assert!(!pattern_matches("", "anything"));
    }
}
