//! Always sees the screen (Skydive brain, phase 1): with each turn's fresh
//! screenshot Claude also gets the open windows (program + title), the
//! window in front, the focused element, and what changed since the last
//! turn (a new window or dialog, the front window changing, error text
//! appearing). Private windows (block list or the memory's sensitive list)
//! show as "private window", never their title. Nothing is stored on disk.
//! Pure module; the Windows reader is in `task.rs`.

/// One top-level window as Claude reads it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Win {
    pub exe: String,
    pub title: String,
}

impl Win {
    /// A window as shown: private ones without their title.
    pub fn masked(block_list: &[String], exe: &str, title: &str) -> Win {
        let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_string();
        let title = if crate::memory::sensitive(block_list, exe, title) {
            "private window".to_string()
        } else {
            title.chars().take(70).collect()
        };
        Win { exe: name, title }
    }

    pub fn text(&self) -> String {
        format!("{:?} ({})", self.title, self.exe)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// The window in front (the user's), if any.
    pub front: Option<Win>,
    /// Visible top-level windows, top to bottom.
    pub windows: Vec<Win>,
    /// The focused element ("edit \"File name\""), or "".
    pub focused: String,
    /// Error-looking texts in the target window's elements and window titles.
    pub errors: Vec<String>,
}

/// Words that make a text look like an error or a warning.
const ERROR_WORDS: &[&str] = &[
    "error", "failed", "failure", "cannot", "can't", "couldn't", "could not", "not found", "invalid", "denied",
    "unable", "warning", "problem", "not responding", "exception", "isn't valid", "is not valid",
];

/// The texts (element names, window titles) that look like errors, deduplicated.
pub fn error_texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in texts {
        let l = t.to_lowercase();
        if t.len() >= 4 && ERROR_WORDS.iter().any(|w| l.contains(w)) {
            let c: String = t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect();
            if !out.contains(&c) {
                out.push(c);
            }
        }
        if out.len() >= 5 {
            break;
        }
    }
    out
}

/// The lines Claude reads about the screen now.
pub fn describe(s: &Snapshot, max_windows: usize) -> Vec<String> {
    let mut out = Vec::new();
    match &s.front {
        Some(f) => out.push(format!("Window in front (the user's): {}", f.text())),
        None => out.push("Window in front: none readable".into()),
    }
    if !s.windows.is_empty() {
        let list: Vec<String> = s.windows.iter().take(max_windows).map(Win::text).collect();
        let more = s.windows.len().saturating_sub(max_windows);
        out.push(format!(
            "Open windows, top first: {}{}",
            list.join("; "),
            if more > 0 { format!("; {more} more") } else { String::new() }
        ));
    }
    if !s.focused.is_empty() {
        out.push(format!("Focused element: {}", s.focused));
    }
    out
}

/// What changed since the last look (empty on the first).
pub fn diff(prev: Option<&Snapshot>, cur: &Snapshot) -> Vec<String> {
    let Some(p) = prev else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if p.front != cur.front {
        let was = p.front.as_ref().map_or("nothing".to_string(), Win::text);
        let now = cur.front.as_ref().map_or("nothing".to_string(), Win::text);
        out.push(format!("The window in front changed: {was} -> {now}"));
    }
    let new: Vec<String> = cur.windows.iter().filter(|w| !p.windows.contains(w)).map(Win::text).collect();
    if !new.is_empty() {
        out.push(format!("New window or dialog: {}", new.join("; ")));
    }
    let gone: Vec<String> = p.windows.iter().filter(|w| !cur.windows.contains(w)).map(Win::text).collect();
    if !gone.is_empty() {
        out.push(format!("Closed: {}", gone.join("; ")));
    }
    let errs: Vec<&String> = cur.errors.iter().filter(|e| !p.errors.contains(e)).collect();
    if !errs.is_empty() {
        let q: Vec<String> = errs.iter().map(|e| format!("{e:?}")).collect();
        out.push(format!("New error text on screen: {}", q.join("; ")));
    }
    if p.focused != cur.focused && !cur.focused.is_empty() {
        out.push(format!("Focus moved to: {}", cur.focused));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(exe: &str, title: &str) -> Win {
        Win { exe: exe.into(), title: title.into() }
    }

    #[test]
    fn private_windows_show_no_title() {
        let bl = vec!["*bank*".to_string()];
        assert_eq!(Win::masked(&bl, r"C:\Office\EXCEL.EXE", "Payroll.xlsx").title, "private window");
        assert_eq!(Win::masked(&bl, "chrome.exe", "HNB bank - Chrome").title, "private window");
        let n = Win::masked(&bl, r"C:\Windows\notepad.exe", "notes.txt - Notepad");
        assert_eq!(n, w("notepad.exe", "notes.txt - Notepad"));
    }

    #[test]
    fn spots_error_text() {
        let e = error_texts(["Save", "File not found", "OK", "Error: the file is read-only", "File not found"]);
        assert_eq!(e, vec!["File not found", "Error: the file is read-only"]);
        assert!(error_texts(["Errand list", "OK"]).is_empty());
    }

    #[test]
    fn the_diff_names_new_dialogs_front_changes_and_errors() {
        let a = Snapshot {
            front: Some(w("notepad.exe", "Untitled - Notepad")),
            windows: vec![w("notepad.exe", "Untitled - Notepad"), w("CalculatorApp.exe", "Calculator")],
            focused: "document \"Text editor\"".into(),
            errors: vec![],
        };
        assert!(diff(None, &a).is_empty(), "nothing to compare on the first look");
        assert!(diff(Some(&a), &a).is_empty());
        let b = Snapshot {
            front: Some(w("notepad.exe", "Save as")),
            windows: vec![w("notepad.exe", "Save as"), w("notepad.exe", "Untitled - Notepad")],
            focused: "edit \"File name\"".into(),
            errors: vec!["Access is denied".into()],
        };
        let d = diff(Some(&a), &b);
        assert_eq!(d[0], "The window in front changed: \"Untitled - Notepad\" (notepad.exe) -> \"Save as\" (notepad.exe)");
        assert_eq!(d[1], "New window or dialog: \"Save as\" (notepad.exe)");
        assert_eq!(d[2], "Closed: \"Calculator\" (CalculatorApp.exe)");
        assert_eq!(d[3], "New error text on screen: \"Access is denied\"");
        assert_eq!(d[4], "Focus moved to: edit \"File name\"");
    }

    #[test]
    fn describe_lists_windows_and_focus() {
        let s = Snapshot {
            front: Some(w("a.exe", "A")),
            windows: vec![w("a.exe", "A"), w("b.exe", "B"), w("c.exe", "C")],
            focused: "button \"OK\"".into(),
            errors: vec![],
        };
        let d = describe(&s, 2);
        assert_eq!(d[0], "Window in front (the user's): \"A\" (a.exe)");
        assert_eq!(d[1], "Open windows, top first: \"A\" (a.exe); \"B\" (b.exe); 1 more");
        assert_eq!(d[2], "Focused element: button \"OK\"");
    }
}
