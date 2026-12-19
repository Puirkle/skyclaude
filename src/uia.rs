//! Windows UI Automation: named controls with their positions, the focused field, windows.
//!
//! COM calls run on one worker thread; callers wait with a timeout, so a hung app can never
//! freeze the agent.

use anyhow::{anyhow, Result};
use std::sync::mpsc::{channel, Sender};
use std::sync::OnceLock;
use std::time::Duration;
use windows::core::BSTR;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug)]
pub struct Element {
    pub name: String,
    pub kind: &'static str,
    /// Screen rectangle (virtual desktop pixels).
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub enabled: bool,
}

impl Element {
    pub fn center(&self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub foreground: bool,
}

type Job = Box<dyn FnOnce(&IUIAutomation) + Send>;

fn worker() -> &'static Sender<Job> {
    static TX: OnceLock<Sender<Job>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        std::thread::Builder::new()
            .name("skyclaude-uia".into())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let uia: IUIAutomation =
                    match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                        Ok(u) => u,
                        Err(e) => {
                            eprintln!("skyclaude: UI Automation unavailable: {e}");
                            // Drain jobs so callers time out quickly instead of hanging.
                            for _ in rx {}
                            return;
                        }
                    };
                for job in rx {
                    job(&uia);
                }
            })
            .expect("spawn uia thread");
        tx
    })
}

fn run<T: Send + 'static>(
    timeout: Duration,
    f: impl FnOnce(&IUIAutomation) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (tx, rx) = channel();
    worker()
        .send(Box::new(move |uia| {
            let _ = tx.send(f(uia));
        }))
        .map_err(|_| anyhow!("UI Automation worker stopped"))?;
    rx.recv_timeout(timeout)
        .map_err(|_| anyhow!("UI Automation did not answer in {:?}", timeout))?
}

/// Is keyboard focus in a password box? `None` when it cannot be told.
pub fn focused_is_password() -> Option<bool> {
    run(Duration::from_millis(400), |uia| unsafe {
        let el = uia.GetFocusedElement()?;
        Ok(el.CurrentIsPassword()?.as_bool())
    })
    .ok()
}

/// Name and type of the focused control, e.g. `Edit "Search"`.
pub fn focused_summary() -> Option<String> {
    run(Duration::from_millis(400), |uia| unsafe {
        let el = uia.GetFocusedElement()?;
        let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
        let kind = kind_name(el.CurrentControlType()?.0).unwrap_or("Control");
        Ok(format!("{kind} \"{name}\""))
    })
    .ok()
}

fn kind_name(id: i32) -> Option<&'static str> {
    Some(match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Link",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50036 => "Table",
        _ => return None,
    })
}

/// Controls worth clicking or reading, in priority order.
fn interesting(kind: &str) -> Option<u8> {
    Some(match kind {
        "Button" | "SplitButton" | "MenuItem" | "Link" | "Edit" | "ComboBox" | "CheckBox"
        | "RadioButton" | "TabItem" | "ListItem" | "TreeItem" | "Slider" | "Spinner"
        | "DataItem" => 0,
        "Document" | "Text" | "Image" | "Group" | "Custom" => 1,
        _ => return None,
    })
}

/// Visible named controls of the foreground window (or the whole desktop when `all`).
pub fn elements(max: usize) -> Result<Vec<Element>> {
    run(Duration::from_millis(2500), move |uia| unsafe {
        let hwnd = GetForegroundWindow();
        let root = if hwnd.0.is_null() {
            uia.GetRootElement()?
        } else {
            uia.ElementFromHandle(hwnd)?
        };
        let cache = uia.CreateCacheRequest()?;
        for prop in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_IsEnabledPropertyId,
        ] {
            cache.AddProperty(prop)?;
        }
        let cond = uia.ControlViewCondition()?;
        let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?;
        let n = found.Length()?;
        let mut out: Vec<(u8, Element)> = Vec::new();
        for i in 0..n {
            let Ok(e) = found.GetElement(i) else { continue };
            let Ok(ct) = e.CachedControlType() else {
                continue;
            };
            let Some(kind) = kind_name(ct.0) else {
                continue;
            };
            let Some(prio) = interesting(kind) else {
                continue;
            };
            if e.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) {
                continue;
            }
            let name = e
                .CachedName()
                .map(|b: BSTR| b.to_string())
                .unwrap_or_default();
            let name = name.trim().to_string();
            if name.is_empty() && kind != "Edit" {
                continue;
            }
            if prio == 1 && name.chars().count() < 2 {
                continue;
            }
            let r: RECT = match e.CachedBoundingRectangle() {
                Ok(r) => r,
                Err(_) => continue,
            };
            if r.right - r.left < 3 || r.bottom - r.top < 3 {
                continue;
            }
            let enabled = e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
            out.push((
                prio,
                Element {
                    name,
                    kind,
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                    enabled,
                },
            ));
        }
        // Interactive controls first, then reading order.
        out.sort_by_key(|(p, e)| (*p, e.top / 8, e.left));
        Ok(out.into_iter().take(max).map(|(_, e)| e).collect())
    })
}

/// Visible top-level windows with titles.
pub fn windows() -> Vec<WindowInfo> {
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
        let list = &mut *(lp.0 as *mut Vec<HWND>);
        if IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER)
                .map(|h| h.0.is_null())
                .unwrap_or(true)
        {
            list.push(hwnd);
        }
        true.into()
    }
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut hwnds as *mut _ as isize));
    }
    let fg = unsafe { GetForegroundWindow() };
    hwnds
        .into_iter()
        .filter_map(|h| {
            let title = window_title(h);
            if title.trim().is_empty() || title == "Program Manager" {
                return None;
            }
            Some(WindowInfo {
                hwnd: h.0 as isize,
                title,
                foreground: h == fg,
            })
        })
        .collect()
}

pub fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn foreground_title() -> String {
    window_title(unsafe { GetForegroundWindow() })
}

/// Bring a window back to the front by handle (used to return focus after the overlay).
pub fn focus_hwnd(h: isize) -> bool {
    unsafe {
        let hwnd = HWND(h as *mut _);
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        let ok = SetForegroundWindow(hwnd).as_bool();
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        ok
    }
}

/// Bring the first window whose title contains `needle` (case-insensitive) to the front.
pub fn focus_window(needle: &str) -> Result<String> {
    let n = needle.to_lowercase();
    let w = windows()
        .into_iter()
        .find(|w| w.title.to_lowercase().contains(&n))
        .ok_or_else(|| anyhow!("no window title contains {needle:?}"))?;
    unsafe {
        let h = HWND(w.hwnd as *mut _);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        // Windows only lets the foreground app hand focus over; a tap of Alt unlocks it.
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        let ok = SetForegroundWindow(h).as_bool();
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        if !ok {
            return Err(anyhow!("Windows refused to focus {:?}", w.title));
        }
    }
    Ok(w.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_map() {
        assert_eq!(kind_name(50000), Some("Button"));
        assert_eq!(kind_name(50004), Some("Edit"));
        assert_eq!(kind_name(1), None);
        assert_eq!(interesting("Button"), Some(0));
        assert_eq!(interesting("Pane"), None);
    }

    #[test]
    fn window_list_runs() {
        // On any desktop session this returns without crashing; content depends on the PC.
        let _ = windows();
        let _ = foreground_title();
    }
}
