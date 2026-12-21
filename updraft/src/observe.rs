//! Observation: a WGC frame of the monitor that holds the foreground window
//! (scaled to a 1568 px long edge, JPEG) and the numbered UI Automation table
//! of the foreground app's windows. Password fields and everything under
//! them are left out (`privacy::element_table`), and so is anything outside
//! the frame. Pure parts first; the Windows reader is below.

use freefall_client_core::plan::Mapping;
use freefall_client_core::protocol::AxElement;
use freefall_lines::Elements;
use serde_json::Value;

/// Longest name shown in a table row.
pub const NAME_CHARS: usize = 60;

fn clip(s: &str, n: usize) -> String {
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= n {
        one_line
    } else {
        one_line.chars().take(n - 1).collect::<String>() + "…"
    }
}

fn q(s: &str) -> String {
    freefall_lines::commands::quote(s)
}

/// The element's visible name: title, label, placeholder, then id.
pub fn name_of(e: &AxElement) -> String {
    [&e.title, &e.label, &e.placeholder, &e.id]
        .into_iter()
        .flatten()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string()
}

/// One table row: `#N role "name" [x y w h]`, plus the value, disabled and dialog.
pub fn row(e: &AxElement) -> String {
    let mut s = format!("#{} {}", e.n.unwrap_or(0), e.role);
    let name = name_of(e);
    if !name.is_empty() {
        s += &format!(" {}", q(&clip(&name, NAME_CHARS)));
    }
    if let Some(v) = e.value.as_deref().filter(|v| !v.is_empty() && *v != name) {
        s += &format!(" = {}", q(&clip(v, NAME_CHARS)));
    }
    s += &format!(" [{} {} {} {}]", e.x, e.y, e.w, e.h);
    if e.enabled == Some(false) {
        s += " (disabled)";
    }
    if let Some(d) = e.dialog.as_deref().filter(|d| !d.is_empty()) {
        s += &format!(" (in dialog {})", q(&clip(d, 40)));
    }
    s
}

/// Rows for the prompt, at most `cap`.
pub fn table_rows(table: &[AxElement], cap: usize) -> Vec<String> {
    table.iter().take(cap).map(row).collect()
}

/// The table as the line parser reads it for `#N` lines.
pub fn to_elements(table: &[AxElement], id: &str, cap: usize) -> Elements {
    let mut out = Elements {
        table: Value::String(id.to_string()),
        ..Default::default()
    };
    for e in table.iter().take(cap) {
        if let (Some(n), Ok(v)) = (e.n, serde_json::to_value(e)) {
            out.items.insert(n as i64, v);
        }
    }
    out
}

/// The frame size for a region of `w` x `h` pixels at `long_edge` (aspect
/// kept, never enlarged): the same rule as `frame::fit`.
pub fn frame_size(w: u32, h: u32, long_edge: u32) -> [u32; 2] {
    let edge = long_edge.max(1);
    if w.max(h) <= edge {
        return [w, h];
    }
    if w >= h {
        [edge, ((h as u64 * edge as u64) / w as u64).max(1) as u32]
    } else {
        [((w as u64 * edge as u64) / h as u64).max(1) as u32, edge]
    }
}

/// A screen point (physical pixels) to frame pixels, if it is in the frame.
#[cfg_attr(not(test), allow(dead_code))]
pub fn screen_to_frame(m: &Mapping, sx: f64, sy: f64) -> Option<(i64, i64)> {
    let [rx, ry, rw, rh] = m.region;
    let fx = ((sx - rx) * m.frame[0] as f64 / rw).floor() as i64;
    let fy = ((sy - ry) * m.frame[1] as f64 / rh).floor() as i64;
    (fx >= 0 && fy >= 0 && fx < m.frame[0] as i64 && fy < m.frame[1] as i64).then_some((fx, fy))
}

/// The centre of an element (frame pixels) on the screen.
pub fn element_center(m: &Mapping, e: &AxElement) -> Option<(f64, f64)> {
    m.to_global(e.x + e.w / 2, e.y + e.h / 2).ok()
}

