//! Text-only JSONL action log in `%USERPROFILE%\Updraft\runs`, one file a
//! day. Never images, never typed secrets beyond what the line itself says.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Days since 1970-01-01 to a civil (y, m, d) date (Howard Hinnant's algorithm).
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// UTC timestamp `YYYY-MM-DDTHH:MM:SS.mmmZ` for Unix milliseconds.
pub fn iso(ms: u128) -> String {
    let secs = (ms / 1000) as i64;
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        s / 3600,
        s % 3600 / 60,
        s % 60,
        ms % 1000
    )
}

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub struct Log {
    path: Option<PathBuf>,
    pub task: String,
    /// This log's own records (capped), for the local memory to learn from.
    kept: std::sync::Mutex<Vec<Value>>,
}

/// Records a log keeps in memory for learning (a long Live session stops adding).
pub const KEEP: usize = 5_000;

impl Log {
    /// A log for one task, in `dir` (None: no file, e.g. tests).
    pub fn new(dir: Option<PathBuf>) -> Log {
        let ms = now_ms();
        let path = dir.and_then(|d| {
            std::fs::create_dir_all(&d).ok()?;
            Some(d.join(format!("{}.jsonl", &iso(ms)[..10])))
        });
        Log {
            path,
            task: format!("{ms:x}"),
            kept: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The records written so far by this log (this task or Live session).
    pub fn entries(&self) -> Vec<Value> {
        self.kept.lock().map(|k| k.clone()).unwrap_or_default()
    }

    pub fn record(&self, kind: &str, fields: Value) -> Value {
        let mut v = json!({"t": iso(now_ms()), "task": self.task, "kind": kind});
        if let (Some(o), Value::Object(f)) = (v.as_object_mut(), fields) {
            o.extend(f);
        }
        if let Some(p) = &self.path
            && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p)
        {
            let _ = writeln!(f, "{v}");
        }
        if let Ok(mut k) = self.kept.lock()
            && k.len() < KEEP
        {
            k.push(v.clone());
        }
        v
    }
}

pub fn runs_dir() -> PathBuf {
    crate::config::data_dir().join("runs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_723), (2024, 1, 1));
        assert_eq!(iso(1_797_858_000_000), "2026-12-21T13:00:00.000Z");
        assert_eq!(iso(951_782_400_123), "2000-02-29T00:00:00.123Z");
    }

    #[test]
    fn a_record_carries_task_kind_and_fields() {
        let l = Log::new(None);
        let v = l.record("line", json!({"line": "click 1 2", "verdict": "allow"}));
        assert_eq!(v["kind"], "line");
        assert_eq!(v["line"], "click 1 2");
        assert_eq!(v["task"], l.task);
        assert_eq!(l.entries(), vec![v]);
    }
}
