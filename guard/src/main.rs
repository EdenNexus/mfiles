//! m-files-guard: keeps Windows Explorer's *folder windows* from appearing; m-files opens instead.
//! The taskbar, Start menu, desktop and tray (all explorer.exe too) are not touched.
//!
//!  1. Win+E (low-level keyboard hook) starts m-files on This PC.
//!  2. Any Explorer folder window (class CabinetWClass, e.g. from the taskbar icon, "Show in folder" in other
//!     programs, a folder opened by a program) is hidden at once, its folder is read from Explorer
//!     (IShellWindows), the window is closed and m-files opens that folder. Windows that are not plain folders
//!     (Control Panel, Network, Recycle Bin ...) are left alone: they are shown again untouched.
//!  3. Escape hatches: the file %LOCALAPPDATA%\m-files\guard.off pauses everything; a recent
//!     %LOCALAPPDATA%\m-files\allow_explorer (written by m-files' own "Show in Windows Explorer") lets one through.
//!
//! Usage: m-files-guard.exe "<path to m-files.exe>"     (single instance; stop it with Task Manager or the undo script)
#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use windows::core::{w, Interface};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static EXE: OnceLock<PathBuf> = OnceLock::new();
static HANDLED: Mutex<Option<HashSet<isize>>> = Mutex::new(None);
static SWALLOWED_E: Mutex<bool> = Mutex::new(false);

fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let d = PathBuf::from(base).join("m-files");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("m-files-guard.log")) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

fn paused() -> bool {
    data_dir().join("guard.off").exists()
}

fn explorer_allowed_now() -> bool {
    std::fs::metadata(data_dir().join("allow_explorer"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|e| e.as_secs() < 10)
        .unwrap_or(false)
}

fn open_in_mfiles(arg: &str) {
    if let Some(exe) = EXE.get() {
        log(&format!("m-files <- {arg}"));
        let _ = std::process::Command::new(exe).arg(arg).spawn();
    }
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}

// ---------- folder of an Explorer window ----------

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What to open in m-files for a LocationURL; None = not a plain folder, leave Explorer's window alone.
fn target_from_url(url: &str) -> Option<String> {
    let u = url.trim();
    let lower = u.to_lowercase();
    if lower.starts_with("file:///::") {
        // This PC, Home, Quick access: m-files' home page
        return Some("This PC".into());
    }
    if let Some(rest) = u.strip_prefix("file:///").or_else(|| u.strip_prefix("FILE:///")) {
        let p = percent_decode(rest).replace('/', "\\");
        if p.len() >= 2 && p.as_bytes()[1] == b':' {
            return Some(p);
        }
        return None;
    }
    if let Some(rest) = u.strip_prefix("file://") {
        return Some(format!("\\\\{}", percent_decode(rest).replace('/', "\\"))); // \\server\share
    }
    None
}

fn location_of(hwnd: HWND) -> Option<String> {
    unsafe {
        let sw: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let n = sw.Count().ok()?;
        for i in 0..n {
            let item = match sw.Item(&windows::core::VARIANT::from(i)) {
                Ok(d) => d,
                Err(_) => continue,
            };
            let wb: IWebBrowser2 = match item.cast() {
                Ok(w) => w,
                Err(_) => continue,
            };
            if wb.HWND().ok()?.0 == hwnd.0 as isize {
                return Some(wb.LocationURL().map(|b| b.to_string()).unwrap_or_default());
            }
        }
        None
    }
}

fn handle_window(hwnd: HWND) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(3500);
        while std::time::Instant::now() < deadline {
            if let Some(url) = location_of(hwnd) {
                match target_from_url(&url) {
                    Some(t) => {
                        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                        open_in_mfiles(&t);
                    }
                    None => {
                        log(&format!("left alone (not a plain folder): {url}"));
                        let _ = ShowWindow(hwnd, SW_SHOWNA);
                    }
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        log("explorer window did not report a location in time: shown again");
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
}

// ---------- hooks ----------

unsafe extern "system" fn on_window_shown(_h: HWINEVENTHOOK, _event: u32, hwnd: HWND, id_object: i32, id_child: i32, _thread: u32, _time: u32) {
    if id_object != 0 || id_child != 0 || hwnd.0.is_null() || paused() {
        return;
    }
    if class_of(hwnd) != "CabinetWClass" || explorer_allowed_now() || EXE.get().is_none() {
        return;
    }
    {
        let mut g = HANDLED.lock().unwrap();
        if !g.get_or_insert_with(HashSet::new).insert(hwnd.0 as isize) {
            return;
        }
    }
    let _ = ShowWindow(hwnd, SW_HIDE);
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || handle_window(HWND(raw as *mut _)));
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = k.dwExtraInfo == 0x4D46; // only our own mask key
        if !injected && k.vkCode == 0x45 {
            let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
            let up = wparam.0 as u32 == WM_KEYUP || wparam.0 as u32 == WM_SYSKEYUP;
            if down {
                let win = GetAsyncKeyState(0x5B) as u16 & 0x8000 != 0 || GetAsyncKeyState(0x5C) as u16 & 0x8000 != 0;
                let other = [0x11, 0x12, 0x10].iter().any(|&v| GetAsyncKeyState(v) as u16 & 0x8000 != 0);
                if win && !other && !paused() && EXE.get().is_some() {
                    *SWALLOWED_E.lock().unwrap() = true;
                    // a dummy key stops Windows from treating the Win key as "pressed alone" (Start menu)
                    let mk = |f: KEYBD_EVENT_FLAGS| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), wScan: 0, dwFlags: f, time: 0, dwExtraInfo: 0x4D46 } } };
                    let inputs = [mk(KEYBD_EVENT_FLAGS(0)), mk(KEYEVENTF_KEYUP)];
                    SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                    std::thread::spawn(|| open_in_mfiles("This PC"));
                    return LRESULT(1);
                }
            } else if up {
                let mut s = SWALLOWED_E.lock().unwrap();
                if *s {
                    *s = false;
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn main() {
    let exe = match std::env::args().nth(1) {
        Some(p) if PathBuf::from(&p).exists() => PathBuf::from(p),
        _ => return, // no m-files: do nothing, Explorer stays as it is
    };
    let _ = EXE.set(exe);
    unsafe {
        let m = CreateMutexW(None, true, w!("Local\\m-files-guard-single"));
        if m.is_err() || GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _hook = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_window_shown), 0, 0, WINEVENT_OUTOFCONTEXT);
        let _kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0);
        log("guard started");
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