/// A cheap fingerprint of a frame (FNV-1a over the JPEG bytes): identical
/// pixels encode to identical bytes.
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(n: u32, role: &str, title: &str, rect: [i64; 4]) -> AxElement {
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

    #[test]
    fn rows_name_value_disabled_dialog() {
        assert_eq!(
            row(&el(1, "button", "Save", [10, 20, 30, 40])),
            "#1 button \"Save\" [10 20 30 40]"
        );
        let mut f = el(2, "field", "", [0, 0, 5, 5]);
        f.label = Some("Search".into());
        f.value = Some("hello \"world\"".into());
        assert_eq!(row(&f), "#2 field \"Search\" = \"hello \\\"world\\\"\" [0 0 5 5]");
        let mut d = el(3, "button", "OK", [1, 2, 3, 4]);
        d.enabled = Some(false);
        d.dialog = Some("Delete file?".into());
        assert_eq!(
            row(&d),
            "#3 button \"OK\" [1 2 3 4] (disabled) (in dialog \"Delete file?\")"
        );
        let long = el(4, "text", &"x".repeat(100), [0, 0, 1, 1]);
        assert!(row(&long).contains(&format!("\"{}…\"", "x".repeat(59))));
        assert_eq!(row(&el(5, "image", "", [0, 0, 1, 1])), "#5 image [0 0 1 1]");
    }

    #[test]
    fn the_table_is_capped_and_parses_element_lines() {
        let table: Vec<AxElement> = (1..=5)
            .map(|n| el(n, "button", &format!("B{n}"), [n as i64 * 10, 10, 8, 8]))
            .collect();
        assert_eq!(table_rows(&table, 3).len(), 3);
        let els = to_elements(&table, "t1", 3);
        assert_eq!(els.items.len(), 3);
        let p = freefall_lines::parse_line("click #2", Some(100), Some(100), 0, Some(&els), true);
        match p {
            Some(freefall_lines::Parsed::Command(c)) => {
                assert_eq!(c.verb, "el_press");
                assert_eq!(c.args["element"]["title"], "B2");
            }
            other => panic!("{other:?}"),
        }
        let p = freefall_lines::parse_line("click #5", Some(100), Some(100), 0, Some(&els), true);
        assert!(
            matches!(p, Some(freefall_lines::Parsed::Rejected(_))),
            "#5 was cut by the cap"
        );
    }

    #[test]
    fn frame_sizes_keep_the_aspect() {
        assert_eq!(frame_size(2560, 1440, 1568), [1568, 882]);
        assert_eq!(frame_size(1920, 1080, 1568), [1568, 882]);
        assert_eq!(frame_size(1080, 1920, 1568), [882, 1568]);
        assert_eq!(frame_size(1280, 720, 1568), [1280, 720]);
    }

    #[test]
    fn coordinates_round_trip_between_frame_and_screen() {
        // A second monitor right of the first, 2560x1440 sent as 1568x882.
        let m = Mapping {
            region: [1920.0, 0.0, 2560.0, 1440.0],
            frame: [1568, 882],
        };
        let (sx, sy) = m.to_global(784, 441).unwrap();
        assert!((sx - (1920.0 + 784.5 * 2560.0 / 1568.0)).abs() < 1e-6);
        assert!((sy - 441.5 * 1440.0 / 882.0).abs() < 1e-6);
        assert_eq!(screen_to_frame(&m, sx, sy), Some((784, 441)));
        assert_eq!(screen_to_frame(&m, 100.0, 100.0), None, "the other monitor");
        assert!(m.to_global(1568, 0).is_err());
        let e = el(1, "button", "x", [100, 200, 40, 20]);
        let (cx, cy) = element_center(&m, &e).unwrap();
        assert_eq!(screen_to_frame(&m, cx, cy), Some((120, 210)));
    }

    #[test]
    fn fingerprints_differ_for_different_frames() {
        assert_eq!(fingerprint(b"abc"), fingerprint(b"abc"));
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use std::time::Instant;

    use freefall_client_core::backend::{Accessibility, Capture};
    use freefall_client_core::plan::Mapping;
    use freefall_client_core::privacy::{self, TargetBinding};
    use freefall_client_core::protocol::AxElement;
    use freefall_windows::frame;
    use freefall_windows::win::ax::WinAx;
    use freefall_windows::win::capture::WinCapture;
    use freefall_windows::win::jpeg::Jpeg;

    use crate::winsys::Foreground;

    pub struct Observation {
        pub jpeg: Vec<u8>,
        pub mapping: Mapping,
        #[allow(dead_code)]
        pub display: u32,
        pub table: Vec<AxElement>,
        pub total_elements: usize,
        pub ms_capture: u128,
        pub ms_uia: u128,
    }

    /// The display (1-based, capture order) that holds the window's centre,
    /// else the first.
    pub fn display_of(cap: &WinCapture, rect: [f64; 4]) -> (u32, [f64; 4]) {
        let (cx, cy) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        let ds = cap.displays();
        let pick = ds
            .iter()
            .find(|d| {
                cx >= d.origin[0]
                    && cy >= d.origin[1]
                    && cx < d.origin[0] + d.width_pt
                    && cy < d.origin[1] + d.height_pt
            })
            .or(ds.first());
        match pick {
            Some(d) => (d.id, [d.origin[0], d.origin[1], d.width_pt, d.height_pt]),
            None => (1, [0.0, 0.0, 1.0, 1.0]),
        }
    }

    pub struct Observer {
        pub cap: WinCapture,
        pub ax: WinAx,
        /// A second reader for `expect` / `wait for`: re-reading with `ax`
        /// would renumber the handles this turn's `#N` lines act on.
        poll: WinAx,
        jpeg: Jpeg,
    }

    impl Observer {
        /// On the task thread, after `win::init`.
        pub fn new() -> Result<Observer, String> {
            Ok(Observer {
                cap: WinCapture::new(None)?,
                ax: WinAx::new(false)?,
                poll: WinAx::new(false)?,
                jpeg: Jpeg::new()?,
            })
        }

        /// The monitor mapping without capturing (instant commands): the
        /// frame is the monitor itself at `long_edge`.
        pub fn mapping_for(&mut self, fg: &Foreground, long_edge: u32) -> Mapping {
            self.cap.refresh();
            let (_, region) = display_of(&self.cap, fg.rect);
            Mapping {
                region,
                frame: super::frame_size(region[2] as u32, region[3] as u32, long_edge),
            }
        }

        /// Live video: the monitor that holds `fg`, scaled to `long_edge`, as
        /// pixels (diffed before encoding) and its mapping. No UIA read.
        pub fn grab(&mut self, fg: &Foreground, long_edge: u32) -> Result<(frame::Bgra, Mapping), String> {
            self.cap.refresh();
            let (display, region) = display_of(&self.cap, fg.rect);
            let (img, rect) = self.cap.monitor_stream(display)?;
            let img = frame::crop(img, [rect[0] as f64, rect[1] as f64], region)?;
            let img = frame::fit(img, long_edge);
            let fr = [img.width, img.height];
            Ok((img, Mapping { region, frame: fr }))
        }

        /// Live video: a smaller, lower-quality JPEG (upload bytes, not tokens).
        pub fn encode_q(&self, img: &frame::Bgra, quality: f32) -> Result<Vec<u8>, String> {
            self.jpeg.encode_q(img, quality)
        }

        /// The target window's own pixels (per-window capture), for when
        /// the user has another window in front: Claude sees its app, not
        /// the user's work. Pop-up menus of the app are not in this image.
        pub fn observe_window(
            &mut self,
            fg: &Foreground,
            long_edge: u32,
            cap_elements: usize,
        ) -> Result<Observation, String> {
            self.cap.refresh();
            let (display, _) = display_of(&self.cap, fg.rect);
            let b = crate::winsys::frame_bounds(fg.hwnd).unwrap_or(fg.rect);
            let t0 = Instant::now();
            let img = self.cap.window_stream(fg.hwnd)?;
            // The image's top-left is the frame's top-left (1:1 pixels).
            let region = [b[0], b[1], b[2].min(img.width as f64), b[3].min(img.height as f64)];
            let img = frame::crop(img, [b[0], b[1]], region)?;
            let img = frame::fit(img, long_edge);
            let jpeg = self.jpeg.encode(&img)?;
            let fr = [img.width, img.height];
            let ms_capture = t0.elapsed().as_millis();
            let t1 = Instant::now();
            let (table, total) = match fg.binding {
                Some(bind) => self.table(bind, region, fr, cap_elements),
                None => (Vec::new(), 0),
            };
            Ok(Observation {
                jpeg,
                mapping: Mapping { region, frame: fr },
                display,
                table,
                total_elements: total,
                ms_capture,
                ms_uia: t1.elapsed().as_millis(),
            })
        }

        pub fn observe(&mut self, fg: &Foreground, long_edge: u32, cap_elements: usize) -> Result<Observation, String> {
            self.cap.refresh();
            let (display, region) = display_of(&self.cap, fg.rect);
            let t0 = Instant::now();
            let (img, rect) = self.cap.monitor_stream(display)?;
            let img = frame::crop(img, [rect[0] as f64, rect[1] as f64], region)?;
            let img = frame::fit(img, long_edge);
            let jpeg = self.jpeg.encode(&img)?;
            let fr = [img.width, img.height];
            let ms_capture = t0.elapsed().as_millis();
            let t1 = Instant::now();
            let (table, total) = match fg.binding {
                Some(b) => self.table(b, region, fr, cap_elements),
                None => (Vec::new(), 0),
            };
            Ok(Observation {
                jpeg,
                mapping: Mapping { region, frame: fr },
                display,
                table,
                total_elements: total,
                ms_capture,
                ms_uia: t1.elapsed().as_millis(),
            })
        }

        /// The numbered table of the foreground app only (UIA cache request
        /// on its own top-level windows). A read error leaves the table empty:
        /// Claude then works from pixels.
        /// A fresh element table for the local checks (the window title
        /// is read by the caller).
        pub fn poll_table(&mut self, b: TargetBinding, region: [f64; 4], frame: [u32; 2], cap: usize) -> Vec<AxElement> {
            match self.poll.tree(b, region, frame) {
                Ok(tree) => {
                    let (mut t, _) = privacy::element_table(&tree, b, frame);
                    t.truncate(cap);
                    t
                }
                Err(_) => Vec::new(),
            }
        }

        pub fn table(
            &mut self,
            b: TargetBinding,
            region: [f64; 4],
            frame: [u32; 2],
            cap_elements: usize,
        ) -> (Vec<AxElement>, usize) {
            match self.ax.tree(b, region, frame) {
                Ok(tree) => {
                    let (mut t, truncated) = privacy::element_table(&tree, b, frame);
                    let total = if truncated { t.len() + 1 } else { t.len() };
                    t.truncate(cap_elements);
                    (t, total)
                }
                Err(_) => (Vec::new(), 0),
            }
        }
    }
}
