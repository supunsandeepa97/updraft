//! Small Windows calls Updraft needs that freefall-windows does not offer:
//! the foreground window, elevation, ShellExecute for `open`, and the UI
//! Automation element at a point (or with focus) for the risk floor.

use std::ffi::c_void;

use freefall_client_core::privacy::TargetBinding;
use freefall_windows::win::probe;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT, RECT};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, UIA_IsDialogPropertyId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR};

use crate::risk::Target;

#[derive(Debug, Clone)]
pub struct Foreground {
    #[allow(dead_code)]
    pub hwnd: isize,
    pub pid: u32,
    /// Full path of the executable (empty when it cannot be read).
    pub exe: String,
    pub title: String,
    pub binding: Option<TargetBinding>,
    /// Window rect in physical screen pixels `[x, y, w, h]`.
    pub rect: [f64; 4],
    pub elevated: bool,
}

impl Foreground {
    pub fn exe_name(&self) -> &str {
        self.exe.rsplit(['\\', '/']).next().unwrap_or(&self.exe)
    }
    pub fn is_own(&self) -> bool {
        self.pid == own_pid()
    }
}

pub fn own_pid() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetCurrentProcessId() }
}

fn token_elevated(process: HANDLE) -> Option<bool> {
    // SAFETY: plain token query on a handle we own; closed below.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let r = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut e as *mut _ as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        r.ok()?;
        Some(e.TokenIsElevated != 0)
    }
}

/// Whether a process runs as administrator. Unknown counts as elevated
/// (UIPI would block input to it anyway).
pub fn is_elevated(pid: u32) -> bool {
    // SAFETY: a limited query handle, closed after use.
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let r = token_elevated(h);
                let _ = CloseHandle(h);
                r.unwrap_or(true)
            }
            Err(_) => true,
        }
    }
}

pub fn self_elevated() -> bool {
    // SAFETY: the pseudo handle needs no closing.
    token_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false)
}

pub fn window_of(hwnd: isize) -> Option<Foreground> {
    let h = probe::hwnd(hwnd);
    if h.0.is_null() {
        return None;
    }
    // A Store app's frame: the app's own process, not the frame host.
    let (pid, _) = probe::owner_of(h);
    let pid = if pid == 0 { probe::pid_of(h) } else { pid };
    let mut r = RECT::default();
    // SAFETY: plain query; an invalid window leaves the rect empty.
    let _ = unsafe { GetWindowRect(h, &mut r) };
    let binding = probe::start_time(pid).map(|start_time| TargetBinding { pid, start_time });
    Some(Foreground {
        hwnd,
        pid,
        exe: probe::image_path(pid).unwrap_or_default(),
        title: probe::title(hwnd),
        binding,
        // The desktop spans every monitor: it is worked on through the primary one.
        rect: if is_desktop(hwnd) {
            primary_rect()
        } else {
            [
                r.left as f64,
                r.top as f64,
                (r.right - r.left) as f64,
                (r.bottom - r.top) as f64,
            ]
        },
        elevated: pid != own_pid() && is_elevated(pid) && !self_elevated(),
    })
}

pub fn foreground() -> Option<Foreground> {
    // SAFETY: no arguments.
    let h = unsafe { GetForegroundWindow() };
    window_of(h.0 as isize)
}

/// The primary monitor `[x, y, w, h]` in physical pixels.
pub fn primary_rect() -> [f64; 4] {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: plain queries.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    [0.0, 0.0, w.max(1) as f64, h.max(1) as f64]
}

/// The window that holds the desktop icons (Progman, or the WorkerW that
/// hosts SHELLDLL_DefView on older builds).
pub fn shell_window() -> isize {
    // SAFETY: a plain query.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetShellWindow() }.0 as isize
}

/// The desktop icon list view (FolderView), if the shell is running.
pub fn desktop_list() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
    use windows::core::w;
    let find_in = |parent: HWND| -> Option<HWND> {
        // SAFETY: plain window lookups; a missing child is an error.
        unsafe {
            let dv = FindWindowExW(Some(parent), None, w!("SHELLDLL_DefView"), PCWSTR::null()).ok()?;
            FindWindowExW(Some(dv), None, w!("SysListView32"), PCWSTR::null()).ok()
        }
    };
    if let Some(l) = find_in(probe::hwnd(shell_window())) {
        return Some(l.0 as isize);
    }
    // Older layout: a WorkerW sibling holds the view.
    probe::raw_windows()
        .into_iter()
        .filter(|w| w.class == "WorkerW")
        .find_map(|w| find_in(probe::hwnd(w.hwnd)))
        .map(|l| l.0 as isize)
}

