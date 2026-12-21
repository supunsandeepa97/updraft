//! A spoken target ("the search field", "the second result") to an element
//! of Updraft's UI Automation table. Port of Freefall's `live/resolve.py`
//! `match_ax`, with Updraft's Windows role names (`uia.rs`: field, button,
//! link, row, ...) instead of macOS `AX*` roles. The vision fallback (a
//! grounding model on the newest frame) is the caller's: see `session.rs`.

use freefall_client_core::protocol::AxElement;

pub const TEXT_ROLES: &[&str] = &["field", "combobox"];
pub const BUTTON_ROLES: &[&str] = &["button", "link", "checkbox", "radio", "tab", "menuitem"];
/// Roles that count fully; static text a little less; anything else (group,
/// window, document, image) much less.
const INTERACTIVE: &[&str] = &[
    "field", "combobox", "button", "link", "checkbox", "radio", "tab", "menuitem", "cell", "row", "slider",
];

fn role_words(w: &str) -> Option<&'static [&'static str]> {
    Some(match w {
        "field" | "box" | "input" | "textbox" | "searchbox" | "bar" | "edit" => TEXT_ROLES,
        "button" | "btn" => BUTTON_ROLES,
        "link" => &["link"],
        "checkbox" => &["checkbox"],
        "tab" => &["tab", "radio"],
        "menu" => &["menuitem", "combobox"],
        "row" | "result" | "item" | "entry" => &["row", "cell", "link"],
        _ => return None,
    })
}

fn ordinal(w: &str) -> Option<i64> {
    Some(match w {
        "first" | "1st" => 1,
        "second" | "2nd" => 2,
        "third" | "3rd" => 3,
        "fourth" | "4th" => 4,
        "fifth" | "5th" => 5,
        "sixth" | "6th" => 6,
        "seventh" => 7,
        "eighth" => 8,
        "ninth" => 9,
        "tenth" => 10,
        "last" => -1,
        _ => return None,
    })
}

const STOP: &[&str] = &[
    "the", "a", "an", "on", "in", "of", "to", "at", "for", "please", "that", "this", "it", "one", "element", "named",
    "called", "labeled", "labelled", "with", "list", "page", "screen", "window", "click", "open", "press", "tap",
];

/// Lower-case words; a plural `s` dropped ("results" -> "result").
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            if w.chars().count() > 3 && w.ends_with('s') && !w.ends_with("ss") {
                w[..w.len() - 1].to_string()
            } else {
                w.to_string()
            }
        })
        .collect()
}

