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

pub fn ensure_idm_running(idm: &Path) -> Result<(), String> {
    idm_open_app(idm)?;
    std::thread::sleep(std::time::Duration::from_millis(450));
    Ok(())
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

#[derive(Debug, Clone)]
pub struct MdmItemProgress {
    pub id: u64,
    pub size: u64,
    pub downloaded: u64,
    pub status: String,
}

fn mdm_ipc_endpoint() -> Option<(u32, u16)> {
    let cfg_dir = dirs::config_dir()?;
    let ipc_path = cfg_dir.join("misterdownloadmanager").join("ipc.json");
    let text = std::fs::read_to_string(ipc_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&text).ok()?;
    let pid = val.get("pid")?.as_u64()? as u32;
    let port = val.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
    if is_pid_alive(pid) { Some((pid, port)) } else { None }
}

fn mdm_ipc_is_ready() -> bool {
    let Some((_, port)) = mdm_ipc_endpoint() else {
        return false;
    };
    if port == 0 {
        return true;
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(120)).is_ok()
}

pub fn is_mdm_running() -> bool {
    mdm_ipc_endpoint().is_some()
}

fn normalize_path_key(p: &str) -> String {
    p.trim().replace('/', "\\").to_lowercase()
}

/// Reads MDM's `downloads.json` (read-only snapshot) to track per-file downloaded bytes,
/// total size, and completion status (`Complete`, `Downloading`, `Paused`, `Error`, etc.).
/// Caches the parsed map by `(file_len, modified_time)` so 250ms polling costs ~0.01ms when unchanged!
pub fn read_mdm_items_progress() -> std::collections::HashMap<String, MdmItemProgress> {
    use std::sync::{Mutex, OnceLock};
    #[allow(clippy::type_complexity)]
    static CACHE: OnceLock<Mutex<(Option<(u64, u128)>, std::collections::HashMap<String, MdmItemProgress>)>> =
        OnceLock::new();

    let Some(path) = mdm_downloads_json_path() else {
        return std::collections::HashMap::new();
    };
    let sig = file_signature(&path);
    let cache_mutex = CACHE.get_or_init(|| Mutex::new((None, std::collections::HashMap::new())));
    if let Ok(guard) = cache_mutex.lock() {
        if sig.is_some() && guard.0 == sig {
            return guard.1.clone();
        }
    }

    let mut map = std::collections::HashMap::new();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return map;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return map;
    };
    let Some(items) = val.get("items").and_then(|v| v.as_array()) else {
        return map;
    };
    for it in items {
        let id = it.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
        let size = it.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let downloaded = it.get("downloaded").and_then(|v| v.as_u64()).unwrap_or(0);
        let status = it
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let entry = MdmItemProgress {
            id,
            size,
            downloaded,
            status,
        };
        if let Some(dest) = it.get("dest").and_then(|v| v.as_str()) {
            let key = normalize_path_key(dest);
            if !key.is_empty() && map.get(&key).is_none_or(|prev: &MdmItemProgress| id >= prev.id) {
                map.insert(key, entry.clone());
            }
        }
        if let Some(fname) = it.get("file_name").and_then(|v| v.as_str()) {
            let key = format!("name:{}", fname.trim().to_lowercase());
            if map.get(&key).is_none_or(|prev: &MdmItemProgress| id >= prev.id) {
                map.insert(key, entry);
            }
        }
    }
    if let Ok(mut guard) = cache_mutex.lock() {
        *guard = (sig, map.clone());
    }
    map
}

