//! Acting with Updraft's own pointer: the user's mouse and keyboard are never
//! touched (unless they allow it in the tray: config `use_my_mouse`).
//!
//! Order for a line that acts (Drive mode):
//!
//! 1. `#N` element lines and a plain left click on an element of the UIA
//!    table: UI Automation patterns (Invoke, Toggle, SelectionItem,
//!    ExpandCollapse, Value.SetValue, SetFocus, LegacyIAccessible
//!    DoDefaultAction) through `WinAx::act`.
//! 2. Everything else: window messages posted to the target window (WM_CHAR
//!    one character at a time with a short pause; WM_KEYDOWN/UP for keys;
//!    WM_LBUTTONDOWN/UP at client coordinates on the deepest child window
//!    under the point; WM_MOUSEWHEEL).
//! 3. What neither can do fails with a plain reason (the warning pill says
//!    "Can't do this one in the background" and Claude reads why and tries
//!    another way: an element, the keyboard, a menu). Shortcuts with
//!    modifiers (ctrl+s) need the real keyboard state, and windows that
//!    ignore posted clicks (UWP and WinUI hosts) need the real pointer: both
//!    only with `use_my_mouse`, which borrows the pointer while the user
//!    leaves the mouse alone and puts it back straight after.
//!
//! Everything here is pure (the Win32 calls stay in `task.rs`), so it is tested.

use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::protocol::AxElement;

/// The pause between posted characters (apps read them one message at a time).
pub const CHAR_PAUSE_MS: u64 = 15;
/// The user counts as quiet when no input of theirs came for this long.
pub const QUIET_MS: u64 = 1000;
/// How long to wait for the user to be quiet before giving up on the pointer.
pub const QUIET_WAIT_MS: u64 = 3000;

/// What the warning pill and Claude read when a line cannot run this way.
pub const CANT_SHOW: &str = "Can\u{2019}t do this one in the background";
pub const CANT_CHORD: &str = "can't do this one in the background: shortcuts with ctrl, alt, shift or win need the real keyboard, \
     which Updraft does not use; use a menu, a button (#N) or plain keys instead";
pub const CANT_FOCUS: &str = "can't do this one in the background: focusing this element would take the foreground from \
     the user; press a button (#N), or type into a field with type #N";
pub const CANT_COVERED: &str = "can't do this one in the background: another window covers that point; \
     use an element (#N) instead";
pub const CANT_MOUSE: &str = "can't do this one in the background: this window ignores clicks Updraft can send without \
     your mouse; use an element (#N) or the keyboard instead";

/// Window classes that ignore posted mouse messages (their input comes
/// through their own input sites): a posted click there would silently do
/// nothing, so it is refused with a reason instead.
pub fn ignores_posted(class: &str) -> bool {
    const HOSTS: [&str; 5] = [
        "Windows.UI.Core.CoreWindow",
        "ApplicationFrameInputSinkWindow",
        "Windows.UI.Input.InputSite.WindowClass",
        "Microsoft.UI.Content.DesktopChildSiteBridge",
        "InputNonClientPointerSource",
    ];
    HOSTS.iter().any(|h| h.eq_ignore_ascii_case(class))
}

/// The names `freefall_windows::background` refuses to post.
const MODIFIERS: [&str; 12] = [
    "cmd",
    "win",
    "rightcmd",
    "shift",
    "rightshift",
    "control",
    "ctrl",
    "rightcontrol",
    "option",
    "alt",
    "rightoption",
    "fn",
];

fn is_modifier(key: &str) -> bool {
    MODIFIERS.iter().any(|m| m.eq_ignore_ascii_case(key))
}

/// What a planned line needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Typing and plain keys: posted messages.
    Keys,
    /// A shortcut with a modifier: the real keyboard (the mouse stays still).
    Chord,
    /// The mouse at a point: posted messages or the borrowed pointer.
    Mouse { x: f64, y: f64 },
    Nothing,
}

pub fn kind(events: &[PlannedEvent]) -> Kind {
    let mut keys = false;
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => return Kind::Mouse { x: *x, y: *y },
            PlannedEvent::MouseDown { .. } | PlannedEvent::MouseUp { .. } | PlannedEvent::Scroll { .. } => {
                // A press without a move happens at the pointer: only the real one.
                return Kind::Mouse { x: f64::NAN, y: f64::NAN };
            }
            PlannedEvent::KeyDown { key } if is_modifier(key) => return Kind::Chord,
            PlannedEvent::KeyDown { .. } | PlannedEvent::KeyUp { .. } | PlannedEvent::Unicode { .. } => keys = true,
            _ => {}
        }
    }
    if keys { Kind::Keys } else { Kind::Nothing }
}

/// Posted typing, one message batch per character (pauses go between).
pub fn one_by_one(events: &[PlannedEvent]) -> Vec<Vec<PlannedEvent>> {
    let mut out: Vec<Vec<PlannedEvent>> = Vec::new();
    let mut keys: Vec<PlannedEvent> = Vec::new();
    for e in events {
        match e {
            PlannedEvent::Unicode { text } => {
                if !keys.is_empty() {
                    out.push(std::mem::take(&mut keys));
                }
                for c in text.chars() {
                    out.push(vec![PlannedEvent::Unicode { text: c.to_string() }]);
                }
            }
            PlannedEvent::KeyUp { .. } => {
                keys.push(e.clone());
                out.push(std::mem::take(&mut keys));
            }
            other => keys.push(other.clone()),
        }
    }
    if !keys.is_empty() {
        out.push(keys);
    }
    out
}

