//! The desktop's icons, without the user's mouse (real-use fixes, 21 Dec
//! 2026). freefall-windows leaves the shell's windows out of its UIA table,
//! so the desktop gets its own reader here:
//!
//! 1. UI Automation (the native client) on the FolderView list: names and
//!    places.
//! 2. When UIA lists no items (measured on this PC: the FolderView pane has
//!    31 items by LVM_GETITEMCOUNT but UIA shows none), the shell's own
//!    view: ShellWindows → the desktop's IShellBrowser → IFolderView gives
//!    each item's name and place.
//!
//! Icons open by their parsing name through ShellExecute (what a
//! double-click runs) and are selected with IFolderView::SelectItem.
//!
//! LegacyIAccessible DoDefaultAction is not used on list items: the oleacc
//! list-view proxy may click with the real mouse.

/// One desktop icon on the screen (physical pixels).
#[derive(Debug, Clone, PartialEq)]
pub struct Icon {
    pub name: String,
    pub rect: [f64; 4],
}

/// The best icon for a spoken name (exact, then starts with, then contains).
pub fn pick<'a>(icons: &'a [Icon], name: &str) -> Option<&'a Icon> {
    let want = name.trim().to_lowercase();
    let want = want.trim_end_matches(" icon");
    let score = |i: &Icon| {
        let n = i.name.to_lowercase();
        if n == want {
            3
        } else if n.starts_with(want) {
            2
        } else if n.contains(want) {
            1
        } else {
            0
        }
    };
    icons.iter().filter(|i| score(i) > 0).max_by_key(|i| score(i))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_picked_by_name() {
        let icons = vec![
            Icon {
                name: "Recycle Bin".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
            },
            Icon {
                name: "Finance Dashboard".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
            },
        ];
        assert_eq!(pick(&icons, "recycle bin").unwrap().name, "Recycle Bin");
        assert_eq!(pick(&icons, "Recycle Bin icon").unwrap().name, "Recycle Bin");
        assert_eq!(pick(&icons, "finance").unwrap().name, "Finance Dashboard");
        assert!(pick(&icons, "Outlook").is_none());
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IServiceProvider,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, TreeScope_Children,
    };
    use windows::Win32::UI::Shell::{
        IFolderView, IShellBrowser, IShellWindows, ILFree, SHGetNameFromIDList, SID_STopLevelBrowser,
        SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY, SVGIO_ALLVIEW, SVSI_DESELECTOTHERS,
        SVSI_ENSUREVISIBLE, SVSI_FOCUSED, SVSI_SELECT, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::core::Interface;

    use super::Icon;
    use crate::system::win::sta;

    fn list() -> Option<HWND> {
        crate::winsys::desktop_list().map(|h| HWND(h as *mut c_void))
    }

    /// UIA's view of the icons (empty when the provider lists none).
    fn uia_icons() -> Vec<Icon> {
        let Some(lv) = list() else { return Vec::new() };
        // SAFETY: UIA reads on this STA thread.
        unsafe {
            let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
                return Vec::new();
            };
            let Ok(root) = uia.ElementFromHandle(lv) else { return Vec::new() };
            let Ok(cond) = uia.CreateTrueCondition() else { return Vec::new() };
            let Ok(all) = root.FindAll(TreeScope_Children, &cond) else { return Vec::new() };
            let n = all.Length().unwrap_or(0);
            let mut out = Vec::new();
            for i in 0..n {
                let Ok(e) = all.GetElement(i) else { continue };
                let name = e.CurrentName().map(|s| s.to_string()).unwrap_or_default();
                let r = e.CurrentBoundingRectangle().unwrap_or_default();
                if name.is_empty() || r.right <= r.left {
                    continue;
                }
                out.push(Icon {
                    name,
                    rect: [r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64],
                });
            }
            out
        }
    }

    /// The desktop's folder view (the shell's own, not a copy).
    fn folder_view() -> Result<IFolderView, String> {
        // SAFETY: shell COM calls on this STA thread; every result is checked.
        unsafe {
            let sw: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).map_err(|e| format!("ShellWindows: {e}"))?;
            let mut loc = VARIANT::default();
            (*loc.Anonymous.Anonymous).vt = VT_I4;
            (*loc.Anonymous.Anonymous).Anonymous.lVal = 0; // CSIDL_DESKTOP
            let empty = VARIANT::default();
            let mut hwnd = 0i32;
            let disp = sw
                .FindWindowSW(&loc, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)
                .map_err(|e| format!("desktop window: {e}"))?;
            let sp: IServiceProvider = disp.cast().map_err(|e| format!("service provider: {e}"))?;
            let sb: IShellBrowser = sp
                .QueryService(&SID_STopLevelBrowser)
                .map_err(|e| format!("shell browser: {e}"))?;
            let sv = sb.QueryActiveShellView().map_err(|e| format!("shell view: {e}"))?;
            sv.cast::<IFolderView>().map_err(|e| format!("folder view: {e}"))
        }
    }

    /// Each item: (index, name, parsing name, screen rect).
    /// (index, name, parsing name, screen rect)
    type Item = (i32, String, String, [f64; 4]);

    fn shell_items() -> Result<Vec<Item>, String> {
        let fv = folder_view()?;
        let lv = list();
        // SAFETY: as in folder_view; every PIDL and string is freed here.
        unsafe {
            let n = fv.ItemCount(SVGIO_ALLVIEW).map_err(|e| e.to_string())?;
            let mut spacing = POINT { x: 75, y: 75 };
            let _ = fv.GetSpacing(&mut spacing);
            let mut out = Vec::new();
            for i in 0..n {
                let Ok(pidl) = fv.Item(i) else { continue };
                let name = SHGetNameFromIDList(pidl, SIGDN_NORMALDISPLAY)
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as *const c_void));
                        s
                    })
                    .unwrap_or_default();
                let parse = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING)
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as *const c_void));
                        s
                    })
                    .unwrap_or_default();
                let mut pt = fv.GetItemPosition(pidl).unwrap_or_default();
                ILFree(Some(pidl));
                if let Some(lv) = lv {
                    let _ = ClientToScreen(lv, &mut pt);
                }
                if !name.is_empty() {
                    out.push((i, name, parse, [pt.x as f64, pt.y as f64, spacing.x as f64, spacing.y as f64]));
                }
            }
            Ok(out)
        }
    }

    /// The icons and where they are: UIA first, else the shell's view.
    pub fn icons() -> Result<(Vec<Icon>, &'static str), String> {
        sta(|| {
            let u = uia_icons();
            if !u.is_empty() {
                return Ok((u, "uia"));
            }
            let items = shell_items()?;
            Ok((
                items.into_iter().map(|(_, name, _, rect)| Icon { name, rect }).collect(),
                "shell view",
            ))
        })
    }

    /// The parsing name ShellExecute opens for an icon (a path, or a
    /// "::{GUID}" virtual folder such as the Recycle Bin).
    pub fn target_of(name: &str) -> Result<String, String> {
        let name = name.to_string();
        sta(move || {
            let items = shell_items()?;
            let icons: Vec<Icon> = items
                .iter()
                .map(|(_, n, _, r)| Icon { name: n.clone(), rect: *r })
                .collect();
            let hit = super::pick(&icons, &name).ok_or_else(|| format!("no desktop icon named {name:?}"))?;
            items
                .iter()
                .find(|(_, n, _, _)| *n == hit.name)
                .map(|(_, _, p, _)| p.clone())
                .filter(|p| !p.is_empty())
                .ok_or_else(|| format!("{:?} cannot be opened from here", hit.name))
        })
    }

    /// Open a desktop icon (what a double-click does): the shell opens its
    /// parsing name. Never the real mouse. (UIA Invoke on the list items was
    /// tried first in the first build; on this PC it never succeeded, and it
    /// is the one path that could click for real, so it is gone.)
    pub fn open(name: &str) -> Result<String, String> {
        let target = target_of(name)?;
        let (file, params) = if target.starts_with("::") {
            ("explorer.exe".to_string(), format!("shell:{target}"))
        } else {
            (target.clone(), String::new())
        };
        let f = windows::core::HSTRING::from(file.as_str());
        let p = windows::core::HSTRING::from(params.as_str());
        // SAFETY: wide strings that live for the call.
        let r = unsafe {
            windows::Win32::UI::Shell::ShellExecuteW(
                None,
                windows::core::w!("open"),
                windows::core::PCWSTR(f.as_ptr()),
                if params.is_empty() {
                    windows::core::PCWSTR::null()
                } else {
                    windows::core::PCWSTR(p.as_ptr())
                },
                windows::core::PCWSTR::null(),
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        };
        if r.0 as isize > 32 {
            Ok("ok (opened the desktop icon through the shell; the mouse did not move)".into())
        } else {
            Err(format!("Windows could not open it (code {})", r.0 as isize))
        }
    }

    /// Select an icon on the desktop (as a single click does).
    pub fn select(name: &str) -> Result<String, String> {
        let name = name.to_string();
        sta(move || {
            let items = shell_items()?;
            let icons: Vec<Icon> = items
                .iter()
                .map(|(_, n, _, r)| Icon { name: n.clone(), rect: *r })
                .collect();
            let hit = super::pick(&icons, &name).ok_or_else(|| format!("no desktop icon named {name:?}"))?;
            let i = items.iter().find(|(_, n, _, _)| *n == hit.name).map(|(i, ..)| *i).unwrap_or(-1);
            let fv = folder_view()?;
            let flags = (SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0 | SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0) as u32;
            // SAFETY: the shell's own selection call.
            unsafe { fv.SelectItem(i, flags) }.map_err(|e| e.to_string())?;
            Ok(format!("ok (selected {:?} on the desktop)", hit.name))
        })
    }
}
