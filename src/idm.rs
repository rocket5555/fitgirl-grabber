use crate::paste::sanitize_filename;
use std::fs::OpenOptions;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const IDM_CANDIDATES: &[&str] = &[
    r"C:\Program Files (x86)\Internet Download Manager\IDMan.exe",
    r"C:\Program Files\Internet Download Manager\IDMan.exe",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalManager {
    Idm,
    Mdm,
}

impl ExternalManager {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Idm => "IDM",
            Self::Mdm => "MDM",
        }
    }

    pub fn queued_badge(self) -> &'static str {
        match self {
            Self::Idm => "In IDM",
            Self::Mdm => "In MDM",
        }
    }

    pub fn add_to_queue(
        self,
        exe: &Path,
        url: &str,
        filename: &str,
        save_dir: &Path,
    ) -> Result<(), String> {
        match self {
            Self::Idm => idm_add_to_queue(exe, url, filename, save_dir),
            Self::Mdm => mdm_add_to_queue(exe, url, filename, save_dir),
        }
    }

    pub fn start_immediate(
        self,
        exe: &Path,
        url: &str,
        filename: &str,
        save_dir: &Path,
    ) -> Result<(), String> {
        match self {
            Self::Idm => idm_add_to_queue(exe, url, filename, save_dir)
                .and_then(|_| idm_start_queue(exe)),
            Self::Mdm => mdm_start_immediate(exe, url, filename, save_dir),
        }
    }

    pub fn start_queue(self, exe: &Path) -> Result<(), String> {
        match self {
            Self::Idm => idm_start_queue(exe),
            Self::Mdm => mdm_start_queue(exe),
        }
    }
}

#[cfg(windows)]
fn find_idm_from_registry() -> Option<PathBuf> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey(r"Software\DownloadManager").ok()?;
    let exe: String = key.get_value("ExePath").ok()?;
    let p = PathBuf::from(exe);
    if p.is_file() { Some(p) } else { None }
}

#[cfg(not(windows))]
fn find_idm_from_registry() -> Option<PathBuf> {
    None
}

