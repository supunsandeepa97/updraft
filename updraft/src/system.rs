//! System actions: things a person does with Win+D, the taskbar or a desktop
//! double-click, done without the user's mouse or keyboard (real-use fixes,
//! 21 Dec 2026). Live and Claude both write them as `sys ACTION ["arg"]`
//! lines; Updraft also reads the shortcuts models already reach for
//! (`press win+d`, `open "shell:RecycleBinFolder"`) as the same actions.
//!
//! Every argument that reaches Windows comes from a fixed table here: a
//! folder or Settings page the model names is looked up, never passed on.
//! These lines are Updraft's own: they are taken out of the stream before
//! the shared line parser (as `expect` lines are). The pure part is first;
//! the Win32 calls are in `win`.

/// A known folder `open_folder` may open (the explorer.exe argument is fixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    RecycleBin,
    Downloads,
    Documents,
    Desktop,
    ControlPanel,
}

impl Folder {
    pub const ALL: [Folder; 5] = [
        Folder::RecycleBin,
        Folder::Downloads,
        Folder::Documents,
        Folder::Desktop,
        Folder::ControlPanel,
    ];

    /// The only text ever given to explorer.exe.
    pub fn shell_arg(self) -> &'static str {
        match self {
            Folder::RecycleBin => "shell:RecycleBinFolder",
            Folder::Downloads => "shell:Downloads",
            Folder::Documents => "shell:Personal",
            Folder::Desktop => "shell:Desktop",
            Folder::ControlPanel => "shell:ControlPanelFolder",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Folder::RecycleBin => "Recycle Bin",
            Folder::Downloads => "Downloads",
            Folder::Documents => "Documents",
            Folder::Desktop => "Desktop",
            Folder::ControlPanel => "Control Panel",
        }
    }

    pub fn from_name(s: &str) -> Option<Folder> {
        let k = key(s);
        let k = k.strip_prefix("shell:").unwrap_or(&k).replace(['_', ':', ' ', '-'], "");
        Some(match k.as_str() {
            "recyclebin" | "recyclebinfolder" | "bin" | "trash" => Folder::RecycleBin,
            "downloads" | "download" => Folder::Downloads,
            "documents" | "personal" | "mydocuments" | "docs" => Folder::Documents,
            "desktop" => Folder::Desktop,
            "controlpanel" | "controlpanelfolder" => Folder::ControlPanel,
            _ => return None,
        })
    }
}

/// Settings pages `settings` may open: (names, ms-settings URI).
pub const SETTINGS: &[(&[&str], &str)] = &[
    (&["home", "settings", ""], "ms-settings:"),
    (&["display", "screen", "brightness"], "ms-settings:display"),
    (&["sound", "audio", "volume"], "ms-settings:sound"),
    (&["bluetooth", "devices"], "ms-settings:bluetooth"),
    (&["network", "internet"], "ms-settings:network-status"),
    (&["wifi", "wi-fi"], "ms-settings:network-wifi"),
    (&["notifications"], "ms-settings:notifications"),
    (&["power", "sleep", "battery"], "ms-settings:powersleep"),
    (&["storage"], "ms-settings:storagesense"),
    (&["apps", "installed apps"], "ms-settings:appsfeatures"),
    (&["default apps"], "ms-settings:defaultapps"),
    (&["windows update", "update", "updates"], "ms-settings:windowsupdate"),
    (&["personalization", "personalisation"], "ms-settings:personalization"),
    (&["background", "wallpaper"], "ms-settings:personalization-background"),
    (&["mouse"], "ms-settings:mousetouchpad"),
    (&["keyboard", "typing"], "ms-settings:typing"),
    (&["privacy"], "ms-settings:privacy"),
    (&["about", "system info"], "ms-settings:about"),
    (&["date", "time", "date and time"], "ms-settings:dateandtime"),
    (&["language", "region"], "ms-settings:regionlanguage"),
];

pub fn settings_uri(name: &str) -> Option<&'static str> {
    let k = name.trim().to_lowercase();
    let k = k.strip_prefix("ms-settings:").map(str::to_string).unwrap_or(k);
    let k = k.replace(['_', '-'], " ");
    SETTINGS
        .iter()
        .find(|(names, uri)| names.contains(&k.as_str()) || uri.trim_start_matches("ms-settings:").replace('-', " ") == k)
        .map(|(_, uri)| *uri)
}

/// WM_APPCOMMAND codes (sound and media keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppCmd {
    VolumeUp,
    VolumeDown,
    Mute,
    PlayPause,
    Next,
    Previous,
    StopMedia,
}