/// Roles a click means "press" for (UIA patterns do it without the pointer).
const PRESSABLE: [&str; 10] = [
    "button", "checkbox", "radio", "tab", "menuitem", "row", "link", "field", "combobox", "cell",
];

/// The smallest pressable element of the table under the frame point, if
/// enabled (a click on it is the same as `press #N`).
pub fn element_at(table: &[AxElement], fx: i64, fy: i64) -> Option<&AxElement> {
    table
        .iter()
        .filter(|e| PRESSABLE.contains(&e.role.as_str()) && e.enabled != Some(false))
        .filter(|e| fx >= e.x && fy >= e.y && fx < e.x + e.w && fy < e.y + e.h && e.w > 0 && e.h > 0)
        .min_by_key(|e| e.w * e.h)
}

/// Whether the user has been quiet: `samples` are (ms since start, user
/// input count) readings; quiet when the count has not changed for
/// `QUIET_MS` up to the last reading. A lost hook (u64::MAX) is never quiet.
pub fn quiet(samples: &[(u64, u64)]) -> bool {
    let Some(&(t_last, n_last)) = samples.last() else {
        return false;
    };
    if n_last == u64::MAX {
        return false;
    }
    let since = samples
        .iter()
        .rev()
        .take_while(|(_, n)| *n == n_last)
        .last()
        .map_or(t_last, |(t, _)| *t);
    t_last.saturating_sub(since) >= QUIET_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::lines::Button;

    fn el(role: &str, x: i64, y: i64, w: i64, h: i64) -> AxElement {
        serde_json::from_value(serde_json::json!({"role": role, "x": x, "y": y, "w": w, "h": h})).unwrap()
    }

    #[test]
    fn modern_input_hosts_refuse_posted_clicks() {
        assert!(ignores_posted("Windows.UI.Core.CoreWindow"));
        assert!(ignores_posted("Windows.UI.Input.InputSite.WindowClass"));
        for c in ["Button", "Edit", "_WwG", "Chrome_RenderWidgetHostHWND", "NetUIHWND"] {
            assert!(!ignores_posted(c), "{c}");
        }
    }

    #[test]
    fn lines_sort_into_keys_chords_and_mouse() {
        let click = [
            PlannedEvent::MouseMove { x: 10.0, y: 20.0 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
        ];
        assert_eq!(kind(&click), Kind::Mouse { x: 10.0, y: 20.0 });
        let typed = [PlannedEvent::Unicode { text: "12+30".into() }];
        assert_eq!(kind(&typed), Kind::Keys);
        let enter = [
            PlannedEvent::KeyDown { key: "return".into() },
            PlannedEvent::KeyUp { key: "return".into() },
        ];
        assert_eq!(kind(&enter), Kind::Keys);
        let save = [
            PlannedEvent::KeyDown { key: "ctrl".into() },
            PlannedEvent::KeyDown { key: "s".into() },
            PlannedEvent::KeyUp { key: "s".into() },
            PlannedEvent::KeyUp { key: "ctrl".into() },
        ];
        assert_eq!(kind(&save), Kind::Chord);
        assert_eq!(kind(&[]), Kind::Nothing);
    }

    #[test]
    fn typing_goes_one_character_at_a_time() {
        let ev = [
            PlannedEvent::Unicode { text: "ab".into() },
            PlannedEvent::KeyDown { key: "return".into() },
            PlannedEvent::KeyUp { key: "return".into() },
        ];
        let b = one_by_one(&ev);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0], vec![PlannedEvent::Unicode { text: "a".into() }]);
        assert_eq!(b[1], vec![PlannedEvent::Unicode { text: "b".into() }]);
        assert_eq!(b[2].len(), 2);
    }

    #[test]
    fn a_click_on_a_button_finds_the_smallest_pressable_element() {
        let table = vec![
            el("group", 0, 0, 500, 500),
            el("button", 10, 10, 100, 40),
            el("button", 20, 15, 30, 20),
            el("text", 20, 15, 5, 5),
        ];
        let e = element_at(&table, 25, 20).unwrap();
        assert_eq!((e.x, e.w), (20, 30));
        assert!(element_at(&table, 300, 300).is_none(), "a group is not pressed");
        let mut off = el("button", 0, 0, 50, 50);
        off.enabled = Some(false);
        assert!(element_at(&[off], 10, 10).is_none(), "a disabled button is not pressed");
    }

    #[test]
    fn the_pointer_is_borrowed_only_after_a_quiet_spell() {
        assert!(!quiet(&[]));
        assert!(quiet(&[(0, 5), (1000, 5)]));
        assert!(!quiet(&[(0, 5), (300, 6), (1000, 6)]));
        assert!(quiet(&[(0, 5), (300, 6), (1300, 6)]));
        assert!(!quiet(&[(0, u64::MAX), (1400, u64::MAX)]));
    }
}