fn candidate_text(e: &AxElement) -> String {
    [&e.title, &e.label, &e.placeholder, &e.id, &e.value]
        .into_iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `role 'name'` for a result the model can read.
pub fn describe(e: &AxElement) -> String {
    let name = crate::observe::name_of(e);
    format!("{} '{}'", e.role, name).trim().to_string()
}

fn score(target: &[String], roles: Option<&[&str]>, e: &AxElement) -> f64 {
    let cw: Vec<String> = words(&candidate_text(e));
    let mut s = if target.is_empty() {
        if roles.is_some() { 0.6 } else { 0.0 }
    } else {
        let hit = target
            .iter()
            .filter(|w| {
                cw.iter()
                    .any(|x| x == *w || (x.len() > 2 && (x.starts_with(w.as_str()) || w.starts_with(x.as_str()))))
            })
            .count();
        hit as f64 / target.len() as f64
    };
    let role = e.role.as_str();
    if let Some(r) = roles {
        s = if r.contains(&role) { s + 0.3 } else { s * 0.5 };
    }
    if role == "text" {
        s *= 0.8;
    } else if !INTERACTIVE.contains(&role) {
        s *= 0.6;
    }
    if e.w <= 0 || e.h <= 0 {
        s = 0.0;
    }
    s.min(1.0)
}

/// The best element for a description, with ordinals ("second result").
pub fn match_ax<'a>(target: &str, table: &'a [AxElement], threshold: f64) -> Option<(&'a AxElement, f64)> {
    let toks = words(target);
    let ord = toks.iter().find_map(|t| ordinal(t));
    let mut roles: Option<Vec<&'static str>> = None;
    for t in &toks {
        if let Some(r) = role_words(t) {
            roles.get_or_insert_with(Vec::new).extend_from_slice(r);
        }
    }
    let content: Vec<String> = toks
        .iter()
        .filter(|t| !STOP.contains(&t.as_str()) && ordinal(t).is_none() && role_words(t).is_none())
        .cloned()
        .collect();
    let scored: Vec<(f64, &AxElement)> = table
        .iter()
        .map(|e| (score(&content, roles.as_deref(), e), e))
        .filter(|(s, _)| *s > 0.0)
        .collect();
    let best = scored.iter().map(|(s, _)| *s).fold(0.0, f64::max);
    if scored.is_empty() || best < threshold {
        return None;
    }
    let Some(ord) = ord else {
        // Equal matches: one in a dialog wins (it is on top), then the higher one.
        return scored
            .iter()
            .max_by(|(sa, a), (sb, b)| {
                sa.partial_cmp(sb)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.dialog.is_some().cmp(&b.dialog.is_some()))
                    .then(b.y.cmp(&a.y))
            })
            .map(|(s, e)| (*e, *s));
    };
    // Ordinals: among good matches keep the most common role (the result
    // rows, not the heading that also says "results"), in reading order.
    let group: Vec<&(f64, &AxElement)> = scored.iter().filter(|(s, _)| *s >= best - 0.15).collect();
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for (_, e) in &group {
        match counts.iter_mut().find(|(r, _)| *r == e.role) {
            Some(c) => c.1 += 1,
            None => counts.push((e.role.as_str(), 1)),
        }
    }
    let role = counts
        .iter()
        .max_by_key(|(r, n)| (*n, INTERACTIVE.contains(r) && *r != "text"))
        .map(|(r, _)| *r)?;
    let mut rows: Vec<&AxElement> = group.iter().filter(|(_, e)| e.role == role).map(|(_, e)| *e).collect();
    rows.sort_by_key(|e| ((e.y as f64 / 8.0).round() as i64, e.x));
    let i = if ord == -1 { rows.len() as i64 - 1 } else { ord - 1 };
    rows.get(usize::try_from(i).ok()?).map(|e| (*e, best))
}

#[cfg(test)]
pub fn el(n: u32, role: &str, title: &str, rect: [i64; 4]) -> AxElement {
    AxElement {
        n: Some(n),
        role: role.into(),
        title: (!title.is_empty()).then(|| title.to_string()),
        x: rect[0],
        y: rect[1],
        w: rect[2],
        h: rect[3],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<AxElement> {
        let mut search = el(1, "field", "", [100, 10, 300, 24]);
        search.placeholder = Some("Search mail".into());
        vec![
            search,
            el(2, "button", "Save", [10, 10, 40, 20]),
            el(3, "text", "Results", [10, 50, 100, 20]),
            el(4, "row", "Jev Ltd invoice", [10, 80, 400, 20]),
            el(5, "row", "Jev Holdings statement", [10, 100, 400, 20]),
            el(6, "row", "Jev Motors quote", [10, 120, 400, 20]),
            el(7, "group", "Save", [0, 0, 500, 500]),
            el(8, "menuitem", "File", [0, 0, 30, 18]),
        ]
    }

    #[test]
    fn windows_roles_match() {
        let t = table();
        let (e, _) = match_ax("Save button", &t, 0.5).unwrap();
        assert_eq!(e.n, Some(2), "the button, not the group that is also called Save");
        let (e, _) = match_ax("the search field", &t, 0.5).unwrap();
        assert_eq!(e.n, Some(1));
        let (e, _) = match_ax("search box", &t, 0.5).unwrap();
        assert_eq!(e.n, Some(1));
        let (e, _) = match_ax("File menu", &t, 0.5).unwrap();
        assert_eq!(e.n, Some(8));
        assert!(match_ax("Send button", &t, 0.5).is_none());
        assert!(match_ax("", &t, 0.5).is_none());
    }

    #[test]
    fn ordinals_count_rows_in_reading_order() {
        let t = table();
        assert_eq!(match_ax("second result", &t, 0.5).unwrap().0.n, Some(5));
        assert_eq!(match_ax("the first Jev result", &t, 0.5).unwrap().0.n, Some(4));
        assert_eq!(match_ax("last Jev row", &t, 0.5).unwrap().0.n, Some(6));
        assert!(match_ax("tenth result", &t, 0.5).is_none());
    }

    #[test]
    fn words_drop_plurals() {
        assert_eq!(words("Results, buttons & class"), vec!["result", "button", "class"]);
    }
}
