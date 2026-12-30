use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// --------------------------------------------------------------------------- Single-Instance Guard

#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for SingleInstanceGuard {}
#[cfg(windows)]
unsafe impl Sync for SingleInstanceGuard {}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Acquires a single-instance mutex. If Fitgirl Grabber is already running, focuses the
/// existing window and returns `None` so the duplicate instance exits cleanly.
#[cfg(windows)]
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            attrs: *mut std::ffi::c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> *mut std::ffi::c_void;
        fn GetLastError() -> u32;
        fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> *mut std::ffi::c_void;
        fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: *mut std::ffi::c_void) -> i32;
    }

    let is_relaunch = std::env::args().any(|a| a == "--relaunch");
    let attempts = if is_relaunch { 35 } else { 1 };

    let mutex_name: Vec<u16> = OsStr::new("Local\\FitgirlGrabberSingleInstanceMutex")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        for attempt in 0..attempts {
            let handle = CreateMutexW(std::ptr::null_mut(), 0, mutex_name.as_ptr());
            if handle.is_null() {
                return Some(SingleInstanceGuard {
                    handle: std::ptr::null_mut(),
                });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                if attempt + 1 < attempts {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                let title: Vec<u16> = OsStr::new("Fitgirl Grabber")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
                if !hwnd.is_null() {
                    ShowWindow(hwnd, SW_SHOW);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                return None;
            }
            return Some(SingleInstanceGuard { handle });
        }
        None
    }
}

#[cfg(not(windows))]
pub struct SingleInstanceGuard;

#[cfg(not(windows))]
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard)
}

// --------------------------------------------------------------------------- Prevent PC Sleep While Downloading

#[cfg(windows)]
pub fn set_keep_awake(active: bool) {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    let flags = if active {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}

#[cfg(not(windows))]
pub fn set_keep_awake(_active: bool) {}

// --------------------------------------------------------------------------- Reveal Exact File in Explorer

#[cfg(windows)]
pub fn reveal_in_explorer(target: &Path, fallback_dir: &Path) -> Result<(), String> {
    if target.exists() {
        let arg = format!("/select,\"{}\"", target.to_string_lossy());
        Command::new("explorer.exe")
            .raw_arg(&arg)
            .spawn()
            .map(|_| ())
            .map_err(|_| "ERR_FOLDER_OPEN".to_string())
    } else {
        std::fs::create_dir_all(fallback_dir).map_err(|_| "ERR_FOLDER_CREATE".to_string())?;
        open::that(fallback_dir).map_err(|_| "ERR_FOLDER_OPEN".to_string())
    }
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(_target: &Path, fallback_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(fallback_dir).map_err(|_| "ERR_FOLDER_CREATE".to_string())?;
    open::that(fallback_dir).map_err(|_| "ERR_FOLDER_OPEN".to_string())
}

// --------------------------------------------------------------------------- WinRAR / 7-Zip Archiver Detection & Extraction

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiverKind {
    WinRar,
    SevenZip,
}

pub fn find_archiver() -> Option<(ArchiverKind, PathBuf)> {
    let winrar_paths = [
        r"C:\Program Files\WinRAR\WinRAR.exe",
        r"C:\Program Files (x86)\WinRAR\WinRAR.exe",
    ];
    for p in winrar_paths {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some((ArchiverKind::WinRar, pb));
        }
    }

    let sevenzip_paths = [
        r"C:\Program Files\7-Zip\7zG.exe",
        r"C:\Program Files (x86)\7-Zip\7zG.exe",
        r"C:\Program Files\7-Zip\7zFM.exe",
        r"C:\Program Files (x86)\7-Zip\7zFM.exe",
    ];
    for p in sevenzip_paths {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some((ArchiverKind::SevenZip, pb));
        }
    }
    None
}