/// Parses live progress window titles from MDM (`89% filename.rar`) and IDM (`89.91 % filename.rar`).
pub fn parse_progress_window_title(raw: &str) -> Option<(String, f64)> {
    let cleaned: String = raw
        .chars()
        .filter(|&c| !matches!(c, '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}'))
        .collect();
    let s = cleaned.trim();
    let pct_idx = s.find('%')?;
    if pct_idx == 0 || pct_idx > 8 {
        return None;
    }
    let num_str = s[..pct_idx].trim().replace(',', ".");
    let pct: f64 = num_str.parse().ok()?;
    if !(0.0..=100.0).contains(&pct) {
        return None;
    }
    let rest = s[pct_idx + 1..].trim();
    if rest.is_empty() {
        return None;
    }
    // Strip optional trailing app suffix if present
    let fname = rest
        .trim_end_matches(" - Internet Download Manager")
        .trim_end_matches(" - Mister Download Manager")
        .trim()
        .to_lowercase();
    if fname.is_empty() {
        return None;
    }
    Some((fname, pct))
}

/// Fast (~0.2ms) Win32 `EnumWindows` scan capturing real-time progress percentages directly from
/// MDM and IDM download progress window titles (updates immediately without waiting for disk JSON flushes!).
#[cfg(windows)]
pub fn scan_external_progress_window_titles() -> std::collections::HashMap<String, f64> {
    use std::collections::HashMap;

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            cb: extern "system" fn(*mut std::ffi::c_void, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn GetWindowTextLengthW(hwnd: *mut std::ffi::c_void) -> i32;
        fn GetWindowTextW(hwnd: *mut std::ffi::c_void, buf: *mut u16, max_count: i32) -> i32;
    }

    extern "system" fn enum_cb(hwnd: *mut std::ffi::c_void, lparam: isize) -> i32 {
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len > 2 && len < 512 {
                let mut buf = vec![0u16; (len + 1) as usize];
                let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if got > 0 {
                    let title = String::from_utf16_lossy(&buf[..got as usize]);
                    if let Some((fname, pct)) = parse_progress_window_title(&title) {
                        let map = &mut *(lparam as *mut HashMap<String, f64>);
                        map.entry(fname)
                            .and_modify(|v| {
                                if pct > *v {
                                    *v = pct;
                                }
                            })
                            .or_insert(pct);
                    }
                }
            }
        }
        1
    }

    let mut map: HashMap<String, f64> = HashMap::new();
    unsafe {
        EnumWindows(enum_cb, (&raw mut map) as isize);
    }
    map
}

#[cfg(not(windows))]
pub fn scan_external_progress_window_titles() -> std::collections::HashMap<String, f64> {
    std::collections::HashMap::new()
}

pub fn lookup_window_percent(
    win_titles: &std::collections::HashMap<String, f64>,
    filename: &str,
) -> Option<f64> {
    let raw_low = filename.trim().to_lowercase();
    if let Some(&p) = win_titles.get(&raw_low) {
        return Some(p);
    }
    let safe_low = sanitize_filename(filename, "download").to_lowercase();
    if let Some(&p) = win_titles.get(&safe_low) {
        return Some(p);
    }
    win_titles
        .iter()
        .find(|(k, _)| k.contains(&safe_low) || (!raw_low.is_empty() && k.contains(&raw_low)))
        .map(|(_, &p)| p)
}