/// The desktop (its icons): the shell window, or a WorkerW that holds them.
pub fn is_desktop(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    if hwnd == shell_window() {
        return true;
    }
    let class = probe::class_name(probe::hwnd(hwnd));
    if class != "Progman" && class != "WorkerW" {
        return false;
    }
    use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
    // SAFETY: a plain lookup of a child window.
    unsafe { FindWindowExW(Some(probe::hwnd(hwnd)), None, windows::core::w!("SHELLDLL_DefView"), PCWSTR::null()) }
        .is_ok()
}

/// The taskbar (main or secondary).
pub fn is_taskbar(hwnd: isize) -> bool {
    let class = probe::class_name(probe::hwnd(hwnd));
    class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd"
}

impl Foreground {
    pub fn is_desktop(&self) -> bool {
        is_desktop(self.hwnd)
    }
}

/// The user's window: the one in front, or, when one of Updraft's own windows
/// is in front (the command box, the tray menu's window, the pill), the
/// topmost real window behind it, else the desktop. Updraft's own windows are
/// never a target and are never moved or minimized.
pub fn user_window() -> Option<Foreground> {
    if let Some(f) = foreground()
        && !f.is_own()
        && f.hwnd != 0
        && !is_iconic(f.hwnd)
        && !is_shell_chrome(f.hwnd)
    {
        // The desktop in front (after show desktop): its icon window.
        let class = probe::class_name(probe::hwnd(f.hwnd));
        if (class == "WorkerW" || class == "Progman") && !is_desktop(f.hwnd) {
            return window_of(shell_window());
        }
        return Some(f);
    }
    let own = own_pid();
    let next = probe::raw_windows().into_iter().find(|w| {
        w.visible
            && !w.cloaked
            && !w.iconic
            && !w.tool
            && w.bounds[2] > w.bounds[0]
            && w.pid != own
            && !is_topmost(w.hwnd)
            && !matches!(
                w.class.as_str(),
                "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
            )
            && !probe::title(w.hwnd).is_empty()
    });
    match next {
        Some(w) => window_of(w.hwnd),
        None => window_of(shell_window()),
    }
}

/// Minimized (after show desktop the last active window stays "in front"
/// while minimized: it is not where the user works).
fn is_iconic(hwnd: isize) -> bool {
    // SAFETY: a plain query.
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(probe::hwnd(hwnd)) }.as_bool()
}

/// The taskbar, the tray overflow, Start and other shell flyouts, and
/// hidden or tool windows: in front for a moment (a tray click), never where
/// the user works.
fn is_shell_chrome(hwnd: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, IsWindowVisible, WS_EX_TOOLWINDOW};
    let h = probe::hwnd(hwnd);
    let class = probe::class_name(h);
    // SAFETY: plain queries.
    let (visible, ex) = unsafe { (IsWindowVisible(h).as_bool(), GetWindowLongW(h, GWL_EXSTYLE) as u32) };
    !visible
        || ex & WS_EX_TOOLWINDOW.0 != 0
        || matches!(
            class.as_str(),
            "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "NotifyIconOverflowWindow"
                | "TopLevelWindowForOverflowXamlIsland"
                | "Xaml_WindowedPopupClass"
                | "Windows.UI.Core.CoreWindow"
        )
}

/// Always-on-top windows (status pills, widgets) are not where the user works.
fn is_topmost(hwnd: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, WS_EX_TOPMOST};
    // SAFETY: a plain style query.
    let ex = unsafe { GetWindowLongW(probe::hwnd(hwnd), GWL_EXSTYLE) } as u32;
    ex & WS_EX_TOPMOST.0 != 0
}

/// A window named by the user ("Calculator", "outlook"): the topmost whose
/// title or program name matches, minimized ones included. Never Updraft's
/// own, never the desktop or taskbar.
pub fn window_named(name: &str, prefer_minimized: Option<bool>) -> Option<(Foreground, bool)> {
    let want = name.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let own = own_pid();
    let mut best: Option<(u8, isize, bool)> = None;
    let mut exes = std::collections::HashMap::new();
    for w in probe::raw_windows() {
        if !w.visible || w.cloaked || w.tool || w.pid == own {
            continue;
        }
        if freefall_windows::winlist::is_shell_window(&w.class) {
            continue;
        }
        let title = probe::title(w.hwnd);
        if title.is_empty() {
            continue;
        }
        let (pid, _) = probe::owner_of(probe::hwnd(w.hwnd));
        let pid = if pid == 0 { w.pid } else { pid };
        if pid == own {
            continue;
        }
        let exe = exes
            .entry(pid)
            .or_insert_with(|| {
                probe::image_path(pid)
                    .map(|p| {
                        p.rsplit(['\\', '/'])
                            .next()
                            .unwrap_or(&p)
                            .to_lowercase()
                            .trim_end_matches(".exe")
                            .to_string()
                    })
                    .unwrap_or_default()
            })
            .clone();
        let score = crate::system::name_score(&want, &title.to_lowercase(), &exe);
        // Restore prefers a minimized window of that name, minimize a showing one.
        let score = if score == 0 {
            0
        } else {
            score * 2 + u8::from(prefer_minimized == Some(w.iconic))
        };
        if score > 0 && best.is_none_or(|(s, _, _)| score > s) {
            best = Some((score, w.hwnd, w.iconic));
        }
    }
    let (_, h, iconic) = best?;
    window_of(h).map(|f| (f, iconic))
}

