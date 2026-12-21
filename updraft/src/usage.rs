//! Today's Claude usage (turns and tokens), kept in
//! `%USERPROFILE%\Updraft\usage.txt` as one line: `YYYY-MM-DD turns input output`
//! (the local date; a new day starts from zero). Shown in the tray menu.

use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Day {
    pub turns: u64,
    pub input: u64,
    pub output: u64,
}

/// Today's local date, `YYYY-MM-DD`.
pub fn today() -> String {
    // SAFETY: a plain read of the local time.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}

/// The stored day, if it is `date`.
pub fn parse(text: &str, date: &str) -> Day {
    let mut it = text.split_whitespace();
    if it.next() != Some(date) {
        return Day::default();
    }
    let mut n = || it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Day {
        turns: n(),
        input: n(),
        output: n(),
    }
}

pub fn format(date: &str, d: Day) -> String {
    format!("{date} {} {} {}\n", d.turns, d.input, d.output)
}

fn file() -> std::path::PathBuf {
    crate::config::data_dir().join("usage.txt")
}

pub fn read_at(path: &Path, date: &str) -> Day {
    std::fs::read_to_string(path).map(|t| parse(&t, date)).unwrap_or_default()
}

/// Add one Claude turn to today's count.
pub fn add(input: u64, output: u64) -> Day {
    let date = today();
    let path = file();
    let mut d = read_at(&path, &date);
    d.turns += 1;
    d.input += input;
    d.output += output;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, format(&date, d));
    d
}

pub fn read() -> Day {
    read_at(&file(), &today())
}

/// "Today: 12 Claude turns, 84.0k in / 3.1k out tokens".
pub fn line(d: Day) -> String {
    fn k(n: u64) -> String {
        if n >= 1_000_000 {
            format!("{:.1}M", n as f64 / 1e6)
        } else if n >= 1000 {
            format!("{:.1}k", n as f64 / 1e3)
        } else {
            n.to_string()
        }
    }
    let s = if d.turns == 1 { "" } else { "s" };
    format!("Today: {} Claude turn{s}, {} in / {} out tokens", d.turns, k(d.input), k(d.output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_round_trips_and_a_new_day_starts_at_zero() {
        let d = Day {
            turns: 3,
            input: 12000,
            output: 450,
        };
        let t = format("2026-12-21", d);
        assert_eq!(parse(&t, "2026-12-21"), d);
        assert_eq!(parse(&t, "2026-12-22"), Day::default());
        assert_eq!(parse("", "2026-12-22"), Day::default());
        assert_eq!(line(d), "Today: 3 Claude turns, 12.0k in / 450 out tokens");
        assert_eq!(today().len(), 10);
    }
}
