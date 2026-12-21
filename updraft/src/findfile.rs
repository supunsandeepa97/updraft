//! Open any folder or document by a spoken name (speed + stability, 21 Dec
//! 2026). Live heard "dial based November 2026" for the Desktop folder
//! "Dialog Bills Nov 2026", `open_folder` only knew five folders, and the
//! double-click on the covered icon was refused. Now `sys open_folder` /
//! `open_file` look under Desktop, Documents, Downloads and OneDrive (BFS, a
//! few levels, bounded), score every name against what was heard (word and
//! sound similarity, months and numbers), and open the best one through the
//! shell (what a double-click runs). Two close names: the model is told both
//! and asks. Folders and documents only: never programs, scripts or
//! shortcuts. The path given to Windows comes from the directory listing,
//! never from the model; the model gets at most two names back.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Documents that may open (a folder always may). No programs, scripts,
/// shortcuts, web links or macro-enabled Office files.
pub const DOC_EXTS: &[&str] = &[
    "pdf", "docx", "doc", "xlsx", "xls", "csv", "pptx", "ppt", "txt", "md", "rtf", "odt", "ods", "odp", "png", "jpg",
    "jpeg", "gif", "bmp", "webp", "heic", "mp3", "mp4", "m4a", "wav", "oga", "ogg", "mov", "zip",
];

/// Lowest score that counts as a match.
pub const MIN_SCORE: f64 = 0.62;
/// Two names closer than this (and neither exact): ask which one.
pub const ASK_MARGIN: f64 = 0.05;

/// A folder or file found under one of the roots.
#[derive(Debug, Clone, PartialEq)]
pub struct Cand {
    pub path: PathBuf,
    /// The name as shown (a file with its extension).
    pub name: String,
    pub dir: bool,
    /// 0 for a root's own children.
    pub depth: u32,
    /// Where it is, for the model: "Desktop", "Documents\\Bank".
    pub place: String,
}

/// May this be opened by name? A folder, or a document by its extension.
pub fn openable(c: &Cand) -> bool {
    if c.dir {
        return true;
    }
    match c.name.rsplit_once('.') {
        Some((_, ext)) => DOC_EXTS.contains(&ext.to_ascii_lowercase().as_str()),
        None => false,
    }
}

fn month(t: &str) -> Option<&'static str> {
    const M: [(&str, &str); 12] = [
        ("january", "jan"),
        ("february", "feb"),
        ("march", "mar"),
        ("april", "apr"),
        ("may", "may"),
        ("june", "jun"),
        ("july", "jul"),
        ("august", "aug"),
        ("september", "sep"),
        ("october", "oct"),
        ("november", "nov"),
        ("december", "dec"),
    ];
    M.iter()
        .find(|(full, short)| t == *full || t == *short || (t == "sept" && *short == "sep"))
        .map(|(_, s)| *s)
}

/// Lowercase words and numbers; months as three letters. `query` drops
/// filler words a person says around a name ("the", "folder", "open").
pub fn tokens(s: &str, query: bool) -> Vec<String> {
    const FILLER: [&str; 11] = ["the", "a", "an", "my", "folder", "file", "open", "go", "to", "please", "document"];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .filter(|t| !query || !FILLER.contains(t))
        .map(|t| month(t).map(str::to_string).unwrap_or_else(|| t.to_string()))
        .collect()
}

fn lev(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// American Soundex: words that sound alike share a code ("Smith", "Smyth").
fn soundex(s: &str) -> String {
    let code = |c: char| match c {
        'b' | 'f' | 'p' | 'v' => '1',
        'c' | 'g' | 'j' | 'k' | 'q' | 's' | 'x' | 'z' => '2',
        'd' | 't' => '3',
        'l' => '4',
        'm' | 'n' => '5',
        'r' => '6',
        _ => '0',
    };
    let mut chars = s.chars().filter(char::is_ascii_alphabetic);
    let Some(first) = chars.next() else { return String::new() };
    let mut out = first.to_ascii_uppercase().to_string();
    let mut last = code(first);
    for c in chars {
        let d = code(c);
        if d != '0' && d != last {
            out.push(d);
        }
        if c != 'h' && c != 'w' {
            last = d;
        }
        if out.len() == 4 {
            break;
        }
    }
    while out.len() < 4 {
        out.push('0');
    }
    out
}

/// How alike two words are (0..1): spelling, a spoken prefix ("dial" for
/// "dialog"), or sound. Numbers must match exactly.
pub fn sim(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let num = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if num(a) || num(b) {
        return 0.0;
    }
    let (short, long) = if a.chars().count() <= b.chars().count() { (a, b) } else { (b, a) };
    let mut best = 1.0 - lev(a, b) as f64 / long.chars().count().max(1) as f64;
    if short.chars().count() >= 3 && long.starts_with(short) {
        best = best.max(0.85);
    }
    if short.chars().count() >= 3 && soundex(a) == soundex(b) {
        best = best.max(0.75);
    }
    best.max(0.0)
}

/// How well a name matches what was heard (0..1, before the depth penalty).
pub fn score(heard: &[String], name: &str) -> f64 {
    let stem = match name.rsplit_once('.') {
        Some((s, ext)) if !s.is_empty() && ext.len() <= 5 && !ext.contains(' ') => s,
        _ => name,
    };
    let c = tokens(stem, false);
    if heard.is_empty() || c.is_empty() {
        return 0.0;
    }
    if heard == c.as_slice() {
        return 1.0;
    }
    let best = |t: &String, of: &[String]| of.iter().map(|o| sim(t, o)).fold(0.0, f64::max);
    let q = heard.iter().map(|t| best(t, &c)).sum::<f64>() / heard.len() as f64;
    let n = c.iter().map(|t| best(t, heard)).sum::<f64>() / c.len() as f64;
    0.7 * q + 0.3 * n
}

/// What the name lookup found.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    One(usize),
    /// Two close names: ask the user which one.
    Ask(usize, usize),
    None,
}