/// Bring a window to the front for the user (they asked to switch to it):
/// restored first if minimized.
pub fn bring_to_front(hwnd: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, ShowWindow};
    let h = probe::hwnd(hwnd);
    // SAFETY: plain window calls on a window we found.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
    }
    give_back(hwnd)
}

/// `open "target"`: an app name, a folder or an https link, as the file of
/// ShellExecute (never as parameters, so nothing after it runs as a command).
pub fn shell_open(target: &str) -> Result<(), String> {
    let file = HSTRING::from(target);
    let verb = HSTRING::from("open");
    // SAFETY: valid wide strings for the call's duration.
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open {target:?} (code {})", r.0 as isize))
    }
}

/// UI Automation for the risk floor (one per task thread).
pub struct Probe {
    uia: IUIAutomation,
}

impl Probe {
    pub fn new() -> Result<Probe, String> {
        // SAFETY: COM is initialized on this thread (win::init).
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(|e| format!("uia: {e}"))?;
        Ok(Probe { uia })
    }

    fn describe(&self, e: &IUIAutomationElement) -> Target {
        // SAFETY: Current* reads on a live element of this thread's client.
        unsafe {
            let mut t = Target {
                name: e.CurrentName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CurrentAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                role: e
                    .CurrentLocalizedControlType()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                password: e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false),
                dialog: String::new(),
            };
            // Walk up to the dialog around it (a few levels, never the desktop).
            if let Ok(walker) = self.uia.ControlViewWalker() {
                let mut cur = walker.GetParentElement(e).ok();
                for _ in 0..12 {
                    let Some(p) = cur else { break };
                    let is_window = p
                        .CurrentControlType()
                        .map(|c| c == UIA_WindowControlTypeId)
                        .unwrap_or(false);
                    let class = p.CurrentClassName().map(|s| s.to_string()).unwrap_or_default();
                    let is_dialog = p
                        .GetCurrentPropertyValue(UIA_IsDialogPropertyId)
                        .ok()
                        .and_then(|v| bool::try_from(&v).ok())
                        .unwrap_or(false);
                    if is_dialog || class == "#32770" {
                        t.dialog = p.CurrentName().map(|s| s.to_string()).unwrap_or_default();
                        break;
                    }
                    if is_window {
                        break; // the app's own window: its title is not a dialog
                    }
                    cur = walker.GetParentElement(&p).ok();
                }
            }
            t
        }
    }

    /// The element under a screen point.
    pub fn at(&self, x: f64, y: f64) -> Option<Target> {
        let p = POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        };
        // SAFETY: a plain hit test.
        let e = unsafe { self.uia.ElementFromPoint(p) }.ok()?;
        Some(self.describe(&e))
    }

    /// The element with keyboard focus (what Enter would press).
    pub fn focused(&self) -> Option<Target> {
        // SAFETY: a plain query.
        let e = unsafe { self.uia.GetFocusedElement() }.ok()?;
        Some(self.describe(&e))
    }

    /// The text of the focused document or field of process `pid` (UIA
    /// TextPattern, at most `max` characters), for `expect` checks only: it
    /// is compared on this PC and never sent. None for a password field,
    /// another process, or an element without text.
    pub fn focused_text(&self, pid: u32, max: i32) -> Option<String> {
        use windows::Win32::UI::Accessibility::{IUIAutomationTextPattern, UIA_TextPatternId};
        use windows::core::Interface;
        // SAFETY: plain UIA queries on the focused element; results are checked.
        unsafe {
            let e = self.uia.GetFocusedElement().ok()?;
            if e.CurrentProcessId().ok()? as u32 != pid || e.CurrentIsPassword().ok()?.as_bool() {
                return None;
            }
            let tp: IUIAutomationTextPattern = e.GetCurrentPattern(UIA_TextPatternId).ok()?.cast().ok()?;
            let text = tp.DocumentRange().ok()?.GetText(max).ok()?;
            Some(text.to_string())
        }
    }
}