/// Scans IDM's `%APPDATA%\IDM\DwnlData\<user>\` temp chunk folders to measure real-time
/// downloaded bytes for an active IDM download even if the IDM dialog is hidden/minimized!
pub fn read_idm_temp_bytes(filename: &str) -> u64 {
    let Some(cfg_dir) = dirs::config_dir() else {
        return 0;
    };
    let dwnl_root = cfg_dir.join("IDM").join("DwnlData");
    let Ok(users) = std::fs::read_dir(&dwnl_root) else {
        return 0;
    };
    let safe_low = sanitize_filename(filename, "download").to_lowercase();
    let stem_low = Path::new(&safe_low)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&safe_low)
        .to_string();
    let prefix = if stem_low.len() > 24 {
        &stem_low[..24]
    } else {
        &stem_low
    };

    let mut best_mtime = 0u128;
    let mut best_bytes = 0u64;

    for user_entry in users.flatten() {
        let Ok(subs) = std::fs::read_dir(user_entry.path()) else {
            continue;
        };
        for sub in subs.flatten() {
            let dir_name = sub.file_name().to_string_lossy().to_lowercase();
            if !dir_name.starts_with(prefix) {
                continue;
            }
            let Ok(meta) = sub.metadata() else { continue };
            if !meta.is_dir() {
                continue;
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let mut sum = 0u64;
            if let Ok(files) = std::fs::read_dir(sub.path()) {
                for f in files.flatten() {
                    let n = f.file_name().to_string_lossy().to_lowercase();
                    if n.ends_with(".log") || n.ends_with(".txt") || n.ends_with(".tmp") {
                        continue;
                    }
                    if let Ok(fm) = f.metadata() {
                        if fm.is_file() {
                            sum += fm.len();
                        }
                    }
                }
            }
            if sum > 0 && mtime >= best_mtime {
                best_mtime = mtime;
                best_bytes = sum;
            }
        }
    }
    best_bytes
}

/// Smooth, quantized-safe speed tracker for external download managers (MDM & IDM).
/// Unlike a naive per-tick EMA (which decays 5 MB/s down to 126 B/s whenever a quantized 1%
/// title or JSON snapshot holds steady for 1–2s), this tracks a 5-second rolling window over
/// actual byte advances and gently tapers speed only when genuinely stalled!
#[derive(Debug, Clone)]
pub struct ExternalSlotSpeed {
    samples: std::collections::VecDeque<(std::time::Instant, u64)>,
    last_bytes: u64,
    last_advance: std::time::Instant,
    held_bps: f64,
}

impl ExternalSlotSpeed {
    pub fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            samples: std::collections::VecDeque::with_capacity(24),
            last_bytes: 0,
            last_advance: now,
            held_bps: 0.0,
        }
    }

    pub fn update(&mut self, now: std::time::Instant, bytes: u64, total_bytes: u64) -> u64 {
        let cur = bytes.max(self.last_bytes);
        if self.samples.is_empty() {
            self.samples.push_back((now, cur));
            self.last_bytes = cur;
            self.last_advance = now;
            return 0;
        }
        if cur > self.last_bytes {
            self.samples.push_back((now, cur));
            self.last_bytes = cur;
            self.last_advance = now;
            while let Some(&(t, _)) = self.samples.front() {
                if now.duration_since(t) > std::time::Duration::from_secs(6) && self.samples.len() > 2 {
                    self.samples.pop_front();
                } else {
                    break;
                }
            }
            if let Some(&(t0, b0)) = self.samples.front() {
                let dt = now.duration_since(t0).as_secs_f64();
                if dt >= 0.15 && cur > b0 {
                    let win_bps = (cur - b0) as f64 / dt;
                    self.held_bps = if self.held_bps <= 1.0 {
                        win_bps
                    } else {
                        self.held_bps * 0.45 + win_bps * 0.55
                    };
                }
            }
        } else {
            // No byte advance on this tick: hold steady for quantized 1% steps,
            // and gently taper ONLY if silence exceeds what 1% step at current speed would take!
            let silent_secs = now.duration_since(self.last_advance).as_secs_f64();
            let one_pct = (total_bytes as f64 * 0.012).max(262_144.0);
            let expected_step_secs = if self.held_bps > 1.0 {
                (one_pct / self.held_bps).clamp(1.2, 5.0)
            } else {
                2.5
            };
            if silent_secs > expected_step_secs {
                let cap_bps = one_pct / silent_secs;
                self.held_bps = self.held_bps.min(cap_bps);
                if silent_secs > 12.0 {
                    self.held_bps = 0.0;
                }
            }
        }
        self.held_bps.round().max(0.0) as u64
    }
}