/// The best openable candidate for what was heard.
pub fn pick(heard: &str, cands: &[Cand]) -> Pick {
    let q = tokens(heard, true);
    let mut scored: Vec<(f64, bool, usize)> = cands
        .iter()
        .enumerate()
        .filter(|(_, c)| openable(c))
        .map(|(i, c)| {
            let s = score(&q, &c.name);
            (s - 0.03 * c.depth as f64, s >= 1.0, i)
        })
        .filter(|(s, _, _)| *s >= MIN_SCORE)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    match scored.as_slice() {
        [] => Pick::None,
        [(_, _, i)] => Pick::One(*i),
        [(s1, exact, i), (s2, _, j), ..] => {
            if !exact && s1 - s2 < ASK_MARGIN && cands[*i].path != cands[*j].path {
                Pick::Ask(*i, *j)
            } else {
                Pick::One(*i)
            }
        }
    }
}

/// Folders a walk never enters.
fn skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || name.starts_with('$')
        || name.starts_with("~$")
        || matches!(name.to_ascii_lowercase().as_str(), "node_modules" | "appdata" | "target" | "__pycache__")
}

/// The places a spoken name is looked for: Desktop, Documents, Downloads
/// (the user's profile) and OneDrive (personal and work), each once.
pub fn roots() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        for n in ["Desktop", "Documents", "Downloads"] {
            out.push((n.to_string(), home.join(n)));
        }
    }
    for v in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
        if let Some(p) = std::env::var_os(v).map(PathBuf::from) {
            let label = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "OneDrive".into());
            out.push((label, p));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|(_, p)| p.is_dir() && seen.insert(p.to_string_lossy().to_lowercase()));
    out
}

/// Every folder and file under the roots, shallow first (BFS), at most
/// `max_depth` levels below each root, `max_entries` in all and `budget` of time.
pub fn scan(roots: &[(String, PathBuf)], max_depth: u32, max_entries: usize, budget: Duration) -> Vec<Cand> {
    let t0 = Instant::now();
    let mut out: Vec<Cand> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<(PathBuf, u32, String)> =
        roots.iter().map(|(l, p)| (p.clone(), 0, l.clone())).collect();
    while let Some((dir, depth, place)) = queue.pop_front() {
        if out.len() >= max_entries || t0.elapsed() > budget {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if skip_dir(&name) || name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let path = e.path();
            if !seen.insert(path.to_string_lossy().to_lowercase()) {
                continue;
            }
            if ft.is_dir() && depth + 1 < max_depth {
                queue.push_back((path.clone(), depth + 1, format!("{place}\\{name}")));
            }
            out.push(Cand {
                path,
                name,
                dir: ft.is_dir(),
                depth,
                place: place.clone(),
            });
            if out.len() >= max_entries {
                break;
            }
        }
    }
    out
}

/// Find what was heard: Ok(the candidate), or Err(what to tell the model).
pub fn find(heard: &str, block_list: &[String]) -> Result<Cand, String> {
    let h = heard.trim();
    if h.is_empty() {
        return Err("say the folder's or document's name".into());
    }
    let cands = scan(&roots(), 3, 20_000, Duration::from_millis(1500));
    let named = |c: &Cand| format!("\"{}\" ({})", c.name, c.place);
    match pick(h, &cands) {
        Pick::One(i) => {
            let c = cands[i].clone();
            if let Some(p) = crate::risk::blocked(block_list, "", &c.name) {
                return Err(format!("{:?} is on the block-list (\"{p}\")", c.name));
            }
            Ok(c)
        }
        Pick::Ask(i, j) => Err(format!(
            "two close matches: {} and {}; ask the user which one (nothing was opened)",
            named(&cands[i]),
            named(&cands[j])
        )),
        Pick::None => Err(format!(
            "no folder or document under Desktop, Documents, Downloads or OneDrive is named like {h:?}; ask the user for the name (nothing was opened)"
        )),
    }
}

