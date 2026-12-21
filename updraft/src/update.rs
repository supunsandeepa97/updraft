//! Update check against GitHub Releases.
//!
//! Notify-only: this module never downloads or replaces the running exe. It asks
//! the public GitHub API for the latest release and, if it is newer, lets the UI
//! open the release page in the browser so the user downloads it themselves.
//! The request carries only a fixed User-Agent (no ids, no personal data).

#![allow(dead_code)]

/// GitHub "owner/repo" that publishes Updraft releases.
/// PLACEHOLDER: replace with the real repository when the public repo is created
/// (set at release time). While it is a placeholder GitHub answers 404 and the
/// check simply reports "no update".
pub const REPO: &str = "supunsandeepa97/updraft";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Version without a leading "v", e.g. "1.2.0".
    pub version: String,
    /// Release page (html_url) to open in the browser.
    pub url: String,
    /// Release notes (markdown body), truncated.
    pub notes: String,
}

/// Returns `Ok(Some(release))` only if the latest published release is strictly
/// newer than `current`. `Ok(None)` when up to date or no release exists yet.
pub fn check_latest(current: &str) -> Result<Option<Release>, String> {
    #[cfg(windows)]
    {
        let path = format!("/repos/{REPO}/releases/latest");
        let (status, body) = https_get("api.github.com", &path)?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(format!("GitHub returned HTTP {status}"));
        }
        let rel = parse_release(&body)?;
        if is_newer(&rel.version, current) {
            Ok(Some(rel))
        } else {
            Ok(None)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = current;
        Err("update check is only supported on Windows".to_string())
    }
}

/// Open a release page in the default browser. Only https URLs are opened.
pub fn open_releases_page(url: &str) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{PCWSTR, w};

        if !url.starts_with("https://") {
            return;
        }
        let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

// ---------------------------------------------------------------------------
// Parsing and version comparison (platform independent, unit tested)
// ---------------------------------------------------------------------------

fn parse_release(body: &str) -> Result<Release, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("bad JSON from GitHub: {e}"))?;
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or("release has no tag_name")?;
    let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        return Err("empty tag_name".to_string());
    }
    let url = v
        .get("html_url")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let mut notes = v
        .get("body")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if notes.chars().count() > 2000 {
        notes = notes.chars().take(2000).collect::<String>() + "...";
    }
    Ok(Release { version, url, notes })
}

/// (numeric parts, is_final_release). Pre-release/build suffixes are split off.
fn parse_version(s: &str) -> (Vec<u64>, bool) {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let is_final = !s.contains('-');
    let core = s.split(['-', '+']).next().unwrap_or("");
    let nums = core
        .split('.')
        .map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u64>().unwrap_or(0)
        })
        .collect();
    (nums, is_final)
}

/// True if `latest` is strictly newer than `current`.
fn is_newer(latest: &str, current: &str) -> bool {
    let (mut a, a_final) = parse_version(latest);
    let (mut b, b_final) = parse_version(current);
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    match a.cmp(&b) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        // Same numbers: a final release is newer than a pre-release of it.
        std::cmp::Ordering::Equal => a_final && !b_final,
    }
}

// ---------------------------------------------------------------------------
// Minimal HTTP/1.1 response handling
// ---------------------------------------------------------------------------

/// Split a raw response into (status, body bytes), decoding chunked bodies.
fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    let head = String::from_utf8_lossy(&raw[..sep]).to_string();
    let body = &raw[sep + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("bad HTTP status line")?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let body = if chunked {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    Ok((status, body))
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("truncated chunked body")?;
        let size_line = String::from_utf8_lossy(&data[..eol]).to_string();
        let size_str = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| "bad chunk size".to_string())?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size {
            return Err("truncated chunk".to_string());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
}

// ---------------------------------------------------------------------------
// Network (Windows only: SChannel via native-tls)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn https_get(host: &str, path: &str) -> Result<(u16, String), String> {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Duration;

    const TIMEOUT: Duration = Duration::from_secs(8);
    const MAX_BYTES: u64 = 2 * 1024 * 1024;

    let addr = (host, 443u16)
        .to_socket_addrs()
        .map_err(|e| format!("DNS lookup failed: {e}"))?
        .next()
        .ok_or("no address for host")?;
    let tcp = TcpStream::connect_timeout(&addr, TIMEOUT)
        .map_err(|e| format!("connect failed: {e}"))?;
    tcp.set_read_timeout(Some(TIMEOUT)).ok();
    tcp.set_write_timeout(Some(TIMEOUT)).ok();

    let connector =
        native_tls::TlsConnector::new().map_err(|e| format!("TLS init failed: {e}"))?;
    let mut tls = connector
        .connect(host, tcp)
        .map_err(|e| format!("TLS handshake failed: {e}"))?;

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Updraft-update-check\r\nAccept: application/vnd.github+json\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(req.as_bytes())
        .map_err(|e| format!("send failed: {e}"))?;

    let mut raw = Vec::new();
    // Servers often close without a TLS close_notify; keep what we got if the
    // response already parses.
    let read_res = (&mut tls).take(MAX_BYTES).read_to_end(&mut raw);
    if let Err(e) = read_res {
        if raw.is_empty() {
            return Err(format!("read failed: {e}"));
        }
    }
    let (status, body) = parse_http_response(&raw)?;
    Ok((status, String::from_utf8_lossy(&body).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(is_newer("1.10.0", "1.9.0"));
        assert!(!is_newer("1.9.0", "1.10.0"));
        assert!(!is_newer("1.2.3", "1.2.3"));
        assert!(is_newer("v2.0", "1.99.99"));
        assert!(!is_newer("1.2", "1.2.0"));
        assert!(is_newer("1.2.1", "1.2"));
        assert!(is_newer("1.3.0", "1.3.0-beta.1"));
        assert!(!is_newer("1.3.0-beta.2", "1.3.0"));
        assert!(is_newer("1.4.0-rc1", "1.3.9"));
        assert!(!is_newer("garbage", "1.0.0"));
    }

    const FIXTURE: &str = r#"{"url":"x","tag_name":"v1.4.2","name":"Updraft 1.4.2",
        "html_url":"https://github.com/supunsandeepa97/updraft/releases/tag/v1.4.2",
        "prerelease":false,"body":"- Faster start\r\n- Fixes"}"#;

    #[test]
    fn parses_release_json() {
        let r = parse_release(FIXTURE).unwrap();
        assert_eq!(r.version, "1.4.2");
        assert_eq!(r.url, "https://github.com/supunsandeepa97/updraft/releases/tag/v1.4.2");
        assert!(r.notes.contains("Faster start"));
        assert!(parse_release("{}").is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn decodes_chunked() {
        let body = b"4\r\nWiki\r\n5;ext=1\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(body).unwrap(), b"Wikipedia");
        assert!(decode_chunked(b"zz\r\nabc").is_err());
    }

    #[test]
    fn parses_full_response() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
        let (s, b) = parse_http_response(raw).unwrap();
        assert_eq!((s, b.as_slice()), (200, &b"abc"[..]));
        let raw = b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\n{}";
        let (s, b) = parse_http_response(raw).unwrap();
        assert_eq!((s, b.as_slice()), (404, &b"{}"[..]));
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_tls_call() {
        let (status, body) =
            https_get("api.github.com", "/repos/rust-lang/rust/releases/latest").unwrap();
        assert_eq!(status, 200);
        let r = parse_release(&body).unwrap();
        println!("latest rust: {} {}", r.version, r.url);
        assert!(is_newer(&r.version, "1.0.0"));
    }
}