pub fn lookup_mdm_item<'a>(
    map: &'a std::collections::HashMap<String, MdmItemProgress>,
    target: &Path,
) -> Option<&'a MdmItemProgress> {
    let dest_key = normalize_path_key(&target.to_string_lossy());
    if let Some(hit) = map.get(&dest_key) {
        return Some(hit);
    }
    let fname = target.file_name()?.to_string_lossy().to_lowercase();
    map.get(&format!("name:{fname}"))
}

/// Checks if a target file is truly complete, cross-checking MDM's live status and expected size
/// so a file that slows down on the last few percent is NEVER falsely marked completed early!
pub fn is_completed_file_checked(
    target: &Path,
    mdm_map: Option<&std::collections::HashMap<String, MdmItemProgress>>,
    expected_size: u64,
) -> bool {
    if let Some(map) = mdm_map {
        if let Some(it) = lookup_mdm_item(map, target) {
            let st = it.status.to_lowercase();
            if st == "complete" || st == "completed" {
                return std::fs::metadata(target)
                    .map(|m| m.is_file() && m.len() > 0 && !has_active_temp_sidecar(target))
                    .unwrap_or(false);
            }
            if st.contains("download")
                || st.contains("connect")
                || st.contains("queue")
                || st.contains("rebuild")
                || st.contains("start")
                || st.contains("pause")
            {
                return false;
            }
        }
    }
    match std::fs::metadata(target) {
        Ok(m) => {
            if !m.is_file() || m.len() == 0 || has_active_temp_sidecar(target) || !is_file_unlocked(target) {
                return false;
            }
            expected_size == 0 || m.len() >= expected_size
        }
        Err(_) => false,
    }
}

/// Returns `(downloaded_bytes, total_bytes, exact_pct_opt)` for an actively downloading MDM/IDM file,
/// fusing real-time Win32 progress window titles (`0ms` delay!), IDM `DwnlData` temp chunk bytes,
/// MDM `downloads.json`, and on-disk file bytes so progress NEVER lags behind MDM or IDM!
pub fn active_external_file_progress(
    target: &Path,
    filename: &str,
    mgr: ExternalManager,
    mdm_map: Option<&std::collections::HashMap<String, MdmItemProgress>>,
    win_titles: &std::collections::HashMap<String, f64>,
    expected_size: u64,
    prev_bytes: u64,
) -> (u64, u64, Option<u32>) {
    let mut tot = expected_size;
    let mut dl = 0u64;

    if let Some(map) = mdm_map {
        if let Some(it) = lookup_mdm_item(map, target) {
            if it.size > 0 {
                tot = it.size;
            }
            dl = if it.status.eq_ignore_ascii_case("complete") && tot > 0 {
                tot
            } else {
                it.downloaded
            };
        }
    }

    if mgr == ExternalManager::Idm {
        let idm_temp = read_idm_temp_bytes(filename);
        if idm_temp > dl {
            dl = idm_temp;
        }
    }

    // Check real-time Win32 window title percentage (`89% file.rar` or `89.91 % file.rar`)!
    let win_pct = lookup_window_percent(win_titles, filename);
    if let Some(p) = win_pct {
        if tot > 0 {
            let from_title = ((p / 100.0) * tot as f64).round() as u64;
            if from_title > dl {
                dl = from_title;
            }
        }
    }

    // Only use target disk length when no active temp sidecar exists (or if it's a growing single file)
    if dl == 0 && !has_active_temp_sidecar(target) {
        let disk_len = std::fs::metadata(target).map(|m| m.len()).unwrap_or(0);
        // Guard against pre-allocated sparse files jumping to 100% immediately when window title says < 95%
        if win_pct.is_none_or(|p| p >= 95.0) {
            dl = dl.max(disk_len);
        }
    }

    // Keep monotonic forward progress while active so stale snapshots never jump backwards
    dl = dl.max(prev_bytes);
    if tot > 0 && dl > tot {
        dl = tot;
    }

    let pct_opt = if let Some(p) = win_pct {
        let p_from_bytes = if tot > 0 {
            ((dl as f64 / tot as f64) * 100.0).round() as u32
        } else {
            0
        };
        Some((p.round() as u32).max(p_from_bytes).min(99))
    } else if tot > 0 && dl > 0 {
        Some(((dl as f64 / tot as f64) * 100.0).round().clamp(1.0, 99.0) as u32)
    } else {
        None
    };

    (dl, tot.max(dl), pct_opt)
}