/// Open what was heard through the shell (a folder in File Explorer, a
/// document in its app). Never the mouse.
#[cfg(windows)]
pub fn open(heard: &str, block_list: &[String]) -> Result<String, String> {
    let c = find(heard, block_list)?;
    if !openable(&c) {
        return Err("only folders and documents open by name".into());
    }
    let f = windows::core::HSTRING::from(c.path.as_os_str());
    // SAFETY: a wide string that lives for the call; the path came from the
    // directory listing above, never from the model.
    let r = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::PCWSTR(f.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 {
        Ok(format!(
            "ok (opened the {} \"{}\" in {} through the shell; the mouse did not move)",
            if c.dir { "folder" } else { "document" },
            c.name,
            c.place
        ))
    } else {
        Err(format!("Windows could not open it (code {})", r.0 as isize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(name: &str, dir: bool, depth: u32, place: &str) -> Cand {
        Cand {
            path: PathBuf::from(format!("C:\\x\\{place}\\{name}")),
            name: name.into(),
            dir,
            depth,
            place: place.into(),
        }
    }

    fn desktop() -> Vec<Cand> {
        vec![
            cand("Dialog Bills Nov 2026", true, 0, "Desktop"),
            cand("Dialog Fuel", true, 0, "Downloads"),
            cand("Team Dialog Mobile OS Schedule (14.12.2026).xlsx", false, 1, "Desktop\\Dialog Bills Nov 2026"),
            cand("Data Migration", true, 0, "Desktop"),
            cand("Finance Dashboard", true, 0, "Desktop"),
            cand("New folder", true, 0, "Desktop"),
            cand("VAT", true, 0, "Desktop"),
            cand("Invoice-DCBSMAIH-0008.pdf", false, 0, "Desktop"),
            cand("Ginum.lnk", false, 0, "Desktop"),
            cand("setup.exe", false, 0, "Downloads"),
            cand("run.ps1", false, 0, "Documents"),
        ]
    }

    #[test]
    fn misheard_folder_names_find_the_real_folder() {
        let c = desktop();
        // What the ear heard, what Gemini guessed, and the real name.
        for heard in ["dial based November 2026", "Dialog Bits Nov 2026", "dialog bills november 2026 folder", "Dialog Bills Nov 2026"] {
            assert_eq!(pick(heard, &c), Pick::One(0), "{heard}");
        }
        assert_eq!(pick("VAT folder", &c), Pick::One(6));
        assert_eq!(pick("the invoice DCBSMAIH 0008", &c), Pick::One(7));
        assert_eq!(pick("dialog fuel", &c), Pick::One(1));
        assert_eq!(pick("quarterly tax returns", &c), Pick::None);
    }

    #[test]
    fn close_names_ask_and_programs_never_open() {
        let c = vec![
            cand("Dialog Bills Nov 2026", true, 0, "Desktop"),
            cand("Dialog Bills Nov 2026", true, 0, "OneDrive"),
        ];
        assert_eq!(pick("dialog bills november", &c), Pick::Ask(0, 1));
        let d = desktop();
        assert_eq!(pick("setup", &d), Pick::None, "an .exe never opens by name");
        assert_eq!(pick("run", &d), Pick::None, "nor a script");
        assert_eq!(pick("Ginum", &d), Pick::None, "nor a shortcut");
        assert!(openable(&cand("a.PDF", false, 0, "x")) && !openable(&cand("a.xlsm", false, 0, "x")));
    }

    #[test]
    fn words_numbers_months_and_sounds() {
        assert_eq!(tokens("Dialog Bills Nov 2026", false), ["dialog", "bills", "nov", "2026"]);
        assert_eq!(tokens("open the November folder", true), ["nov"]);
        assert_eq!(sim("2026", "2025"), 0.0);
        assert!(sim("dial", "dialog") >= 0.85);
        assert!(sim("smith", "smyth") >= 0.75);
        assert_eq!(soundex("Robert"), "R163");
        assert_eq!(soundex("Rupert"), "R163");
    }

    #[test]
    fn the_walk_is_shallow_first_and_bounded() {
        let dir = std::env::temp_dir().join(format!("updraft-findfile-{}", std::process::id()));
        let deep = dir.join("a").join("b").join("c").join("d");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(dir.join("a").join("Notes Dec 2026.txt"), b"x").unwrap();
        let roots = vec![("Desktop".to_string(), dir.clone())];
        let c = scan(&roots, 3, 1000, Duration::from_secs(5));
        assert!(c.iter().any(|x| x.name == "Notes Dec 2026.txt" && x.place == "Desktop\\a" && x.depth == 1));
        assert!(c.iter().any(|x| x.name == "c" && x.depth == 2));
        assert!(!c.iter().any(|x| x.name == "d"), "three levels at most");
        assert_eq!(scan(&roots, 3, 2, Duration::from_secs(5)).len(), 2, "capped");
        assert!(matches!(pick("notes december 2026", &c), Pick::One(_)));
        let _ = std::fs::remove_file(dir.join("a").join("Notes Dec 2026.txt"));
        for p in [deep.clone(), deep.parent().unwrap().to_path_buf(), dir.join("a").join("b"), dir.join("a"), dir.clone()] {
            let _ = std::fs::remove_dir(p);
        }
    }
}