/// Bring a window to the front (the window that was in front before the
/// command box opened).
pub fn activate(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    if hwnd != 0 {
        // SAFETY: a window handle we saw; a stale one just fails.
        let _ = unsafe { SetForegroundWindow(HWND(hwnd as *mut c_void)) };
    }
}

/// Visible app windows (not minimized, cloaked or tool windows), topmost
/// first, as (hwnd, app pid): a Store app frame counts as the app's.
fn app_windows() -> Vec<(isize, u32)> {
    probe::raw_windows()
        .into_iter()
        .filter(|w| w.visible && !w.cloaked && !w.iconic && !w.tool && w.bounds[2] > w.bounds[0])
        .map(|w| {
            let (pid, _) = probe::owner_of(probe::hwnd(w.hwnd));
            (w.hwnd, if pid == 0 { w.pid } else { pid })
        })
        .collect()
}

/// The topmost visible window of the app `exe` ("CalculatorApp.exe" or
/// "calculatorapp"), wherever it is in the window order.
pub fn find_app(exe: &str) -> Option<Foreground> {
    let want = exe.to_ascii_lowercase();
    let want = want.trim_end_matches(".exe");
    let mut seen = std::collections::HashMap::new();
    for (h, pid) in app_windows() {
        let hit = *seen.entry(pid).or_insert_with(|| {
            probe::image_path(pid)
                .map(|p| {
                    let name = p.rsplit(['\\', '/']).next().unwrap_or(&p).to_ascii_lowercase();
                    name.trim_end_matches(".exe") == want
                })
                .unwrap_or(false)
        });
        if hit {
            return window_of(h);
        }
    }
    None
}

/// The app's window to work on now: `hwnd`, or a window of the same app
/// that `hwnd` owns (a dialog it opened) when that one is above it.
/// None when `hwnd` is gone or minimized and nothing it owns is showing.
pub fn target_window(hwnd: isize, pid: u32) -> Option<Foreground> {
    use windows::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow, IsWindow};
    // The desktop and the taskbar are not app windows, but they are targets.
    // SAFETY: a plain query.
    if (is_desktop(hwnd) || is_taskbar(hwnd)) && unsafe { IsWindow(Some(probe::hwnd(hwnd))) }.as_bool() {
        return window_of(hwnd);
    }
    for (h, p) in app_windows() {
        if p != pid {
            continue;
        }
        // SAFETY: a plain query; a stale handle yields an error.
        let owner = unsafe { GetWindow(probe::hwnd(h), GW_OWNER) }
            .map(|o| o.0 as isize)
            .unwrap_or(0);
        if h == hwnd || owner == hwnd {
            return window_of(h);
        }
    }
    None
}

/// The extended frame bounds `[x, y, w, h]` (without the invisible resize
/// borders): what per-window capture shows.
pub fn frame_bounds(hwnd: isize) -> Option<[f64; 4]> {
    probe::raw_windows().into_iter().find(|w| w.hwnd == hwnd).map(|w| {
        let b = w.bounds;
        [b[0] as f64, b[1] as f64, (b[2] - b[0]) as f64, (b[3] - b[1]) as f64]
    })
}

/// The app (pid) whose window is under a screen point.
pub fn pid_at(x: f64, y: f64) -> Option<u32> {
    // SAFETY: a plain query.
    let h = unsafe {
        windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        })
    };
    if h.is_invalid() {
        return None;
    }
    // SAFETY: a plain query.
    let top = unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(h, windows::Win32::UI::WindowsAndMessaging::GA_ROOT) };
    let (pid, _) = probe::owner_of(top);
    Some(if pid == 0 { probe::pid_of(h) } else { pid })
}

/// Put the user's window back in front after the target app activated
/// itself (Store apps do when a UI Automation button is pressed). Only ever
/// called with the window the user had in front a moment before.
pub fn give_back(user: isize) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{BringWindowToTop, GetWindowThreadProcessId, SetForegroundWindow};
    let h = probe::hwnd(user);
    // SAFETY: plain window calls; the input attach is undone straight after.
    unsafe {
        let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = BringWindowToTop(h);
        let ok = SetForegroundWindow(h).as_bool();
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
        ok && GetForegroundWindow() == h
    }
}

/// The window class under a screen point (physical pixels).
pub fn class_at(x: f64, y: f64) -> Option<String> {
    // SAFETY: a plain query.
    let h = unsafe {
        windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        })
    };
    (!h.is_invalid()).then(|| probe::class_name(h))
}

/// Where the real pointer is now (physical pixels).
pub fn cursor_pos() -> Option<(f64, f64)> {
    let mut p = POINT::default();
    // SAFETY: a plain read into our POINT.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) }
        .ok()
        .map(|_| (p.x as f64, p.y as f64))
}