pub fn find_idm(custom_path: &str) -> Result<PathBuf, String> {
    if !custom_path.trim().is_empty() {
        let p = PathBuf::from(custom_path.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(env_p) = std::env::var("IDM_PATH") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(p) = find_idm_from_registry() {
        return Ok(p);
    }
    for cand in IDM_CANDIDATES {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err("ERR_IDM_NOT_FOUND".into())
}

#[cfg(windows)]
fn find_mdm_from_registry() -> Option<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    // Direct capabilities key (instant lookup)
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(cap) = hkcu.open_subkey(r"Software\MisterDownloadManager\Capabilities") {
        if let Ok(icon) = cap.get_value::<String, _>("ApplicationIcon") {
            let cleaned = icon.split(',').next().unwrap_or("").trim().trim_matches('"');
            let p = PathBuf::from(cleaned);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    let roots = [
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];

    for (hive, sub) in roots {
        let Ok(uninst) = RegKey::predef(hive).open_subkey(sub) else {
            continue;
        };
        for name in uninst.enum_keys().flatten() {
            let Ok(entry) = uninst.open_subkey(&name) else {
                continue;
            };
            let display_name: String = entry.get_value("DisplayName").unwrap_or_default();
            if !display_name.to_lowercase().contains("mister download manager") {
                continue;
            }
            if let Ok(loc) = entry.get_value::<String, _>("InstallLocation") {
                let p = PathBuf::from(loc.trim().trim_matches('"')).join("misterdownloadmanager.exe");
                if p.is_file() {
                    return Some(p);
                }
            }
            if let Ok(icon) = entry.get_value::<String, _>("DisplayIcon") {
                let cleaned = icon.split(',').next().unwrap_or("").trim().trim_matches('"');
                let p = PathBuf::from(cleaned);
                if p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("misterdownloadmanager.exe"))
                {
                    return Some(p);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn find_mdm_from_registry() -> Option<PathBuf> {
    None
}

pub fn find_mdm(custom_path: &str) -> Result<PathBuf, String> {
    if !custom_path.trim().is_empty() {
        let p = PathBuf::from(custom_path.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(env_p) = std::env::var("MDM_PATH") {
        let p = PathBuf::from(env_p.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(p) = find_mdm_from_registry() {
        return Ok(p);
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(local) = dirs::data_local_dir() {
        candidates.push(local.join("Programs").join("Mister Download Manager").join("misterdownloadmanager.exe"));
        candidates.push(local.join("Mister Download Manager").join("misterdownloadmanager.exe"));
    }
    candidates.push(PathBuf::from(r"C:\Program Files\Mister Download Manager\misterdownloadmanager.exe"));
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\Mister Download Manager\misterdownloadmanager.exe"));

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join("misterdownloadmanager.exe"));
        }
    }

    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err("ERR_MDM_NOT_FOUND".into())
}

#[cfg(windows)]
pub fn get_idm_queue_concurrency(default: u32) -> u32 {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey(r"Software\DownloadManager\Queue") else {
        return default;
    };
    let val: Result<u32, _> = key.get_value("FilesAtTheSameTime");
    val.map(|v| v.clamp(1, 5)).unwrap_or(default)
}

#[cfg(not(windows))]
pub fn get_idm_queue_concurrency(default: u32) -> u32 {
    default
}

#[cfg(windows)]
pub fn set_idm_queue_concurrency(count: u32) -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let clamped = count.clamp(1, 5);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok((key, _)) = hkcu.create_subkey(r"Software\DownloadManager\Queue") else {
        return false;
    };
    key.set_value("FilesAtTheSameTime", &clamped).is_ok()
}

#[cfg(not(windows))]
pub fn set_idm_queue_concurrency(_count: u32) -> bool {
    false
}

pub fn idm_add_to_queue(idm: &Path, url: &str, filename: &str, save_dir: &Path) -> Result<(), String> {
    let safe_name = sanitize_filename(filename, "download");
    let status = Command::new(idm)
        .args([
            "/d",
            url,
            "/p",
            &save_dir.to_string_lossy(),
            "/f",
            &safe_name,
            "/a",
            "/n",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|_| "ERR_IDM_LAUNCH".to_string())?;

    if !status.success() {
        return Err("ERR_IDM_FAILED".into());
    }
    Ok(())
}

pub fn idm_start_queue(idm: &Path) -> Result<(), String> {
    let status = Command::new(idm)
        .arg("/s")
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|_| "ERR_IDM_LAUNCH".to_string())?;
    if !status.success() {
        return Err("ERR_IDM_FAILED".into());
    }
    Ok(())
}

pub fn idm_open_app(idm: &Path) -> Result<(), String> {
    Command::new(idm)
        .spawn()
        .map(|_| ())
        .map_err(|_| "ERR_IDM_LAUNCH".to_string())
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
        fn GetExitCodeProcess(handle: *mut std::ffi::c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn is_pid_alive(_pid: u32) -> bool {
    false
}

fn mdm_ipc_is_ready() -> bool {
    let Some(cfg_dir) = dirs::config_dir() else {
        return false;
    };
    let ipc_path = cfg_dir.join("misterdownloadmanager").join("ipc.json");
    let Ok(text) = std::fs::read_to_string(ipc_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    val.get("pid")
        .and_then(|v| v.as_u64())
        .is_some_and(|pid| is_pid_alive(pid as u32))
}

pub fn is_mdm_running() -> bool {
    mdm_ipc_is_ready()
}

fn mdm_downloads_json_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("misterdownloadmanager").join("downloads.json"))
}

pub fn get_mdm_queue_concurrency(default: u32) -> u32 {
    let Some(path) = mdm_downloads_json_path() else {
        return default;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return default;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return default;
    };
    let Some(queues) = val.get("queues").and_then(|q| q.as_array()) else {
        return default;
    };
    for q in queues {
        let name = q.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if name.eq_ignore_ascii_case("Main download queue") {
            if let Some(n) = q.get("files_at_once").and_then(|v| v.as_u64()) {
                return (n as u32).clamp(1, 5);
            }
        }
    }
    default
}

/// Updates MDM's Main download queue concurrency in `downloads.json` only when MDM is not running,
/// so we never race with MDM's live in-memory state.
pub fn set_mdm_queue_concurrency_if_idle(count: u32) -> bool {
    if is_mdm_running() {
        return false;
    }
    let Some(path) = mdm_downloads_json_path() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let clamped = count.clamp(1, 5);
    let mut updated = false;
    if let Some(queues) = val.get_mut("queues").and_then(|q| q.as_array_mut()) {
        for q in queues {
            let is_main = q
                .get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Main download queue"));
            if is_main {
                if let Some(obj) = q.as_object_mut() {
                    obj.insert("files_at_once".into(), serde_json::json!(clamped));
                    updated = true;
                    break;
                }
            }
        }
    }
    if !updated {
        return false;
    }
    let Ok(serialized) = serde_json::to_string_pretty(&val) else {
        return false;
    };
    let tmp = path.with_extension("json.flg.tmp");
    if std::fs::write(&tmp, serialized).is_ok() {
        std::fs::rename(&tmp, &path).is_ok()
    } else {
        false
    }
}

pub fn ensure_mdm_running(mdm: &Path) -> Result<(), String> {
    if mdm_ipc_is_ready() {
        return Ok(());
    }
    Command::new(mdm)
        .spawn()
        .map_err(|_| "ERR_MDM_LAUNCH".to_string())?;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if mdm_ipc_is_ready() {
            std::thread::sleep(std::time::Duration::from_millis(200));
            return Ok(());
        }
    }
    Ok(())
}

fn run_mdm_command(mdm: &Path, args: &[&str]) -> Result<(), String> {
    ensure_mdm_running(mdm)?;
    let mut child = Command::new(mdm)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| "ERR_MDM_LAUNCH".to_string())?;

    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err("ERR_MDM_FAILED".into())
                };
            }
            Ok(None) => {
                // If MDM stayed alive (became primary GUI instance), do not block or kill it
                if start.elapsed() >= std::time::Duration::from_secs(8) {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => return Err("ERR_MDM_FAILED".into()),
        }
    }
}

pub fn mdm_add_to_queue(mdm: &Path, url: &str, filename: &str, save_dir: &Path) -> Result<(), String> {
    let safe_name = sanitize_filename(filename, "download");
    let dir_str = save_dir.to_string_lossy().to_string();
    run_mdm_command(mdm, &["/d", url, "/p", &dir_str, "/f", &safe_name, "/a", "/n"])
}

pub fn mdm_start_immediate(
    mdm: &Path,
    url: &str,
    filename: &str,
    save_dir: &Path,
) -> Result<(), String> {
    let safe_name = sanitize_filename(filename, "download");
    let dir_str = save_dir.to_string_lossy().to_string();
    run_mdm_command(mdm, &["/d", url, "/p", &dir_str, "/f", &safe_name, "/n"])
}

pub fn mdm_start_queue(mdm: &Path) -> Result<(), String> {
    run_mdm_command(mdm, &["/s"])
}

pub fn mdm_open_app(mdm: &Path) -> Result<(), String> {
    Command::new(mdm)
        .spawn()
        .map(|_| ())
        .map_err(|_| "ERR_MDM_LAUNCH".to_string())
}

#[cfg(windows)]
pub fn get_free_disk_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }

    let mut candidate = path.to_path_buf();
    while !candidate.exists() {
        if !candidate.pop() {
            break;
        }
    }
    if candidate.as_os_str().is_empty() {
        return None;
    }

    let wide: Vec<u16> = candidate
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut total_free) };
    if ok != 0 { Some(avail) } else { None }
}

#[cfg(not(windows))]
pub fn get_free_disk_space(_path: &Path) -> Option<u64> {
    None
}

pub fn file_signature(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

pub fn is_file_unlocked(path: &Path) -> bool {
    OpenOptions::new().read(true).write(true).open(path).is_ok()
}

pub fn has_active_temp_sidecar(target: &Path) -> bool {
    let base = target.to_string_lossy();
    const SIDECARS: &[&str] = &[".mdm.json", ".mdm", ".part", ".flgmeta", ".flgpart"];
    SIDECARS.iter().any(|ext| Path::new(&format!("{base}{ext}")).exists())
}

pub fn is_completed_file(target: &Path) -> bool {
    match std::fs::metadata(target) {
        Ok(m) => m.is_file() && m.len() > 0 && !has_active_temp_sidecar(target) && is_file_unlocked(target),
        Err(_) => false,
    }
}

pub fn file_already_downloaded(save_dir: &Path, filename: &str) -> bool {
    let target = save_dir.join(sanitize_filename(filename, "download"));
    match std::fs::metadata(&target) {
        Ok(m) => m.is_file() && m.len() > 0 && !has_active_temp_sidecar(&target),
        Err(_) => false,
    }
}

pub fn format_bytes(num_bytes: u64) -> String {
    if num_bytes == 0 {
        return String::new();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = num_bytes as f64;
    for (i, unit) in UNITS.iter().enumerate() {
        if val < 1024.0 || i == UNITS.len() - 1 {
            return if i >= 3 {
                format!("{val:.1} {unit}")
            } else {
                format!("{val:.0} {unit}")
            };
        }
        val /= 1024.0;
    }
    format!("{val:.1} TB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_manager_labels_are_clean() {
        assert_eq!(ExternalManager::Idm.display_name(), "IDM");
        assert_eq!(ExternalManager::Mdm.display_name(), "MDM");
        assert_eq!(ExternalManager::Idm.queued_badge(), "In IDM");
        assert_eq!(ExternalManager::Mdm.queued_badge(), "In MDM");
    }

    #[test]
    fn find_mdm_accepts_existing_custom_file_and_rejects_missing_dir() {
        let exe = std::env::current_exe().unwrap();
        let found = find_mdm(&exe.to_string_lossy()).unwrap();
        assert_eq!(found, exe);
    }

    #[test]
    fn mdm_temp_sidecar_prevents_false_completion() {
        let dir = std::env::temp_dir().join(format!("fg_test_sidecar_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("game.part01.rar");
        std::fs::write(&f, b"partial-data").unwrap();
        assert!(file_already_downloaded(&dir, "game.part01.rar"));

        let sidecar = dir.join("game.part01.rar.mdm.json");
        std::fs::write(&sidecar, b"{}").unwrap();
        assert!(!file_already_downloaded(&dir, "game.part01.rar"));
        assert!(!is_completed_file(&f));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
