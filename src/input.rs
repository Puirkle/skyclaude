//! Mouse and keyboard through SendInput, with a global kill switch.
//!
//! Stop at any time: press the stop combo (default Ctrl+Alt+End) or throw the mouse into the
//! top-left corner of the screen. Every action checks the switch before it runs, and long
//! actions (drags, holds, waits) check it while they run.

use anyhow::{anyhow, bail, Result};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static KILL: AtomicBool = AtomicBool::new(false);

/// Tests that touch the global kill switch take this lock so they don't race.
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

static OVERLAY: AtomicIsize = AtomicIsize::new(0);

/// Register the overlay window, so the pointer never clicks it by accident.
pub fn set_overlay(hwnd: isize) {
    OVERLAY.store(hwnd, Ordering::SeqCst);
}

/// Claude cannot see the overlay (it is excluded from capture). If an action points at it,
/// hide it for a moment so the click reaches the app underneath.
fn avoid_overlay(x: i32, y: i32) {
    let h = OVERLAY.load(Ordering::SeqCst);
    if h == 0 {
        return;
    }
    unsafe {
        let hwnd = windows::Win32::Foundation::HWND(h as *mut _);
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let mut r = windows::Win32::Foundation::RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return;
        }
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            let _ = ShowWindow(hwnd, SW_HIDE);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(900));
                let hwnd = windows::Win32::Foundation::HWND(h as *mut _);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            });
        }
    }
}

pub fn kill() {
    KILL.store(true, Ordering::SeqCst);
}

pub fn reset_kill() {
    KILL.store(false, Ordering::SeqCst);
}

pub fn killed() -> bool {
    KILL.load(Ordering::SeqCst)
}

/// Sleep, but wake early (with an error) when the kill switch is thrown.
pub fn sleep_checked(d: Duration) -> Result<()> {
    let until = Instant::now() + d;
    loop {
        check()?;
        let now = Instant::now();
        if now >= until {
            return Ok(());
        }
        std::thread::sleep((until - now).min(Duration::from_millis(20)));
    }
}

/// Fails if the user stopped us, including the fail-safe corner.
pub fn check() -> Result<()> {
    if killed() {
        bail!("stopped by the user");
    }
    if let Some((x, y)) = cursor_pos() {
        let (vx, vy) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            )
        };
        if x <= vx && y <= vy {
            kill();
            bail!("stopped: the mouse was moved to the top-left corner (fail-safe)");
        }
    }
    Ok(())
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).ok().map(|_| (p.x, p.y)) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub vk: u16,
    pub extended: bool,
}

/// Parse an xdotool-style key name ("Return", "ctrl", "Page_Down", "a", "F5").
pub fn parse_key(name: &str) -> Result<Key> {
    let n = name.trim();
    let lower = n.to_ascii_lowercase();
    let k = |vk: VIRTUAL_KEY| Key {
        vk: vk.0,
        extended: false,
    };
    let x = |vk: VIRTUAL_KEY| Key {
        vk: vk.0,
        extended: true,
    };
    let key = match lower.as_str() {
        "return" | "enter" | "kp_enter" => k(VK_RETURN),
        "tab" => k(VK_TAB),
        "escape" | "esc" => k(VK_ESCAPE),
        "backspace" | "back_space" => k(VK_BACK),
        "delete" | "del" => x(VK_DELETE),
        "insert" | "ins" => x(VK_INSERT),
        "home" => x(VK_HOME),
        "end" => x(VK_END),
        "page_up" | "pageup" | "prior" | "pgup" => x(VK_PRIOR),
        "page_down" | "pagedown" | "next" | "pgdn" => x(VK_NEXT),
        "up" | "arrowup" => x(VK_UP),
        "down" | "arrowdown" => x(VK_DOWN),
        "left" | "arrowleft" => x(VK_LEFT),
        "right" | "arrowright" => x(VK_RIGHT),
        "space" | " " => k(VK_SPACE),
        "ctrl" | "control" | "control_l" | "ctrl_l" => k(VK_LCONTROL),
        "control_r" | "ctrl_r" => x(VK_RCONTROL),
        "alt" | "alt_l" | "option" => k(VK_LMENU),
        "alt_r" | "altgr" => x(VK_RMENU),
        "shift" | "shift_l" => k(VK_LSHIFT),
        "shift_r" => k(VK_RSHIFT),
        "super" | "super_l" | "win" | "windows" | "cmd" | "command" | "meta" | "meta_l" => {
            x(VK_LWIN)
        }
        "super_r" | "meta_r" => x(VK_RWIN),
        "caps_lock" | "capslock" => k(VK_CAPITAL),
        "num_lock" | "numlock" => x(VK_NUMLOCK),
        "scroll_lock" => k(VK_SCROLL),
        "print" | "printscreen" | "print_screen" => x(VK_SNAPSHOT),
        "pause" => k(VK_PAUSE),
        "menu" | "apps" | "contextmenu" => x(VK_APPS),
        "minus" => k(VK_OEM_MINUS),
        "plus" | "equal" => k(VK_OEM_PLUS),
        "comma" => k(VK_OEM_COMMA),
        "period" => k(VK_OEM_PERIOD),
        "slash" => k(VK_OEM_2),
        "backslash" => k(VK_OEM_5),
        "semicolon" => k(VK_OEM_1),
        "apostrophe" | "quote" => k(VK_OEM_7),
        "grave" | "backtick" => k(VK_OEM_3),
        "bracketleft" => k(VK_OEM_4),
        "bracketright" => k(VK_OEM_6),
        "volume_up" | "xf86audioraisevolume" => x(VK_VOLUME_UP),
        "volume_down" | "xf86audiolowervolume" => x(VK_VOLUME_DOWN),
        "volume_mute" | "xf86audiomute" => x(VK_VOLUME_MUTE),
        "media_play_pause" | "xf86audioplay" => x(VK_MEDIA_PLAY_PAUSE),
        _ => {
            if let Some(num) = lower.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
                if (1..=24).contains(&num) {
                    return Ok(Key {
                        vk: VK_F1.0 + num - 1,
                        extended: false,
                    });
                }
            }
            if let Some(d) = lower
                .strip_prefix("kp_")
                .and_then(|d| d.parse::<u16>().ok())
            {
                if d <= 9 {
                    return Ok(Key {
                        vk: VK_NUMPAD0.0 + d,
                        extended: false,
                    });
                }
            }
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => Key {
                    vk: c.to_ascii_uppercase() as u16,
                    extended: false,
                },
                (Some(c), None) => {
                    let mut buf = [0u16; 2];
                    let units = c.encode_utf16(&mut buf);
                    let scan = unsafe { VkKeyScanW(units[0]) };
                    if scan == -1 {
                        bail!("unknown key {name:?}");
                    }
                    Key {
                        vk: (scan as u16) & 0xFF,
                        extended: false,
                    }
                }
                _ => bail!("unknown key {name:?}"),
            }
        }
    };
    Ok(key)
}