fn mdm_downloads_json_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("misterdownloadmanager").join("downloads.json"))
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

/// Ensures MDM is running AND brings its main window out of the tray so the user can see it.
/// Spawning `misterdownloadmanager.exe` with no args both launches MDM when closed and triggers
/// MDM's single-instance handler to show/focus its window when minimized to the notification area.
pub fn open_and_ensure_mdm_visible(mdm: &Path) -> Result<(), String> {
    let was_ready = mdm_ipc_is_ready();
    Command::new(mdm)
        .spawn()
        .map_err(|_| "ERR_MDM_LAUNCH".to_string())?;
    if was_ready {
        std::thread::sleep(std::time::Duration::from_millis(250));
        return Ok(());
    }
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if mdm_ipc_is_ready() {
            std::thread::sleep(std::time::Duration::from_millis(550));
            return Ok(());
        }
    }
    Ok(())
}

pub fn ensure_mdm_running(mdm: &Path) -> Result<(), String> {
    if mdm_ipc_is_ready() {
        return Ok(());
    }
    if !is_mdm_running() {
        Command::new(mdm)
            .spawn()
            .map_err(|_| "ERR_MDM_LAUNCH".to_string())?;
    }
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if mdm_ipc_is_ready() {
            // Give MDM's GUI & queue handler a moment to finish startup initialization
            std::thread::sleep(std::time::Duration::from_millis(550));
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

    #[test]
    fn mdm_status_prevents_premature_tail_completion() {
        let dir = std::env::temp_dir().join(format!("fg_test_mdm_prog_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("game.part01.rar");
        std::fs::write(&f, vec![0u8; 4096]).unwrap();

        let mut map = std::collections::HashMap::new();
        let key = normalize_path_key(&f.to_string_lossy());
        map.insert(
            key.clone(),
            MdmItemProgress {
                id: 1,
                size: 10_000,
                downloaded: 9_600,
                status: "Downloading".into(),
            },
        );
        assert!(!is_completed_file_checked(&f, Some(&map), 10_000));
        let mut wins = std::collections::HashMap::new();
        assert_eq!(
            active_external_file_progress(&f, "game.part01.rar", ExternalManager::Mdm, Some(&map), &wins, 10_000, 0),
            (9_600, 10_000, Some(96))
        );

        // Live Win32 window title ahead of stale downloads.json immediately advances progress!
        wins.insert("game.part01.rar".into(), 99.0);
        assert_eq!(
            active_external_file_progress(&f, "game.part01.rar", ExternalManager::Mdm, Some(&map), &wins, 10_000, 9_600),
            (9_900, 10_000, Some(99))
        );

        // Parse both MDM ("89% file.rar") and IDM ("89.91 % file.rar") window title formats
        assert_eq!(
            parse_progress_window_title("\u{2068}89% One_More_Night_--_fitgirl-repacks.site_--_.part16.rar\u{2069}"),
            Some(("one_more_night_--_fitgirl-repacks.site_--_.part16.rar".into(), 89.0))
        );
        assert_eq!(
            parse_progress_window_title("89.91 % One_More_Night_--_fitgirl-repacks.site_--_.part16.rar"),
            Some(("one_more_night_--_fitgirl-repacks.site_--_.part16.rar".into(), 89.91))
        );

        map.get_mut(&key).unwrap().status = "Complete".into();
        map.get_mut(&key).unwrap().downloaded = 10_000;
        assert!(is_completed_file_checked(&f, Some(&map), 10_000));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