/// Finds the first extractable archive in `save_dir` (preferring `.part01.rar` / `.part1.rar` / `.rar` / `.7z` / `.zip`).
pub fn find_primary_archive(save_dir: &Path, filenames: &[String]) -> Option<PathBuf> {
    // 1. Prefer part01.rar / part001.rar / part1.rar
    for name in filenames {
        let low = name.to_lowercase();
        if low.ends_with(".part01.rar") || low.ends_with(".part001.rar") || low.ends_with(".part1.rar") {
            let p = save_dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // 2. Any .rar, .7z, or .zip archive
    for name in filenames {
        let low = name.to_lowercase();
        if low.ends_with(".rar") || low.ends_with(".7z") || low.ends_with(".zip") {
            let p = save_dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn launch_extract_archive(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    let Some((kind, exe)) = find_archiver() else {
        return Err("ERR_ARCHIVER_NOT_FOUND".into());
    };
    let dest_str = dest_dir.to_string_lossy().to_string();
    let arch_str = archive.to_string_lossy().to_string();
    match kind {
        ArchiverKind::WinRar => {
            let dest_slash = if dest_str.ends_with('\\') {
                dest_str
            } else {
                format!("{dest_str}\\")
            };
            Command::new(exe)
                .args(["x", &arch_str, &dest_slash])
                .spawn()
                .map(|_| ())
                .map_err(|_| "ERR_EXTRACT_FAILED".to_string())
        }
        ArchiverKind::SevenZip => {
            let out_flag = format!("-o{dest_str}");
            Command::new(exe)
                .args(["x", &arch_str, &out_flag])
                .spawn()
                .map(|_| ())
                .map_err(|_| "ERR_EXTRACT_FAILED".to_string())
        }
    }
}

// --------------------------------------------------------------------------- When-Done System Actions

pub fn execute_when_done_action(action: &str, save_dir: &Path) {
    match action {
        "open_folder" => {
            let _ = open::that(save_dir);
        }
        "sleep" => {
            #[cfg(windows)]
            {
                #[link(name = "powrprof")]
                extern "system" {
                    fn SetSuspendState(hibernate: u8, force: u8, wakeup_disabled: u8) -> u8;
                }
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    unsafe {
                        let _ = SetSuspendState(0, 0, 0);
                    }
                });
            }
        }
        "shutdown" => {
            #[cfg(windows)]
            {
                let _ = Command::new("shutdown")
                    .args(["/s", "/t", "5", "/c", "Fitgirl Grabber finished downloading."])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
            }
        }
        _ => {}
    }
}

/// Cancels any pending Windows shutdown timer (`shutdown /a`).
pub fn cancel_pending_shutdown() {
    #[cfg(windows)]
    {
        let _ = Command::new("shutdown")
            .args(["/a"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

// --------------------------------------------------------------------------- Native Windows Toast Notification

#[cfg(windows)]
pub fn send_desktop_notification(title: &str, body: &str) {
    let safe_title = xml_escape(title);
    let safe_body = xml_escape(body);
    let ps = format!(
        r#"[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); $nodes = $t.GetElementsByTagName('text'); $nodes.Item(0).AppendChild($t.CreateTextNode('{safe_title}')) | Out-Null; $nodes.Item(1).AppendChild($t.CreateTextNode('{safe_body}')) | Out-Null; $n = [Windows.UI.Notifications.ToastNotification]::new($t); [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Fitgirl Grabber').Show($n)"#
    );
    std::thread::spawn(move || {
        let _ = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    });
}

#[cfg(not(windows))]
pub fn send_desktop_notification(_title: &str, _body: &str) {}

#[cfg(windows)]
fn xml_escape(s: &str) -> String {
    s.replace('\'', " ")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// --------------------------------------------------------------------------- Clipboard Link Pre-Check

pub fn looks_like_supported_clipboard_link(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 4096 {
        return false;
    }
    // Support single link or multi-line list of supported links
    let first = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if first.is_empty() || first.contains(' ') {
        return false;
    }
    let low = first.to_lowercase();
    if !(low.starts_with("http://") || low.starts_with("https://")) {
        return false;
    }
    low.contains("fuckingfast.co/")
        || low.contains("datanodes.to/")
        || low.contains("filekeeper.net/")
        || low.contains("fitgirl-repacks.site/")
        || (low.contains("paste.") && low.contains('#'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clipboard_link_detector() {
        assert!(looks_like_supported_clipboard_link("https://fuckingfast.co/abc123#game.rar"));
        assert!(looks_like_supported_clipboard_link("https://fitgirl-repacks.site/sample-game/"));
        assert!(looks_like_supported_clipboard_link("https://paste.fitgirl-repacks.site/?123#KeyABC"));
        assert!(!looks_like_supported_clipboard_link("hello world"));
        assert!(!looks_like_supported_clipboard_link("https://google.com/search?q=test"));
    }
}