/// Parse a combo like "ctrl+shift+t" or "alt+Tab". A lone "+" is the plus key.
pub fn parse_combo(text: &str) -> Result<Vec<Key>> {
    let t = text.trim();
    if t.is_empty() {
        bail!("empty key");
    }
    if t == "+" {
        return Ok(vec![parse_key("plus")?]);
    }
    let parts: Vec<&str> = if let Some(head) = t.strip_suffix("++") {
        let mut v: Vec<&str> = head.split('+').collect();
        v.push("plus");
        v
    } else {
        t.split('+').collect()
    };
    parts
        .iter()
        .filter(|p| !p.trim().is_empty())
        .map(|p| parse_key(p))
        .collect()
}

/// Modifiers for clicks and scrolls ("shift", "ctrl+alt", ...). Empty means none.
pub fn parse_modifiers(text: Option<&str>) -> Result<Vec<Key>> {
    match text {
        None => Ok(vec![]),
        Some(t) if t.trim().is_empty() => Ok(vec![]),
        Some(t) => {
            let keys = parse_combo(t)?;
            for k in &keys {
                let ok = [
                    VK_LCONTROL,
                    VK_RCONTROL,
                    VK_LMENU,
                    VK_RMENU,
                    VK_LSHIFT,
                    VK_RSHIFT,
                    VK_LWIN,
                    VK_RWIN,
                ]
                .iter()
                .any(|m| m.0 == k.vk);
                if !ok {
                    bail!("{t:?} is not a modifier (use shift, ctrl, alt, super)");
                }
            }
            Ok(keys)
        }
    }
}

/// The real (or dry-run) input device.
pub struct Input {
    pub dry_run: bool,
    pub log: std::sync::Mutex<Vec<String>>,
}

impl Input {
    pub fn new(dry_run: bool) -> Input {
        Input {
            dry_run,
            log: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn note(&self, s: String) {
        let mut log = self.log.lock().unwrap();
        log.push(s);
        if log.len() > 500 {
            log.drain(..250);
        }
    }

    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    fn send(&self, inputs: &[INPUT]) -> Result<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if n as usize != inputs.len() {
            // Blocked by UIPI (the target runs elevated) or the secure desktop.
            return Err(anyhow!(
                "Windows blocked the input ({} of {} events sent); the target window may be running as administrator",
                n,
                inputs.len()
            ));
        }
        Ok(())
    }

    pub fn move_to(&self, x: i32, y: i32) -> Result<()> {
        check()?;
        self.note(format!("move {x},{y}"));
        if self.dry_run {
            return Ok(());
        }
        avoid_overlay(x, y);
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
            )
        };
        let nx = ((x - vx) as i64 * 65535 / (vw - 1) as i64) as i32;
        let ny = ((y - vy) as i64 * 65535 / (vh - 1) as i64) as i32;
        let mi = mouse(
            nx,
            ny,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
        self.send(&[mi])?;
        // SendInput rounds through the 0..65535 grid; pin the exact pixel.
        unsafe {
            let _ = SetCursorPos(x, y);
        }
        Ok(())
    }