impl AppCmd {
    pub fn code(self) -> u32 {
        match self {
            AppCmd::Mute => 8,
            AppCmd::VolumeDown => 9,
            AppCmd::VolumeUp => 10,
            AppCmd::Next => 11,
            AppCmd::Previous => 12,
            AppCmd::StopMedia => 13,
            AppCmd::PlayPause => 14,
        }
    }
    fn from_name(s: &str) -> Option<AppCmd> {
        Some(match key(s).replace(' ', "_").as_str() {
            "up" | "volume_up" | "louder" => AppCmd::VolumeUp,
            "down" | "volume_down" | "quieter" | "softer" => AppCmd::VolumeDown,
            "mute" | "unmute" | "volume_mute" => AppCmd::Mute,
            "play" | "pause" | "play_pause" | "playpause" | "resume" => AppCmd::PlayPause,
            "next" | "next_track" | "skip" => AppCmd::Next,
            "previous" | "prev" | "previous_track" | "back" => AppCmd::Previous,
            "stop" | "stop_media" => AppCmd::StopMedia,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sys {
    /// Minimize every window (Win+M; Shell.Application MinimizeAll).
    ShowDesktop,
    /// Bring them back (UndoMinimizeALL).
    RestoreWindows,
    OpenFolder(Folder),
    /// Permanent delete: always asks, with the item count and size.
    EmptyRecycleBin,
    Switch(String),
    /// None: the window Updraft works on.
    Close(Option<String>),
    Minimize(Option<String>),
    Maximize(Option<String>),
    Restore(Option<String>),
    App(AppCmd),
    Settings(&'static str),
    /// Open a desktop icon by its name (Recycle Bin, This PC, a shortcut).
    OpenIcon(String),
    /// Any folder or document under Desktop, Documents, Downloads or
    /// OneDrive by a spoken name (`findfile`: fuzzy, never programs).
    OpenNamed(String),
    StartMenu,
}

fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The argument: quoted or bare words.
fn arg(rest: &str) -> Option<String> {
    let r = rest.trim();
    if r.is_empty() {
        return None;
    }
    let inner = if (r.starts_with('"') && r.ends_with('"') && r.len() >= 2)
        || (r.starts_with('\u{201C}') && r.ends_with('\u{201D}'))
    {
        let mut c = r.chars();
        c.next();
        c.next_back();
        c.as_str().trim().to_string()
    } else {
        r.to_string()
    };
    (!inner.is_empty()).then_some(inner)
}

/// What the model may write, for the prompt's error text.
pub const ACTIONS: &str = "show_desktop, restore_windows, open_folder \"Recycle Bin|Downloads|Documents|Desktop|Control Panel|any folder name\", open_file \"document name\", \
empty_recycle_bin, switch \"app or window\", close [\"app or window\"], minimize|maximize|restore [\"app or window\"], \
volume up|down|mute, media play|next|previous|stop, settings \"display|sound|bluetooth|wifi|...\", open_icon \"desktop icon\", start_menu";

/// A system line: `Some(Ok)` to run, `Some(Err(why))` for a refused one,
/// `None` when the line is not a system action (the shared parser reads it).
pub fn parse(line: &str) -> Option<Result<Sys, String>> {
    let l = line.trim();
    let lower = l.to_lowercase();
    // Shortcuts the background cannot press, read as what they mean.
    if let Some(keys) = lower.strip_prefix("press ") {
        let mut k: Vec<&str> = keys.split('+').map(str::trim).collect();
        k.sort();
        // Alt+F4 is a close request: the same watched close, no keyboard.
        if k == ["alt", "f4"] {
            return Some(Ok(Sys::Close(None)));
        }
        let is_win = |s: &str| matches!(s, "win" | "lwin" | "rwin" | "windows" | "cmd" | "super" | "meta");
        let wins = k.iter().filter(|s| is_win(s)).count();
        if wins == 1 {
            let rest: Vec<&str> = k.iter().copied().filter(|s| !is_win(s)).collect();
            return match rest.as_slice() {
                [] => Some(Ok(Sys::StartMenu)),
                ["d"] | ["m"] => Some(Ok(Sys::ShowDesktop)),
                ["m", "shift"] => Some(Ok(Sys::RestoreWindows)),
                ["i"] => Some(Ok(Sys::Settings("ms-settings:"))),
                ["down"] => Some(Ok(Sys::Minimize(None))),
                ["up"] => Some(Ok(Sys::Maximize(None))),
                _ => None,
            };
        }
        return None;
    }
    if let Some(rest) = lower.strip_prefix("open ") {
        let target = arg(&l[5..]).unwrap_or_default();
        let _ = rest;
        let t = target.to_lowercase();
        if t.starts_with("shell:") {
            return Some(Folder::from_name(&t).map(Sys::OpenFolder).ok_or_else(|| {
                format!(
                    "only these folders can be opened: {}; use sys open_folder \"...\"",
                    Folder::ALL.map(Folder::name).join(", ")
                )
            }));
        }
        if t.starts_with("ms-settings:") {
            return Some(
                settings_uri(&t)
                    .map(Sys::Settings)
                    .ok_or_else(|| "that Settings page is not on Updraft's list; use sys settings \"display\" (or sound, wifi, bluetooth...)".to_string()),
            );
        }
        return None;
    }
    let rest = lower.strip_prefix("sys ").map(|_| &l[4..])?;
    let rest = rest.trim();
    let (name, a) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let name = key(name).replace('-', "_");
    let a = arg(a);
    let need = |what: &str| format!("sys {name} needs {what}");
    Some(match name.as_str() {
        "show_desktop" | "desktop" | "minimize_all" => Ok(Sys::ShowDesktop),
        "restore_windows" | "restore_all" | "undo_minimize_all" | "unminimize_all" => Ok(Sys::RestoreWindows),
        "open_folder" | "folder" | "open_file" | "open_document" | "open_named" => match a {
            Some(f) if f.contains(['\\', '/', ':']) => Err(format!(
                "say the folder's or document's name, not a path (known folders: {})",
                Folder::ALL.map(Folder::name).join(", ")
            )),
            Some(f) => Ok(Folder::from_name(&f).map(Sys::OpenFolder).unwrap_or(Sys::OpenNamed(f))),
            None => Err(need("a folder or document name")),
        },
        "empty_recycle_bin" | "empty_bin" | "empty_trash" => Ok(Sys::EmptyRecycleBin),
        "switch" | "switch_to" | "focus" | "activate" | "show" => a.map(Sys::Switch).ok_or_else(|| need("an app or window name")),
        "close" | "close_window" => Ok(Sys::Close(a)),
        "minimize" | "minimise" => Ok(Sys::Minimize(a)),
        "maximize" | "maximise" => Ok(Sys::Maximize(a)),
        "restore" | "unminimize" => Ok(Sys::Restore(a)),
        "volume" | "media" => match a.as_deref().and_then(AppCmd::from_name) {
            Some(c) => Ok(Sys::App(c)),
            None => Err(need("up, down, mute, play, next, previous or stop")),
        },
        "volume_up" | "volume_down" | "mute" | "play_pause" | "next_track" | "previous_track" | "stop_media" => {
            AppCmd::from_name(&name).map(Sys::App).ok_or_else(|| need("a media action"))
        }
        "settings" => settings_uri(a.as_deref().unwrap_or(""))
            .map(Sys::Settings)
            .ok_or_else(|| "that Settings page is not on Updraft's list (display, sound, bluetooth, wifi, network, power, storage, apps, update, background...)".to_string()),
        "open_icon" | "desktop_icon" | "open_desktop_icon" => a.map(Sys::OpenIcon).ok_or_else(|| need("the icon's name")),
        "start" | "start_menu" => Ok(Sys::StartMenu),
        _ => Err(format!("unknown system action {name:?}; known: {ACTIONS}")),
    })
}

impl Sys {
    /// The pointer's label and the task pill step.
    pub fn describe(&self) -> String {
        let on = |w: &Option<String>| w.as_deref().unwrap_or("this window").to_string();
        match self {
            Sys::ShowDesktop => "Show the desktop".into(),
            Sys::RestoreWindows => "Bring the windows back".into(),
            Sys::OpenFolder(f) => format!("Open {}", f.name()),
            Sys::EmptyRecycleBin => "Empty the Recycle Bin".into(),
            Sys::Switch(w) => format!("Switch to {w}"),
            Sys::Close(w) => format!("Close {}", on(w)),
            Sys::Minimize(w) => format!("Minimize {}", on(w)),
            Sys::Maximize(w) => format!("Maximize {}", on(w)),
            Sys::Restore(w) => format!("Restore {}", on(w)),
            Sys::App(c) => match c {
                AppCmd::VolumeUp => "Volume up".into(),
                AppCmd::VolumeDown => "Volume down".into(),
                AppCmd::Mute => "Mute / unmute".into(),
                AppCmd::PlayPause => "Play / pause".into(),
                AppCmd::Next => "Next track".into(),
                AppCmd::Previous => "Previous track".into(),
                AppCmd::StopMedia => "Stop the music".into(),
            },
            Sys::Settings(u) => format!("Open Settings ({})", u.trim_start_matches("ms-settings:")),
            Sys::OpenIcon(n) => format!("Open {n} on the desktop"),
            Sys::OpenNamed(n) => format!("Open {n}"),
            Sys::StartMenu => "Open Start".into(),
        }
    }

    /// The window name this action works on, if it names one.
    pub fn window(&self) -> Option<&Option<String>> {
        match self {
            Sys::Close(w) | Sys::Minimize(w) | Sys::Maximize(w) | Sys::Restore(w) => Some(w),
            _ => None,
        }
    }
}

/// How well a window matches a spoken name: 3 exact title or program, 2
/// program contains it or the title starts with it, 1 the title contains it.
pub fn name_score(want: &str, title_lower: &str, exe_lower: &str) -> u8 {
    let exe_clean = exe_lower.trim_end_matches("app");
    if title_lower == want || exe_lower == want || exe_clean == want {
        3
    } else if (!exe_lower.is_empty() && exe_lower.contains(want)) || title_lower.starts_with(want) {
        2
    } else if title_lower.contains(want) {
        1
    } else {
        0
    }
}

// ------------------------------------------------------------------ closing

/// How long Updraft watches a window after asking it to close.
pub const CLOSE_WATCH_MS: u64 = 1500;

/// A button's name as people read it: lower case, no `&` accelerator, curly
/// apostrophes made straight, no trailing dots or "(Alt+N)" hints.
pub fn button_name(name: &str) -> String {
    let n = name.replace('&', "").replace(['\u{2019}', '\u{2018}'], "'");
    let n = n.split(['(', '\t']).next().unwrap_or("").trim().trim_end_matches(['.', '\u{2026}']).trim();
    n.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The answers of an app's "Save changes?" prompt that throw work away.
/// These are only ever on such a prompt.
pub fn is_discard_answer(name: &str) -> bool {
    matches!(
        button_name(name).as_str(),
        "don't save" | "dont save" | "do not save" | "don't save changes" | "discard" | "discard changes"
            | "close without saving" | "exit without saving" | "don't save and close" | "no, don't save"
    )
}

/// Any answer of a save prompt (the user's choice, never Updraft's).
pub fn is_save_answer(name: &str) -> bool {
    is_discard_answer(name) || matches!(button_name(name).as_str(), "save" | "save changes" | "save all" | "cancel")
}

/// The buttons say "this is a Save changes? prompt": a Don't Save or Discard
/// button. Save + Cancel alone is every Save As dialog, so it does not count.
pub fn save_prompt_buttons(buttons: &[String]) -> bool {
    buttons.iter().any(|b| is_discard_answer(b))
}

/// A window of the app that appeared after the close request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewWindow {
    pub class: String,
    /// Owned by the window Updraft asked to close (a modal dialog of it).
    pub owned_by_target: bool,
    /// Button names inside it, when read.
    pub buttons: Vec<String>,
}

/// What Updraft saw after `WM_CLOSE`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AfterClose {
    /// The window is still there (visible, not cloaked).
    pub target_alive: bool,
    /// The window still takes input (a modal dialog disables its owner).
    pub target_enabled: bool,
    pub new_windows: Vec<NewWindow>,
    /// Button names read with UI Automation inside the app's windows (an
    /// in-window prompt such as Windows 11 Notepad's).
    pub buttons: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseSeen {
    /// The window is gone.
    Closed,
    /// The app asks the user (save changes, or a question of its own):
    /// stop, never answer it.
    AppAsks,
    /// Nothing yet: keep watching (or, at the end, it did not close).
    StillOpen,
}

/// The verdict on one look after the close request.
pub fn close_seen(a: &AfterClose) -> CloseSeen {
    if !a.target_alive {
        return CloseSeen::Closed;
    }
    let dialog = |w: &NewWindow| {
        w.owned_by_target
            && (matches!(w.class.as_str(), "#32770" | "NUIDialog" | "bosa_sdm_msword" | "bosa_sdm_XL9")
                || save_prompt_buttons(&w.buttons)
                || !a.target_enabled)
    };
    if a.new_windows.iter().any(dialog) || save_prompt_buttons(&a.buttons) {
        return CloseSeen::AppAsks;
    }
    if a.new_windows.iter().any(|w| save_prompt_buttons(&w.buttons)) {
        return CloseSeen::AppAsks;
    }
    CloseSeen::StillOpen
}

/// What the task pill says when the app asks.
pub fn asks_to_save(app: &str) -> String {
    format!("{app} asks to save changes \u{2014} your choice")
}

/// A program name for people: "notepad.exe" -> "Notepad".
pub fn app_name(exe: &str, title: &str) -> String {
    let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    let stem = stem.strip_suffix(".exe").or_else(|| stem.strip_suffix(".EXE")).unwrap_or(stem);
    let known = match stem.to_lowercase().as_str() {
        "winword" => Some("Word"),
        "excel" => Some("Excel"),
        "powerpnt" => Some("PowerPoint"),
        "notepad" => Some("Notepad"),
        "mspaint" => Some("Paint"),
        "explorer" => Some("File Explorer"),
        _ => None,
    };
    if let Some(k) = known {
        return k.to_string();
    }
    if stem.is_empty() {
        let t = title.rsplit(" - ").next().unwrap_or(title).trim();
        return if t.is_empty() { "The app".into() } else { t.to_string() };
    }
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The question the confirm pill asks before emptying the bin.
pub fn empty_question(items: i64, bytes: i64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    format!(
        "empty the Recycle Bin: {items} item{} ({mb:.1} MB) are deleted for good; this cannot be undone",
        if items == 1 { "" } else { "s" }
    )
}

/// A ctrl shortcut Updraft can do without the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chord {
    Copy,
    Cut,
    Paste,
    Undo,
    SelectAll,
    Save,
    New,
    Open,
    Print,
    Find,
}

impl Chord {
    /// ctrl + one letter (the keys as the planner names them).
    pub fn from_keys(keys: &[String]) -> Option<Chord> {
        let k: Vec<String> = keys.iter().map(|k| k.to_lowercase()).collect();
        if k.len() != 2 {
            return None;
        }
        let ctrl = |s: &str| matches!(s, "ctrl" | "control" | "rightcontrol");
        let letter = if ctrl(&k[0]) {
            &k[1]
        } else if ctrl(&k[1]) {
            &k[0]
        } else {
            return None;
        };
        Some(match letter.as_str() {
            "c" => Chord::Copy,
            "x" => Chord::Cut,
            "v" => Chord::Paste,
            "z" => Chord::Undo,
            "a" => Chord::SelectAll,
            "s" => Chord::Save,
            "n" => Chord::New,
            "o" => Chord::Open,
            "p" => Chord::Print,
            "f" => Chord::Find,
            _ => return None,
        })
    }

    /// The menu item or button that does the same (pressed through UIA).
    pub fn command_names(self) -> &'static [&'static str] {
        match self {
            Chord::Copy => &["copy"],
            Chord::Cut => &["cut"],
            Chord::Paste => &["paste"],
            Chord::Undo => &["undo"],
            Chord::SelectAll => &["select all"],
            Chord::Save => &["save"],
            Chord::New => &["new", "new document", "new window"],
            Chord::Open => &["open"],
            Chord::Print => &["print"],
            Chord::Find => &["find", "search"],
        }
    }
}

/// A menu item's name without its accelerator ("&Save\tCtrl+S" -> "save").
pub fn command_name(name: &str) -> String {
    let n = name.split('\t').next().unwrap_or(name);
    let n = n.replace('&', "");
    let n = n.trim().trim_end_matches("...").trim_end_matches('\u{2026}').trim();
    // "Save (Ctrl+S)"
    let n = match n.find(" (") {
        Some(i) if n.ends_with(')') => &n[..i],
        _ => n,
    };
    n.to_lowercase()
}

/// The hint every "impossible in the background" answer ends with.
pub const MOUSE_HINT: &str =
    "turn on 'Allow using my mouse' in the tray (it applies from the next start) if you want me to do this one with your cursor";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_lines_parse() {
        assert_eq!(parse("sys show_desktop"), Some(Ok(Sys::ShowDesktop)));
        assert_eq!(parse("sys restore-windows"), Some(Ok(Sys::RestoreWindows)));
        assert_eq!(
            parse("sys open_folder \"Recycle Bin\""),
            Some(Ok(Sys::OpenFolder(Folder::RecycleBin)))
        );
        assert_eq!(parse("sys switch \"Outlook\""), Some(Ok(Sys::Switch("Outlook".into()))));
        assert_eq!(parse("sys close"), Some(Ok(Sys::Close(None))));
        assert_eq!(parse("sys minimize Calculator"), Some(Ok(Sys::Minimize(Some("Calculator".into())))));
        assert_eq!(parse("sys volume up"), Some(Ok(Sys::App(AppCmd::VolumeUp))));
        assert_eq!(parse("sys media next"), Some(Ok(Sys::App(AppCmd::Next))));
        assert_eq!(parse("sys settings \"display\""), Some(Ok(Sys::Settings("ms-settings:display"))));
        assert_eq!(parse("sys open_icon \"Recycle Bin\""), Some(Ok(Sys::OpenIcon("Recycle Bin".into()))));
        assert_eq!(parse("sys empty_recycle_bin"), Some(Ok(Sys::EmptyRecycleBin)));
        assert!(matches!(parse("sys format_disk"), Some(Err(_))));
        assert!(matches!(parse("sys open_folder \"C:\\Windows\""), Some(Err(_))));
        assert_eq!(
            parse("sys open_folder \"Dialog Bits Nov 2026\""),
            Some(Ok(Sys::OpenNamed("Dialog Bits Nov 2026".into())))
        );
        assert_eq!(parse("sys open_file \"invoice 0008\""), Some(Ok(Sys::OpenNamed("invoice 0008".into()))));
        assert_eq!(parse("sys open_folder \"Downloads\""), Some(Ok(Sys::OpenFolder(Folder::Downloads))));
        assert!(matches!(parse("sys open_file \"..\\secret.pdf\""), Some(Err(_))), "never a path");
        assert_eq!(parse("click 1 2"), None);
        assert_eq!(parse("open \"notepad\""), None);
    }

    #[test]
    fn shortcuts_the_background_cannot_press_become_actions() {
        assert_eq!(parse("press win+d"), Some(Ok(Sys::ShowDesktop)));
        assert_eq!(parse("press win+m"), Some(Ok(Sys::ShowDesktop)));
        assert_eq!(parse("press win+shift+m"), Some(Ok(Sys::RestoreWindows)));
        assert_eq!(parse("press lwin"), Some(Ok(Sys::StartMenu)));
        assert_eq!(parse("press win+i"), Some(Ok(Sys::Settings("ms-settings:"))));
        assert_eq!(parse("press ctrl+s"), None);
        assert_eq!(parse("press win+r"), None, "Run stays refused (the gate asks)");
        assert_eq!(parse("press enter"), None);
    }

    #[test]
    fn only_listed_folders_and_settings_pages_open() {
        assert_eq!(
            parse("open \"shell:RecycleBinFolder\""),
            Some(Ok(Sys::OpenFolder(Folder::RecycleBin)))
        );
        assert_eq!(parse("open \"shell:Downloads\""), Some(Ok(Sys::OpenFolder(Folder::Downloads))));
        assert!(matches!(parse("open \"shell:startup\""), Some(Err(_))));
        assert!(matches!(parse("open \"shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\""), Some(Err(_))));
        assert_eq!(parse("open \"ms-settings:sound\""), Some(Ok(Sys::Settings("ms-settings:sound"))));
        assert!(matches!(parse("open \"ms-settings:recovery\""), Some(Err(_))));
        for f in Folder::ALL {
            assert!(f.shell_arg().starts_with("shell:"));
            assert!(!f.shell_arg().contains(' '));
        }
        for (_, uri) in SETTINGS {
            assert!(uri.starts_with("ms-settings:"));
        }
    }

    #[test]
    fn windows_match_by_title_or_program() {
        assert_eq!(name_score("calculator", "calculator", "calculatorapp"), 3);
        assert_eq!(name_score("outlook", "inbox - alex - outlook", "olk"), 1);
        assert_eq!(name_score("outlook", "inbox", "outlook"), 3);
        assert_eq!(name_score("excel", "book1 - excel", "excel"), 3);
        assert_eq!(name_score("word", "notes - notepad", "notepad"), 0);
    }

    #[test]
    fn closing_never_asks_and_stops_at_the_apps_own_prompt() {
        assert!(empty_question(3, 2_500_000).contains("3 items (2.5 MB)"));
        assert_eq!(parse("press alt+f4"), Some(Ok(Sys::Close(None))));
        let gone = AfterClose::default();
        assert_eq!(close_seen(&gone), CloseSeen::Closed, "window gone: closed");
        // Still there, nothing new yet: keep watching.
        let open = AfterClose { target_alive: true, target_enabled: true, ..Default::default() };
        assert_eq!(close_seen(&open), CloseSeen::StillOpen);
        // Classic Notepad / WordPad: a #32770 owned by the window.
        let mut a = open.clone();
        a.new_windows.push(NewWindow { class: "#32770".into(), owned_by_target: true, buttons: vec![] });
        assert_eq!(close_seen(&a), CloseSeen::AppAsks);
        // Office: NUIDialog with Save / Don't Save / Cancel.
        let mut a = open.clone();
        a.new_windows.push(NewWindow {
            class: "NUIDialog".into(),
            owned_by_target: true,
            buttons: vec!["Save".into(), "Don\u{2019}t Save".into(), "Cancel".into()],
        });
        assert_eq!(close_seen(&a), CloseSeen::AppAsks);
        // Windows 11 Notepad: an in-window prompt read through UIA.
        let mut a = open.clone();
        a.buttons = vec!["Save".into(), "Don't save".into(), "Cancel".into()];
        assert_eq!(close_seen(&a), CloseSeen::AppAsks);
        // An unknown class owned by the window that disabled it: a modal question.
        let mut a = open.clone();
        a.target_enabled = false;
        a.new_windows.push(NewWindow { class: "SomeDialog".into(), owned_by_target: true, buttons: vec![] });
        assert_eq!(close_seen(&a), CloseSeen::AppAsks);
        // A window of the same app the user opened, not owned, no prompt: ignored.
        let mut a = open.clone();
        a.new_windows.push(NewWindow { class: "CabinetWClass".into(), owned_by_target: false, buttons: vec![] });
        assert_eq!(close_seen(&a), CloseSeen::StillOpen);
        // Save + Cancel alone (a Save As dialog, a toolbar) is not a save prompt.
        let mut a = open.clone();
        a.buttons = vec!["Save".into(), "Cancel".into()];
        assert_eq!(close_seen(&a), CloseSeen::StillOpen);
        // Gone wins over everything.
        let a = AfterClose { buttons: vec!["Don't Save".into()], ..Default::default() };
        assert_eq!(close_seen(&a), CloseSeen::Closed);
    }

    #[test]
    fn save_prompt_answers_are_recognised() {
        for n in ["&Don't Save", "Don\u{2019}t save", "Do&n't Save", "Discard", "Discard changes", "Don't Save (Alt+N)", "Close without saving"] {
            assert!(is_discard_answer(n), "{n}");
            assert!(is_save_answer(n), "{n}");
        }
        for n in ["&Save", "Save", "Cancel", "Save changes"] {
            assert!(!is_discard_answer(n), "{n}");
            assert!(is_save_answer(n), "{n}");
        }
        for n in ["Save as", "Close", "Saved", "Discord", "Open"] {
            assert!(!is_save_answer(n), "{n}");
        }
        assert_eq!(asks_to_save("Notepad"), "Notepad asks to save changes \u{2014} your choice");
        assert_eq!(app_name("C:\\Windows\\notepad.exe", "x"), "Notepad");
        assert_eq!(app_name("C:\\Office\\WINWORD.EXE", "x"), "Word");
        assert_eq!(app_name("C:\\apps\\foo.exe", "x"), "Foo");
        assert_eq!(app_name("", "Doc - Mystery App"), "Mystery App");
    }

    #[test]
    fn ctrl_shortcuts_map_to_commands() {
        let k = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        assert_eq!(Chord::from_keys(&k("control", "s")), Some(Chord::Save));
        assert_eq!(Chord::from_keys(&k("ctrl", "c")), Some(Chord::Copy));
        assert_eq!(Chord::from_keys(&k("alt", "f4")), None);
        assert_eq!(Chord::from_keys(&k("control", "w")), None);
        assert_eq!(command_name("&Save\tCtrl+S"), "save");
        assert_eq!(command_name("Print..."), "print");
        assert_eq!(command_name("Find (Ctrl+F)"), "find");
    }
}

#[cfg(windows)]
pub mod win {
    //! The Win32 side of the system actions. Nothing here moves the mouse or
    //! sends a key.
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{IShellDispatch, SHQUERYRBINFO, SHQueryRecycleBinW, Shell, ShellExecuteW};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, PostMessageW, SMTO_ABORTIFHUNG, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL,
        SendMessageTimeoutW, ShowWindowAsync, WM_CLOSE, WM_COMMAND, WM_SYSCOMMAND,
    };
    use windows::core::{PCWSTR, w};

    use super::{AppCmd, Chord, Folder};

    /// Run `f` on a short-lived single-threaded COM apartment (the shell's
    /// objects want one; the task thread is multi-threaded).
    pub fn sta<T: Send>(f: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|s| {
            s.spawn(|| {
                // SAFETY: COM for this new thread only, undone below.
                let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                let out = f();
                if hr.is_ok() {
                    // SAFETY: pairs with the successful init above.
                    unsafe { CoUninitialize() };
                }
                out
            })
            .join()
            .expect("sta thread")
        })
    }

    fn tray() -> Option<HWND> {
        // SAFETY: a plain lookup.
        unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.ok()
    }

    fn shell_dispatch(f: impl Fn(&IShellDispatch) -> windows::core::Result<()> + Send + Sync) -> Result<(), String> {
        sta(|| {
            // SAFETY: an in-process shell object on this STA thread.
            let shell: IShellDispatch =
                unsafe { CoCreateInstance(&Shell, None, CLSCTX_INPROC_SERVER) }.map_err(|e| format!("Shell.Application: {e}"))?;
            f(&shell).map_err(|e| e.to_string())
        })
    }

    /// The taskbar's own commands (the same ones its menu sends).
    fn tray_command(id: usize) -> Result<(), String> {
        let t = tray().ok_or("no taskbar")?;
        // SAFETY: a message to the shell's taskbar, answered or timed out.
        unsafe {
            let mut r = 0usize;
            SendMessageTimeoutW(t, WM_COMMAND, WPARAM(id), LPARAM(0), SMTO_ABORTIFHUNG, 2000, Some(&mut r));
        }
        Ok(())
    }

    pub fn show_desktop() -> Result<String, String> {
        // SAFETY: Shell.Application's own method.
        match shell_dispatch(|s| unsafe { s.MinimizeAll() }) {
            Ok(()) => Ok("ok (Shell.Application MinimizeAll)".into()),
            Err(e) => tray_command(419).map(|_| format!("ok (taskbar minimize-all; COM said {e})")),
        }
    }

    pub fn restore_windows() -> Result<String, String> {
        // SAFETY: Shell.Application's own method.
        match shell_dispatch(|s| unsafe { s.UndoMinimizeALL() }) {
            Ok(()) => Ok("ok (Shell.Application UndoMinimizeALL)".into()),
            Err(e) => tray_command(416).map(|_| format!("ok (taskbar undo minimize-all; COM said {e})")),
        }
    }

    fn shell_exec(file: PCWSTR, params: PCWSTR) -> Result<(), String> {
        // SAFETY: fixed wide strings from this module's tables.
        let r = unsafe { ShellExecuteW(None, w!("open"), file, params, PCWSTR::null(), SW_SHOWNORMAL) };
        if r.0 as isize > 32 {
            Ok(())
        } else {
            Err(format!("Windows could not open it (code {})", r.0 as isize))
        }
    }

    pub fn open_folder(f: Folder) -> Result<String, String> {
        let arg = windows::core::HSTRING::from(f.shell_arg());
        shell_exec(w!("explorer.exe"), PCWSTR(arg.as_ptr())).map(|_| format!("ok (opened {})", f.name()))
    }

    pub fn settings(uri: &'static str) -> Result<String, String> {
        let u = windows::core::HSTRING::from(uri);
        shell_exec(PCWSTR(u.as_ptr()), PCWSTR::null()).map(|_| format!("ok (opened {uri})"))
    }

    /// Items and bytes in the Recycle Bin (all drives).
    pub fn recycle_info() -> Option<(i64, i64)> {
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: a sized out struct; null root = every drive.
        unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok()?;
        Some((info.i64NumItems, info.i64Size))
    }

    /// Empty the Recycle Bin. Only after the user clicked Yes on the pill
    /// (the caller's verdict always asks). Never from a test.
    pub fn empty_recycle_bin() -> Result<String, String> {
        if cfg!(test) || std::env::var_os("UPDRAFT_NO_DELETE").is_some() {
            return Err("not run: emptying the Recycle Bin is switched off here (test)".into());
        }
        use windows::Win32::UI::Shell::{SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW};
        // SAFETY: the documented call; null root = every drive.
        unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) }
            .map(|_| "ok (Recycle Bin emptied)".to_string())
            .map_err(|e| format!("Windows did not empty it: {e}"))
    }

    pub fn app_command(c: AppCmd) -> Result<String, String> {
        let t = tray().ok_or("no taskbar")?;
        // SAFETY: WM_APPCOMMAND to the shell, which handles sound and media keys.
        unsafe {
            let mut r = 0usize;
            SendMessageTimeoutW(
                t,
                0x0319, // WM_APPCOMMAND
                WPARAM(t.0 as usize),
                LPARAM((c.code() as isize) << 16),
                SMTO_ABORTIFHUNG,
                1000,
                Some(&mut r),
            );
        }
        Ok("ok (media key sent to Windows)".into())
    }

    pub fn start_menu() -> Result<String, String> {
        let t = tray().ok_or("no taskbar")?;
        // SAFETY: SC_TASKLIST to the taskbar opens Start.
        unsafe { PostMessageW(Some(t), WM_SYSCOMMAND, WPARAM(0xF130), LPARAM(0)) }.map_err(|e| e.to_string())?;
        Ok("ok (Start opened)".into())
    }

    pub fn close(hwnd: isize) -> Result<String, String> {
        // SAFETY: the window's own close request (it may still ask to save).
        unsafe { PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .map(|_| "ok (asked the window to close)".to_string())
            .map_err(|e| e.to_string())
    }

    /// One visible window of an app (the close watch).
    #[derive(Debug, Clone)]
    pub struct AppWin {
        pub hwnd: isize,
        pub owner: isize,
        pub class: String,
    }

    /// The app's visible, uncloaked top-level windows (a Store app's frame
    /// counts as the app's own).
    pub fn pid_windows(pid: u32) -> Vec<AppWin> {
        use freefall_windows::win::probe;
        use windows::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow};
        probe::raw_windows()
            .into_iter()
            .filter(|w| w.visible && !w.cloaked)
            .filter(|w| {
                let (p, _) = probe::owner_of(probe::hwnd(w.hwnd));
                (if p == 0 { w.pid } else { p }) == pid
            })
            .map(|w| AppWin {
                hwnd: w.hwnd,
                // SAFETY: a plain query; a stale handle yields an error.
                owner: unsafe { GetWindow(probe::hwnd(w.hwnd), GW_OWNER) }
                    .map(|o| o.0 as isize)
                    .unwrap_or(0),
                class: w.class,
            })
            .collect()
    }

    /// Whether a window takes input (a modal dialog disables its owner).
    pub fn enabled(hwnd: isize) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        // SAFETY: a plain query.
        unsafe { IsWindowEnabled(HWND(hwnd as *mut c_void)) }.as_bool()
    }

    /// The text of the classic Button children of a dialog (read only).
    pub fn child_buttons(hwnd: isize) -> Vec<String> {
        use windows::Win32::Foundation::LPARAM as LP;
        use windows::core::BOOL;
        use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetWindowTextW};
        unsafe extern "system" fn each(h: HWND, lp: LP) -> BOOL {
            // SAFETY: lp is the Vec passed below, alive for the whole enumeration.
            let out = unsafe { &mut *(lp.0 as *mut Vec<String>) };
            if freefall_windows::win::probe::class_name(h) == "Button" {
                let mut buf = [0u16; 128];
                // SAFETY: a plain read into a local buffer.
                let n = unsafe { GetWindowTextW(h, &mut buf) };
                if n > 0 {
                    out.push(String::from_utf16_lossy(&buf[..n as usize]));
                }
            }
            BOOL(1)
        }
        let mut out: Vec<String> = Vec::new();
        // SAFETY: enumerates the dialog's children with a callback that only reads.
        unsafe {
            let _ = EnumChildWindows(
                Some(HWND(hwnd as *mut c_void)),
                Some(each),
                LP(&mut out as *mut Vec<String> as isize),
            );
        }
        out
    }

    pub fn show(hwnd: isize, how: &str) -> Result<String, String> {
        let cmd = match how {
            "minimize" => SW_MINIMIZE,
            "maximize" => SW_MAXIMIZE,
            _ => SW_RESTORE,
        };
        // SAFETY: an async show request to another app's window.
        let _ = unsafe { ShowWindowAsync(HWND(hwnd as *mut c_void), cmd) };
        Ok(format!("ok ({how}d)"))
    }

    /// Copy, cut, paste, undo and select-all as messages to the focused
    /// classic edit control of the target's thread (no keyboard).
    pub fn edit_command(target: isize, chord: Chord) -> Option<String> {
        use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId};
        let msg = match chord {
            Chord::Copy => 0x0301,      // WM_COPY
            Chord::Cut => 0x0300,       // WM_CUT
            Chord::Paste => 0x0302,     // WM_PASTE
            Chord::Undo => 0x0304,      // WM_UNDO
            Chord::SelectAll => 0x00B1, // EM_SETSEL
            _ => return None,
        };
        // SAFETY: plain queries and one message to the focused child.
        unsafe {
            let tid = GetWindowThreadProcessId(HWND(target as *mut c_void), None);
            let mut gi = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(tid, &mut gi).ok()?;
            let f = gi.hwndFocus;
            if f.is_invalid() {
                return None;
            }
            let class = freefall_windows::win::probe::class_name(f).to_lowercase();
            if !(class.contains("edit") || class.contains("richedit")) {
                return None;
            }
            let (wp, lp) = if msg == 0x00B1 { (WPARAM(0), LPARAM(-1)) } else { (WPARAM(0), LPARAM(0)) };
            let mut r = 0usize;
            SendMessageTimeoutW(f, msg, wp, lp, SMTO_ABORTIFHUNG, 1000, Some(&mut r));
            Some(format!("ok (sent to the {class} control; no keyboard)"))
        }
    }
}