    pub fn button(&self, b: Button, down: bool) -> Result<()> {
        check()?;
        self.note(format!("{:?} {}", b, if down { "down" } else { "up" }));
        if self.dry_run {
            return Ok(());
        }
        let flag = match (b, down) {
            (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (Button::Left, false) => MOUSEEVENTF_LEFTUP,
            (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
            (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        self.send(&[mouse(0, 0, 0, flag)])
    }

    pub fn click(&self, b: Button, count: u32, mods: &[Key]) -> Result<()> {
        check()?;
        self.keys_down(mods)?;
        let r = (|| {
            for i in 0..count {
                if i > 0 {
                    std::thread::sleep(Duration::from_millis(35));
                }
                self.button(b, true)?;
                std::thread::sleep(Duration::from_millis(12));
                self.button(b, false)?;
            }
            Ok(())
        })();
        self.keys_up(mods)?;
        r
    }

    pub fn drag(&self, from: (i32, i32), to: (i32, i32), mods: &[Key]) -> Result<()> {
        self.move_to(from.0, from.1)?;
        self.keys_down(mods)?;
        let r = (|| {
            self.button(Button::Left, true)?;
            sleep_checked(Duration::from_millis(40))?;
            let steps = 14;
            for i in 1..=steps {
                let x = from.0 + (to.0 - from.0) * i / steps;
                let y = from.1 + (to.1 - from.1) * i / steps;
                self.move_to(x, y)?;
                std::thread::sleep(Duration::from_millis(12));
            }
            sleep_checked(Duration::from_millis(40))?;
            self.button(Button::Left, false)
        })();
        if r.is_err() && !self.dry_run {
            // Never leave the button held.
            let _ = self.send(&[mouse(0, 0, 0, MOUSEEVENTF_LEFTUP)]);
        }
        self.keys_up(mods)?;
        r
    }

    pub fn scroll(&self, direction: &str, amount: u32, mods: &[Key]) -> Result<()> {
        check()?;
        let amount = amount.clamp(1, 50) as i32;
        let (flag, delta) = match direction {
            "up" => (MOUSEEVENTF_WHEEL, 120 * amount),
            "down" => (MOUSEEVENTF_WHEEL, -120 * amount),
            "right" => (MOUSEEVENTF_HWHEEL, 120 * amount),
            "left" => (MOUSEEVENTF_HWHEEL, -120 * amount),
            other => bail!("scroll_direction must be up, down, left or right, not {other:?}"),
        };
        self.note(format!("scroll {direction} {amount}"));
        if self.dry_run {
            return Ok(());
        }
        self.keys_down(mods)?;
        // One notch per event scrolls more naturally than one big delta.
        let one = if delta > 0 { 120 } else { -120 };
        let mut r = Ok(());
        for _ in 0..amount {
            if let Err(e) = check().and_then(|_| self.send(&[mouse(0, 0, one, flag)])) {
                r = Err(e);
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        self.keys_up(mods)?;
        r
    }

    pub fn keys_down(&self, keys: &[Key]) -> Result<()> {
        for k in keys {
            self.key_event(*k, true)?;
        }
        Ok(())
    }

    pub fn keys_up(&self, keys: &[Key]) -> Result<()> {
        // Release even when stopped, so no modifier stays stuck.
        for k in keys.iter().rev() {
            self.note(format!("key {:#x} up", k.vk));
            if !self.dry_run {
                self.send(&[keybd(*k, false)])?;
            }
        }
        Ok(())
    }

    fn key_event(&self, k: Key, down: bool) -> Result<()> {
        check()?;
        self.note(format!(
            "key {:#x} {}",
            k.vk,
            if down { "down" } else { "up" }
        ));
        if self.dry_run {
            return Ok(());
        }
        self.send(&[keybd(k, down)])
    }

    pub fn press_combo(&self, combo: &str, repeat: u32) -> Result<()> {
        let keys = parse_combo(combo)?;
        for i in 0..repeat.clamp(1, 100) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(15));
            }
            self.keys_down(&keys)?;
            std::thread::sleep(Duration::from_millis(10));
            self.keys_up(&keys)?;
        }
        Ok(())
    }

    pub fn hold_combo(&self, combo: &str, seconds: f64) -> Result<()> {
        let keys = parse_combo(combo)?;
        self.keys_down(&keys)?;
        let r = sleep_checked(Duration::from_secs_f64(seconds.clamp(0.0, 300.0)));
        self.keys_up(&keys)?;
        r
    }

    /// Type text as Unicode key events (any language). Newlines press Enter, tabs press Tab.
    pub fn type_text(&self, text: &str) -> Result<()> {
        check()?;
        self.note(format!("type {:?}", truncate(text, 60)));
        if self.dry_run {
            return Ok(());
        }
        let mut batch: Vec<INPUT> = Vec::new();
        let flush = |batch: &mut Vec<INPUT>| -> Result<()> {
            check()?;
            self.send(batch)?;
            batch.clear();
            std::thread::sleep(Duration::from_millis(4));
            Ok(())
        };
        for c in text.chars() {
            match c {
                '\r' => continue,
                '\n' => {
                    batch.push(keybd(
                        Key {
                            vk: VK_RETURN.0,
                            extended: false,
                        },
                        true,
                    ));
                    batch.push(keybd(
                        Key {
                            vk: VK_RETURN.0,
                            extended: false,
                        },
                        false,
                    ));
                }
                '\t' => {
                    batch.push(keybd(
                        Key {
                            vk: VK_TAB.0,
                            extended: false,
                        },
                        true,
                    ));
                    batch.push(keybd(
                        Key {
                            vk: VK_TAB.0,
                            extended: false,
                        },
                        false,
                    ));
                }
                _ => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf) {
                        batch.push(unicode(*unit, true));
                        batch.push(unicode(*unit, false));
                    }
                }
            }
            if batch.len() >= 48 {
                flush(&mut batch)?;
            }
        }
        flush(&mut batch)
    }
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn keybd(k: Key, down: bool) -> INPUT {
    let mut flags = if down {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    if k.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let scan = unsafe { MapVirtualKeyW(k.vk as u32, MAPVK_VK_TO_VSC) } as u16;
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(k.vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode(unit: u16, down: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// True while every key of the combo is held (for hotkeys; polled, no message loop needed).
pub fn combo_held(keys: &[Key]) -> bool {
    !keys.is_empty()
        && keys
            .iter()
            .all(|k| unsafe { (GetAsyncKeyState(generic_vk(k.vk) as i32) as u16 & 0x8000) != 0 })
}

/// Left/right-specific modifiers also match either side when polling.
fn generic_vk(vk: u16) -> u16 {
    match VIRTUAL_KEY(vk) {
        VK_LCONTROL | VK_RCONTROL => VK_CONTROL.0,
        VK_LMENU | VK_RMENU => VK_MENU.0,
        VK_LSHIFT | VK_RSHIFT => VK_SHIFT.0,
        _ => vk,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_keys() {
        assert_eq!(parse_key("Return").unwrap().vk, VK_RETURN.0);
        assert_eq!(parse_key("enter").unwrap().vk, VK_RETURN.0);
        assert_eq!(parse_key("a").unwrap().vk, b'A' as u16);
        assert_eq!(parse_key("7").unwrap().vk, b'7' as u16);
        assert_eq!(parse_key("F5").unwrap().vk, VK_F5.0);
        assert_eq!(parse_key("F24").unwrap().vk, VK_F24.0);
        assert!(parse_key("Page_Down").unwrap().extended);
        assert!(parse_key("super").unwrap().extended);
        assert!(parse_key("nonsense_key").is_err());
    }

    #[test]
    fn parses_combos() {
        let c = parse_combo("ctrl+shift+t").unwrap();
        assert_eq!(
            c.iter().map(|k| k.vk).collect::<Vec<_>>(),
            vec![VK_LCONTROL.0, VK_LSHIFT.0, b'T' as u16]
        );
        assert_eq!(parse_combo("alt+Tab").unwrap().len(), 2);
        assert_eq!(parse_combo("ctrl++").unwrap().len(), 2);
        assert_eq!(parse_combo("+").unwrap().len(), 1);
        assert!(parse_combo("").is_err());
    }

    #[test]
    fn modifiers_reject_normal_keys() {
        assert_eq!(parse_modifiers(Some("ctrl+shift")).unwrap().len(), 2);
        assert!(parse_modifiers(Some("ctrl+a")).is_err());
        assert!(parse_modifiers(None).unwrap().is_empty());
        assert!(parse_modifiers(Some("")).unwrap().is_empty());
    }

    #[test]
    fn dry_run_logs_without_sending() {
        let _g = test_lock();
        reset_kill();
        let i = Input::new(true);
        i.type_text("สวัสดี hello").unwrap();
        i.press_combo("ctrl+s", 2).unwrap();
        let log = i.take_log();
        assert!(log[0].starts_with("type"));
        assert_eq!(log.iter().filter(|l| l.ends_with("down")).count(), 4);
    }
}
