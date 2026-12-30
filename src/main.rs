#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod downloader;
mod idm;
mod paste;
mod resolver;

use downloader::{
    build_download_client, download_file_segmented, format_speed, partial_download_progress,
    probe_content_length, ActiveFileProgress, AdaptiveController, DownloadOutcome,
    SegmentedDownloadJob,
};

use idm::{
    ensure_mdm_running, file_already_downloaded, file_signature, find_idm, find_mdm, format_bytes,
    get_free_disk_space, get_idm_queue_concurrency, get_mdm_queue_concurrency, idm_open_app,
    is_completed_file, is_mdm_running, mdm_open_app, set_idm_queue_concurrency,
    set_mdm_queue_concurrency_if_idle, ExternalManager,
};
use paste::{
    classify_link, infer_title, load_links_from_source, sanitize_filename, Link, LinkClassification,
};
use resolver::{resolve_direct_http_one, DirectResult, ResolveCache, WebviewResolver};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, State, Theme};

// --------------------------------------------------------------------------- Settings & DTOs

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSettings {
    #[serde(default = "default_theme")]
    theme: String,
    #[serde(default = "default_lang")]
    lang: String,
    #[serde(default)]
    lang_prompted: bool,
    #[serde(default)]
    save_dir: String,
    #[serde(default)]
    idm_path: String,
    #[serde(default)]
    mdm_path: String,
    #[serde(default = "default_true")]
    skip_existing: bool,
    #[serde(default = "default_true")]
    game_subfolder: bool,
    #[serde(default)]
    simultaneous: Option<u32>,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default = "default_engine")]
    engine: String,
    #[serde(default = "default_true")]
    auto_concurrency: bool,
}

fn default_theme() -> String { "dark".into() }
fn default_lang() -> String { "en".into() }
fn default_mode() -> String { "batch".into() }
fn default_engine() -> String { "builtin".into() }
fn default_true() -> bool { true }

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            lang: default_lang(),
            lang_prompted: false,
            save_dir: String::new(),
            idm_path: String::new(),
            mdm_path: String::new(),
            skip_existing: true,
            game_subfolder: true,
            simultaneous: None,
            mode: default_mode(),
            engine: default_engine(),
            auto_concurrency: true,
        }
    }
}

fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Fitgirl Downloads")
}

fn settings_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FitgirlGrabber")
        .join("settings.json")
}

fn legacy_settings_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FitgirlLinkGrabberIDM")
        .join("settings.json")
}

fn load_settings() -> PersistedSettings {
    let p = settings_file_path();
    let src = if p.is_file() { p } else { legacy_settings_file_path() };
    std::fs::read_to_string(src)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_json_atomic(path: &Path, json: &str) {
    static IO_LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    let _guard = IO_LOCK.get_or_init(|| Mutex::new(())).lock();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::write(path, json);
        let _ = std::fs::remove_file(&tmp);
    }
}

fn save_settings(s: &PersistedSettings) {
    if let Ok(json) = serde_json::to_string_pretty(s) {
        write_json_atomic(&settings_file_path(), &json);
    }
}

fn history_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FitgirlGrabber")
        .join("history.json")
}

fn legacy_history_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FitgirlLinkGrabberIDM")
        .join("history.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryEntry {
    title: String,
    source: String,
    file_count: usize,
    timestamp: u64,
}

fn load_history() -> Vec<HistoryEntry> {
    let p = history_file_path();
    let src = if p.is_file() { p } else { legacy_history_file_path() };
    std::fs::read_to_string(src)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_history(entries: &[HistoryEntry]) {
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        write_json_atomic(&history_file_path(), &json);
    }
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn clean_path(raw: &str) -> PathBuf {
    let c = raw.trim().trim_matches(&['"', '\''][..]);
    if c.is_empty() {
        default_download_dir()
    } else {
        PathBuf::from(c)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemSnapshot {
    idx: usize,
    filename: String,
    url: String,
    category: String,
    tag: String,
    label: String,
    exists: bool,
    size_bytes: u64,
    status: String,
    status_kind: String,
    percent: u32,
    speed_text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SizesPayload {
    sizes: Vec<(usize, u64)>,
    estimated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateSnapshot {
    theme: String,
    lang: String,
    lang_prompted: bool,
    save_dir: String,
    effective_save_dir: String,
    free_space_bytes: u64,
    free_space_text: String,
    size_estimated: bool,
    game_subfolder: bool,
    simultaneous: u32,
    auto_concurrency: bool,
    active_parallel: usize,
    engine: String,
    idm_found: bool,
    mdm_found: bool,
    skip_existing: bool,
    mode: String,
    title: String,
    source_desc: String,
    items: Vec<ItemSnapshot>,
    history: Vec<HistoryEntry>,
    busy: bool,
    monitoring: bool,
    finished_ok: bool,
    can_skip_wait: bool,
    verification_prompt: bool,
    progress_done: usize,
    progress_total: usize,
    batch_downloaded: usize,
    batch_total: usize,
    batch_size_text: String,
    batch_percent: u32,
    speed_text: String,
    queued_count: usize,
    failed_count: usize,
    failed_indices: Vec<usize>,
    status_text: String,
    eta_text: String,
    logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressPayload {
    busy: bool,
    monitoring: bool,
    finished_ok: bool,
    can_skip_wait: bool,
    verification_prompt: bool,
    progress_done: usize,
    progress_total: usize,
    batch_downloaded: usize,
    batch_total: usize,
    batch_size_text: String,
    batch_percent: u32,
    speed_text: String,
    active_parallel: usize,
    queued_count: usize,
    failed_count: usize,
    failed_indices: Vec<usize>,
    status_text: String,
    eta_text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DonePayload {
    #[serde(flatten)]
    progress: ProgressPayload,
    error: Option<String>,
    cancelled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RowEvent {
    idx: usize,
    status: String,
    status_kind: String,
    percent: u32,
    speed_text: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    theme: Option<String>,
    lang: Option<String>,
    lang_prompted: Option<bool>,
    save_dir: Option<String>,
    skip_existing: Option<bool>,
    game_subfolder: Option<bool>,
    simultaneous: Option<u32>,
    auto_concurrency: Option<bool>,
    engine: Option<String>,
    mode: Option<String>,
}

// --------------------------------------------------------------------------- Shared App State

#[derive(Debug, Clone)]
struct NavSession {
    links: Vec<Link>,
    categories: Vec<LinkClassification>,
    title: String,
    source_desc: String,
    item_sizes: HashMap<usize, u64>,
    item_sizes_estimated: bool,
    row_status: HashMap<usize, (String, String)>,
    failed_indices: Vec<usize>,
    status_text: String,
    selected_indices: Vec<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct NavResult {
    moved: bool,
    state: StateSnapshot,
    selected_indices: Option<Vec<usize>>,
}

struct InnerState {
    theme: String,
    lang: String,
    lang_prompted: bool,
    save_dir: String,
    idm_path: String,
    mdm_path: String,
    skip_existing: bool,
    game_subfolder: bool,
    simultaneous: u32,
    auto_concurrency: bool,
    active_parallel: usize,
    engine: String,
    mode: String,

    links: Vec<Link>,
    categories: Vec<LinkClassification>,
    title: String,
    source_desc: String,
    item_sizes: HashMap<usize, u64>,
    item_sizes_estimated: bool,
    history: Vec<HistoryEntry>,
    row_status: HashMap<usize, (String, String)>,
    row_progress: HashMap<usize, (u32, String)>,
    failed_indices: Vec<usize>,
    nav_back_stack: Vec<Option<NavSession>>,
    nav_forward_stack: Vec<Option<NavSession>>,

    busy: bool,
    monitoring: bool,
    finished_ok: bool,
    can_skip_wait: bool,
    verification_prompt: bool,
    pending_verify_indices: Vec<usize>,
    progress_done: usize,
    progress_total: usize,
    batch_downloaded: usize,
    batch_total: usize,
    batch_bytes: u64,
    batch_total_bytes: u64,
    batch_percent: u32,
    speed_text: String,
    queued_count: usize,
    failed_count: usize,
    status_text: String,
    eta_text: String,
    run_started_at: Option<Instant>,
    logs: Vec<String>,
}

impl InnerState {
    fn new() -> Self {
        let s = load_settings();
        let theme = if s.theme == "light" { "light" } else { "dark" }.to_string();
        let lang = if s.lang == "th" { "th" } else { "en" }.to_string();
        let mode = if s.mode == "live" { "live" } else { "batch" }.to_string();
        let engine = match s.engine.as_str() {
            "idm" => "idm",
            "mdm" => "mdm",
            _ => "builtin",
        }
        .to_string();
        let simultaneous = s
            .simultaneous
            .map(|v| v.clamp(1, 5))
            .unwrap_or_else(|| get_idm_queue_concurrency(2));
        let save_dir = clean_path(&s.save_dir).to_string_lossy().to_string();

        Self {
            theme,
            lang,
            lang_prompted: s.lang_prompted,
            save_dir,
            idm_path: s.idm_path,
            mdm_path: s.mdm_path,
            skip_existing: s.skip_existing,
            game_subfolder: s.game_subfolder,
            simultaneous,
            auto_concurrency: s.auto_concurrency,
            active_parallel: 0,
            engine,
            mode,
            links: Vec::new(),
            categories: Vec::new(),
            title: String::new(),
            source_desc: String::new(),
            item_sizes: HashMap::new(),
            item_sizes_estimated: false,
            history: load_history(),
            row_status: HashMap::new(),
            row_progress: HashMap::new(),
            failed_indices: Vec::new(),
            nav_back_stack: Vec::new(),
            nav_forward_stack: Vec::new(),
            busy: false,
            monitoring: false,
            finished_ok: false,
            can_skip_wait: false,
            verification_prompt: false,
            pending_verify_indices: Vec::new(),
            progress_done: 0,
            progress_total: 0,
            batch_downloaded: 0,
            batch_total: 0,
            batch_bytes: 0,
            batch_total_bytes: 0,
            batch_percent: 0,
            speed_text: String::new(),
            queued_count: 0,
            failed_count: 0,
            status_text: "Ready".into(),
            eta_text: String::new(),
            run_started_at: None,
            logs: Vec::new(),
        }
    }

    fn capture_nav_session(&self, selected_indices: Vec<usize>) -> Option<NavSession> {
        if self.links.is_empty() {
            return None;
        }
        Some(NavSession {
            links: self.links.clone(),
            categories: self.categories.clone(),
            title: self.title.clone(),
            source_desc: self.source_desc.clone(),
            item_sizes: self.item_sizes.clone(),
            item_sizes_estimated: self.item_sizes_estimated,
            row_status: self.row_status.clone(),
            failed_indices: self.failed_indices.clone(),
            status_text: self.status_text.clone(),
            selected_indices,
        })
    }

    fn apply_nav_session(&mut self, entry: Option<NavSession>) -> Option<Vec<usize>> {
        self.monitoring = false;
        self.finished_ok = false;
        self.verification_prompt = false;
        self.pending_verify_indices.clear();
        self.progress_done = 0;
        self.progress_total = 0;
        self.batch_downloaded = 0;
        self.batch_total = 0;
        self.batch_bytes = 0;
        self.batch_total_bytes = 0;
        self.batch_percent = 0;
        self.speed_text.clear();
        self.active_parallel = 0;
        self.row_progress.clear();
        self.queued_count = 0;
        self.failed_count = 0;
        self.eta_text.clear();

        if let Some(sess) = entry {
            self.links = sess.links;
            self.categories = sess.categories;
            self.title = sess.title;
            self.source_desc = sess.source_desc;
            self.item_sizes = sess.item_sizes;
            self.item_sizes_estimated = sess.item_sizes_estimated;
            self.row_status = sess.row_status;
            self.failed_indices = sess.failed_indices;
            self.failed_count = self.failed_indices.len();
            self.status_text = sess.status_text;
            Some(sess.selected_indices)
        } else {
            self.links.clear();
            self.categories.clear();
            self.title.clear();
            self.source_desc.clear();
            self.item_sizes.clear();
            self.item_sizes_estimated = false;
            self.row_status.clear();
            self.failed_indices.clear();
            self.status_text = "Ready".into();
            None
        }
    }

    fn seed_sizes_from_disk_and_repack(&mut self, repack_bytes: Option<u64>) {
        let eff_dir = self.effective_save_dir();
        let has_dir = eff_dir.is_dir();
        let mut exact_indices: HashSet<usize> = HashSet::new();
        let mut known_part_size: Option<u64> = None;

        let main_part_indices: Vec<usize> = self
            .links
            .iter()
            .enumerate()
            .filter(|(i, l)| {
                self.categories.get(*i).is_some_and(|c| c.category == "main")
                    && l.filename.to_lowercase().contains(".part")
            })
            .map(|(i, _)| i)
            .collect();
        let last_main_part = main_part_indices.last().copied();

        if has_dir {
            for (idx, link) in self.links.iter().enumerate() {
                if file_already_downloaded(&eff_dir, &link.filename) {
                    let target = eff_dir.join(sanitize_filename(&link.filename, "download"));
                    if let Ok(m) = std::fs::metadata(&target) {
                        if m.len() > 0 {
                            self.item_sizes.insert(idx, m.len());
                            exact_indices.insert(idx);
                            if known_part_size.is_none()
                                && main_part_indices.contains(&idx)
                                && Some(idx) != last_main_part
                            {
                                known_part_size = Some(m.len());
                            }
                        }
                    }
                } else if let Some((_, tot)) = partial_download_progress(&eff_dir, &link.filename) {
                    if tot > 0 {
                        self.item_sizes.insert(idx, tot);
                        exact_indices.insert(idx);
                        if known_part_size.is_none()
                            && main_part_indices.contains(&idx)
                            && Some(idx) != last_main_part
                        {
                            known_part_size = Some(tot);
                        }
                    }
                }
            }
        }

        if let Some(part_sz) = known_part_size {
            let mut estimated_any = false;
            for &idx in &main_part_indices {
                if !exact_indices.contains(&idx) {
                    let sz = if Some(idx) == last_main_part && main_part_indices.len() > 1 {
                        part_sz / 2
                    } else {
                        part_sz
                    };
                    self.item_sizes.insert(idx, sz);
                    estimated_any = true;
                }
            }
            self.item_sizes_estimated = estimated_any;
            return;
        }

        if let Some(total_repack) = repack_bytes {
            let main_indices: Vec<usize> = self
                .categories
                .iter()
                .enumerate()
                .filter(|(_, c)| c.category == "main")
                .map(|(i, _)| i)
                .collect();
            if !main_indices.is_empty() {
                let per_file = (total_repack / main_indices.len() as u64).max(1);
                let rem = total_repack.saturating_sub(per_file * main_indices.len() as u64);
                for (pos, &idx) in main_indices.iter().enumerate() {
                    if !exact_indices.contains(&idx) {
                        let add = if pos == 0 { rem } else { 0 };
                        self.item_sizes.insert(idx, per_file + add);
                    }
                }
                self.item_sizes_estimated = true;
            }
        }
    }

    fn sync_folder_status(&mut self) {
        enum DiskFileState {
            Complete,
            Partial(u64, u64),
            Missing,
        }

        if self.busy || self.links.is_empty() {
            return;
        }
        let eff_dir = self.effective_save_dir();
        let has_dir = eff_dir.is_dir();
        let statuses: Vec<(usize, DiskFileState)> = self
            .links
            .iter()
            .enumerate()
            .map(|(idx, link)| {
                if !has_dir {
                    (idx, DiskFileState::Missing)
                } else if file_already_downloaded(&eff_dir, &link.filename) {
                    (idx, DiskFileState::Complete)
                } else if let Some((done, tot)) = partial_download_progress(&eff_dir, &link.filename) {
                    (idx, DiskFileState::Partial(done, tot))
                } else {
                    (idx, DiskFileState::Missing)
                }
            })
            .collect();
        for (idx, disk_state) in statuses {
            match disk_state {
                DiskFileState::Complete => {
                    self.row_status.insert(idx, ("Downloaded".into(), "exists".into()));
                    self.row_progress.insert(idx, (100, String::new()));
                }
                DiskFileState::Partial(done, tot) => {
                    let pct = ((done as f64 / tot.max(1) as f64) * 100.0).round().clamp(1.0, 99.0) as u32;
                    self.row_status.insert(idx, ("Paused".into(), "exists".into()));
                    self.row_progress.insert(idx, (pct, String::new()));
                }
                DiskFileState::Missing => {
                    if self
                        .row_status
                        .get(&idx)
                        .is_some_and(|(s, _)| s == "Downloaded" || s == "Completed" || s == "Paused")
                    {
                        self.row_status.remove(&idx);
                        self.row_progress.remove(&idx);
                    }
                }
            }
        }
        self.seed_sizes_from_disk_and_repack(None);
    }

    fn persist(&self) {
        save_settings(&PersistedSettings {
            theme: self.theme.clone(),
            lang: self.lang.clone(),
            lang_prompted: self.lang_prompted,
            save_dir: self.save_dir.clone(),
            idm_path: self.idm_path.clone(),
            mdm_path: self.mdm_path.clone(),
            skip_existing: self.skip_existing,
            game_subfolder: self.game_subfolder,
            simultaneous: Some(self.simultaneous),
            mode: self.mode.clone(),
            engine: self.engine.clone(),
            auto_concurrency: self.auto_concurrency,
        });
    }

    fn effective_save_dir(&self) -> PathBuf {
        let base = clean_path(&self.save_dir);
        if !self.game_subfolder || self.title.is_empty() || self.title == "Download Queue" {
            return base;
        }
        let folder = sanitize_filename(&self.title, "");
        if folder.is_empty() {
            return base;
        }
        if base
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(&folder))
        {
            return base;
        }
        base.join(folder)
    }

    fn push_log(&mut self, msg: String) {
        self.logs.push(msg);
        if self.logs.len() > 250 {
            let drain_to = self.logs.len() - 200;
            self.logs.drain(0..drain_to);
        }
    }

    fn update_eta(&self) -> String {
        if self.progress_done == 0 || self.progress_done >= self.progress_total {
            return String::new();
        }
        let Some(started) = self.run_started_at else {
            return String::new();
        };
        let elapsed = started.elapsed().as_secs_f64().max(0.01);
        let rate = self.progress_done as f64 / elapsed;
        let rem = ((self.progress_total - self.progress_done) as f64 / rate).round() as u64;
        if rem > 86400 {
            return String::new();
        }
        let mins = rem / 60;
        let secs = rem % 60;
        let hrs = mins / 60;
        let mins = mins % 60;
        if hrs > 0 {
            format!("~{hrs}h {mins:02}m left")
        } else if mins > 0 {
            format!("~{mins}m {secs:02}s left")
        } else {
            format!("~{secs}s left")
        }
    }

    fn formatted_batch_size(&self) -> String {
        if self.batch_total_bytes > 0 && self.batch_bytes > 0 {
            format!("{} / {}", format_bytes(self.batch_bytes), format_bytes(self.batch_total_bytes))
        } else {
            format_bytes(self.batch_bytes)
        }
    }

    fn progress_payload(&self) -> ProgressPayload {
        ProgressPayload {
            busy: self.busy,
            monitoring: self.monitoring,
            finished_ok: self.finished_ok,
            can_skip_wait: self.can_skip_wait,
            verification_prompt: self.verification_prompt,
            progress_done: self.progress_done,
            progress_total: self.progress_total,
            batch_downloaded: self.batch_downloaded,
            batch_total: self.batch_total,
            batch_size_text: self.formatted_batch_size(),
            batch_percent: self.batch_percent,
            speed_text: self.speed_text.clone(),
            active_parallel: self.active_parallel,
            queued_count: self.queued_count,
            failed_count: self.failed_count,
            failed_indices: self.failed_indices.clone(),
            status_text: self.status_text.clone(),
            eta_text: self.eta_text.clone(),
        }
    }

    fn snapshot(&self) -> StateSnapshot {
        let eff_dir = self.effective_save_dir();
        let has_dir = eff_dir.is_dir();
        let items = self
            .links
            .iter()
            .enumerate()
            .map(|(idx, link)| {
                let c = &self.categories[idx];
                let exists = has_dir && file_already_downloaded(&eff_dir, &link.filename);
                let partial = if !exists && has_dir {
                    partial_download_progress(&eff_dir, &link.filename)
                } else {
                    None
                };
                let (st_text, st_kind) = self.row_status.get(&idx).cloned().unwrap_or_else(|| {
                    if exists {
                        ("Downloaded".into(), "exists".into())
                    } else if partial.is_some() {
                        ("Paused".into(), "exists".into())
                    } else {
                        (String::new(), String::new())
                    }
                });
                let (percent, speed_text) = self.row_progress.get(&idx).cloned().unwrap_or_else(|| {
                    if exists {
                        (100, String::new())
                    } else if let Some((done, tot)) = partial {
                        let p = ((done as f64 / tot.max(1) as f64) * 100.0).round().clamp(1.0, 99.0) as u32;
                        (p, String::new())
                    } else {
                        (0, String::new())
                    }
                });
                let size_bytes = self.item_sizes.get(&idx).copied().unwrap_or_else(|| {
                    if exists {
                        std::fs::metadata(eff_dir.join(sanitize_filename(&link.filename, "download")))
                            .map(|m| m.len())
                            .unwrap_or(0)
                    } else if let Some((_, tot)) = partial {
                        tot
                    } else {
                        0
                    }
                });
                ItemSnapshot {
                    idx,
                    filename: link.filename.clone(),
                    url: link.url.clone(),
                    category: c.category.clone(),
                    tag: c.tag_key.clone(),
                    label: c.label.clone(),
                    exists,
                    size_bytes,
                    status: st_text,
                    status_kind: st_kind,
                    percent,
                    speed_text,
                }
            })
            .collect();

        let free_space_bytes = get_free_disk_space(&eff_dir).unwrap_or(0);
        let free_space_text = if free_space_bytes > 0 {
            format_bytes(free_space_bytes)
        } else {
            String::new()
        };

        let logs_slice = if self.logs.len() > 80 {
            self.logs[self.logs.len() - 80..].to_vec()
        } else {
            self.logs.clone()
        };

        StateSnapshot {
            theme: self.theme.clone(),
            lang: self.lang.clone(),
            lang_prompted: self.lang_prompted,
            save_dir: self.save_dir.clone(),
            effective_save_dir: eff_dir.to_string_lossy().to_string(),
            free_space_bytes,
            free_space_text,
            size_estimated: self.item_sizes_estimated,
            game_subfolder: self.game_subfolder,
            simultaneous: self.simultaneous,
            auto_concurrency: self.auto_concurrency,
            active_parallel: self.active_parallel,
            engine: self.engine.clone(),
            idm_found: find_idm(&self.idm_path).is_ok(),
            mdm_found: find_mdm(&self.mdm_path).is_ok(),
            skip_existing: self.skip_existing,
            mode: self.mode.clone(),
            title: self.title.clone(),
            source_desc: self.source_desc.clone(),
            items,
            history: self.history.clone(),
            busy: self.busy,
            monitoring: self.monitoring,
            finished_ok: self.finished_ok,
            can_skip_wait: self.can_skip_wait,
            verification_prompt: self.verification_prompt,
            progress_done: self.progress_done,
            progress_total: self.progress_total,
            batch_downloaded: self.batch_downloaded,
            batch_total: self.batch_total,
            batch_size_text: self.formatted_batch_size(),
            batch_percent: self.batch_percent,
            speed_text: self.speed_text.clone(),
            queued_count: self.queued_count,
            failed_count: self.failed_count,
            failed_indices: self.failed_indices.clone(),
            status_text: self.status_text.clone(),
            eta_text: self.eta_text.clone(),
            logs: logs_slice,
        }
    }
}

struct SharedApp {
    inner: Mutex<InnerState>,
    http: reqwest::Client,
    dl_http: reqwest::Client,
    cache: ResolveCache,
    cancel: Arc<AtomicBool>,
    monitor_stop: Arc<AtomicBool>,
    skip_wait: Arc<AtomicBool>,
    session_gen: Arc<AtomicU64>,
}

impl SharedApp {
    fn new() -> Self {
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(12)
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .expect("HTTP client build");

        Self {
            inner: Mutex::new(InnerState::new()),
            http,
            dl_http: build_download_client(),
            cache: ResolveCache::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            monitor_stop: Arc::new(AtomicBool::new(false)),
            skip_wait: Arc::new(AtomicBool::new(false)),
            session_gen: Arc::new(AtomicU64::new(1)),
        }
    }

    fn record_exact_file_size(&self, app: &AppHandle, idx: usize, bytes: u64, propagate_parts: bool) {
        if bytes == 0 {
            return;
        }
        let payload = {
            let Ok(mut st) = self.inner.lock() else { return };
            if idx >= st.links.len() {
                return;
            }
            let mut updates: Vec<(usize, u64)> = Vec::new();
            if st.item_sizes.get(&idx).copied() != Some(bytes) {
                st.item_sizes.insert(idx, bytes);
                updates.push((idx, bytes));
            }
            if propagate_parts && st.links[idx].filename.to_lowercase().contains(".part") {
                let main_parts: Vec<usize> = st
                    .links
                    .iter()
                    .enumerate()
                    .filter(|(i, l)| {
                        st.categories.get(*i).is_some_and(|c| c.category == "main")
                            && l.filename.to_lowercase().contains(".part")
                    })
                    .map(|(i, _)| i)
                    .collect();
                let last_part = main_parts.last().copied();
                if main_parts.contains(&idx) && Some(idx) != last_part {
                    for &p_idx in &main_parts {
                        if p_idx == idx {
                            continue;
                        }
                        if st.item_sizes.get(&p_idx).copied().unwrap_or(0) == 0 || st.item_sizes_estimated {
                            let val = if Some(p_idx) == last_part && main_parts.len() > 1 {
                                bytes / 2
                            } else {
                                bytes
                            };
                            if st.item_sizes.get(&p_idx).copied() != Some(val) {
                                st.item_sizes.insert(p_idx, val);
                                updates.push((p_idx, val));
                            }
                        }
                    }
                    st.item_sizes_estimated = true;
                }
            }
            if updates.is_empty() {
                return;
            }
            SizesPayload {
                sizes: updates,
                estimated: st.item_sizes_estimated,
            }
        };
        let _ = app.emit("sizes", payload);
    }

    fn emit_log(&self, app: &AppHandle, msg: impl Into<String>) {
        let msg = msg.into();
        if let Ok(mut st) = self.inner.lock() {
            st.push_log(msg.clone());
        }
        let _ = app.emit("log", serde_json::json!({ "message": msg }));
    }

    fn emit_row(&self, app: &AppHandle, idx: usize, status: &str, kind: &str) {
        let pct = if kind == "done" { 100 } else { 0 };
        self.emit_row_progress(app, idx, status, kind, pct, "");
    }

    fn emit_row_progress(
        &self,
        app: &AppHandle,
        idx: usize,
        status: &str,
        kind: &str,
        percent: u32,
        speed_text: &str,
    ) {
        if let Ok(mut st) = self.inner.lock() {
            st.row_status.insert(idx, (status.to_string(), kind.to_string()));
            st.row_progress.insert(idx, (percent, speed_text.to_string()));
        }
        let _ = app.emit(
            "row",
            RowEvent {
                idx,
                status: status.to_string(),
                status_kind: kind.to_string(),
                percent,
                speed_text: speed_text.to_string(),
            },
        );
    }

    fn emit_progress(&self, app: &AppHandle) {
        if let Ok(st) = self.inner.lock() {
            let _ = app.emit("progress", st.progress_payload());
        }
    }

    fn scan_completed(&self, save_dir: &Path, batch_indices: &[usize]) -> (usize, u64) {
        let links: Vec<(usize, String)> = {
            let st = self.inner.lock().unwrap();
            batch_indices
                .iter()
                .filter_map(|&idx| st.links.get(idx).map(|l| (idx, l.filename.clone())))
                .collect()
        };
        let mut done = 0usize;
        let mut bytes = 0u64;
        for (_, fname) in links {
            let target = save_dir.join(sanitize_filename(&fname, "download"));
            if is_completed_file(&target) {
                if let Ok(meta) = std::fs::metadata(&target) {
                    done += 1;
                    bytes += meta.len();
                }
            }
        }
        (done, bytes)
    }
}

fn sync_window_theme(app: &AppHandle, theme: &str) {
    if let Some(win) = app.get_webview_window("main") {
        let is_light = theme == "light";
        let _ = win.set_theme(Some(if is_light { Theme::Light } else { Theme::Dark }));
        let bg = if is_light {
            Color(246, 248, 251, 255)
        } else {
            Color(6, 6, 9, 255)
        };
        let _ = win.set_background_color(Some(bg));
    }
}

// --------------------------------------------------------------------------- Download Pipelines

struct RunContext {
    shared: Arc<SharedApp>,
    app: AppHandle,
    work_items: Vec<(usize, Link)>,
    all_batch_indices: Vec<usize>,
    save_dir: PathBuf,
    skipped_existing: usize,
    allow_browser: bool,
}

fn launch_download_task(
    shared: Arc<SharedApp>,
    app: AppHandle,
    indices: Vec<usize>,
    allow_browser: bool,
) -> Result<StateSnapshot, String> {
    shared.monitor_stop.store(true, Ordering::SeqCst);

    let (work_items, all_valid, ext_mgr_opt, save_dir, engine, mode, skipped_existing, already_bytes, simultaneous, auto_conc, known_part_size) = {
        let mut st = shared.inner.lock().unwrap();
        if st.busy {
            return Err("ERR_BUSY".into());
        }
        let mut valid: Vec<usize> = indices
            .into_iter()
            .filter(|&i| i < st.links.len())
            .collect();
        valid.sort_unstable();
        valid.dedup();
        if valid.is_empty() {
            return Err("ERR_NO_SELECTION".into());
        }

        let save_dir = st.effective_save_dir();
        let engine = st.engine.clone();
        let sim = st.simultaneous;
        let ext_mgr_opt = match engine.as_str() {
            "idm" => {
                let p = find_idm(&st.idm_path)?;
                set_idm_queue_concurrency(sim);
                Some((ExternalManager::Idm, p))
            }
            "mdm" => {
                let p = find_mdm(&st.mdm_path)?;
                set_mdm_queue_concurrency_if_idle(sim);
                Some((ExternalManager::Mdm, p))
            }
            _ => None,
        };
        std::fs::create_dir_all(&save_dir)
            .map_err(|_| "ERR_FOLDER_CREATE".to_string())?;

        let mut work = Vec::new();
        let mut already_bytes = 0u64;
        let mut skipped = 0usize;
        for &idx in &valid {
            let link = st.links[idx].clone();
            if st.skip_existing && file_already_downloaded(&save_dir, &link.filename) {
                skipped += 1;
                if let Ok(m) = std::fs::metadata(save_dir.join(&link.filename)) {
                    already_bytes += m.len();
                }
                st.row_status.insert(idx, ("Downloaded".into(), "exists".into()));
                st.row_progress.insert(idx, (100, String::new()));
            } else {
                work.push((idx, link));
                st.row_status.insert(idx, ("Waiting".into(), "exists".into()));
            }
        }
        if work.is_empty() {
            return Err(format!("ERR_ALL_DOWNLOADED:{skipped}"));
        }

        st.persist();
        st.busy = true;
        st.monitoring = false;
        st.finished_ok = false;
        st.verification_prompt = false;
        st.pending_verify_indices.clear();
        st.can_skip_wait = false;
        st.failed_indices.clear();
        st.progress_done = 0;
        st.progress_total = work.len();
        st.batch_total = valid.len();
        st.batch_downloaded = skipped;
        st.batch_bytes = already_bytes;
        st.batch_total_bytes = 0;
        st.batch_percent = ((skipped as f64 / valid.len().max(1) as f64) * 100.0).round() as u32;
        st.speed_text.clear();
        st.active_parallel = 0;
        st.queued_count = 0;
        st.failed_count = 0;
        st.run_started_at = Some(Instant::now());
        st.status_text = format!("Getting download links ({} files)...", work.len());
        st.eta_text.clear();

        let auto_conc = st.auto_concurrency;
        let mode = st.mode.clone();
        let known_part_size = work
            .first()
            .and_then(|(idx, _)| st.item_sizes.get(idx).copied())
            .unwrap_or(0);
        st.push_log(format!(
            "Starting {} ({}): {} files -> {}",
            if engine == "builtin" {
                "Built-in Engine".to_string()
            } else {
                let mgr_name = if engine == "mdm" { "MDM" } else { "IDM" };
                if mode == "live" {
                    format!("{mgr_name} Fresh Links")
                } else {
                    format!("{mgr_name} Fast")
                }
            },
            if engine == "builtin" && auto_conc {
                "Auto".into()
            } else {
                format!("{sim} at once")
            },
            work.len(),
            save_dir.display()
        ));

        (work, valid, ext_mgr_opt, save_dir, engine, mode, skipped, already_bytes, sim, auto_conc, known_part_size)
    };

    shared.cancel.store(false, Ordering::SeqCst);
    shared.skip_wait.store(false, Ordering::SeqCst);

    let snap = shared.inner.lock().unwrap().snapshot();
    let _ = app.emit("state", &snap);

    tauri::async_runtime::spawn(async move {
        let ctx = RunContext {
            shared,
            app,
            work_items,
            all_batch_indices: all_valid,
            save_dir,
            skipped_existing,
            allow_browser,
        };
        if engine == "builtin" {
            run_builtin_mode(ctx, already_bytes, auto_conc, simultaneous, known_part_size).await;
        } else if let Some((mgr, exe_path)) = ext_mgr_opt {
            if mode == "live" {
                run_live_mode(ctx, mgr, exe_path, simultaneous).await;
            } else if mgr == ExternalManager::Mdm
                && is_mdm_running()
                && get_mdm_queue_concurrency(3) != simultaneous
            {
                // MDM is already running with a different Main Queue concurrency than requested:
                // resolve all links fast in parallel, then feed exact `simultaneous` active slots into MDM!
                run_fast_managed_mdm(ctx, exe_path, simultaneous).await;
            } else {
                run_fast_mode(ctx, mgr, exe_path).await;
            }
        }
    });

    Ok(snap)
}

fn format_eta_secs(secs: u64) -> String {
    if secs == 0 || secs > 86400 {
        return String::new();
    }
    let hrs = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hrs > 0 {
        format!("~{hrs}h {mins:02}m left")
    } else if mins > 0 {
        format!("~{mins}m {rem:02}s left")
    } else {
        format!("~{rem}s left")
    }
}

async fn run_builtin_mode(
    ctx: RunContext,
    already_bytes: u64,
    auto_concurrency: bool,
    simultaneous: u32,
    known_part_size: u64,
) {
    let RunContext {
        shared,
        app,
        work_items,
        all_batch_indices,
        save_dir,
        skipped_existing,
        allow_browser,
    } = ctx;
    struct RunningSlot {
        idx: usize,
        filename: String,
        progress: Arc<ActiveFileProgress>,
        last_bytes: u64,
        ema_bps: f64,
        size_reported: bool,
    }

    let total_work = work_items.len();
    let total_batch = all_batch_indices.len().max(1);
    let adaptive = Arc::new(AdaptiveController::new_with_hint(
        auto_concurrency,
        simultaneous,
        known_part_size,
    ));

    // When Tier-2 WebView2 verification is approved, open WebView2 once and resolve links in fast waves
    // on-demand so downloads begin immediately instead of waiting for 100+ links upfront!
    let mut wv_opt: Option<WebviewResolver> = None;
    let mut pre_resolved: HashMap<usize, String> = HashMap::new();
    let mut wv_cursor = 0usize;
    if allow_browser {
        let any_ff = work_items
            .iter()
            .any(|(_, l)| !l.file_id.is_empty() && shared.cache.get(&l.file_id).is_none());
        if any_ff {
            match WebviewResolver::open(&app).await {
                Ok(wv) => wv_opt = Some(wv),
                Err(e) => {
                    finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                    return;
                }
            }
        }
    }

    let mut next_pos = 0usize;
    let mut completed_count = skipped_existing;
    let mut completed_bytes = already_bytes;
    let mut known_size_sum: u64 = 0;
    let mut known_size_count: u64 = 0;
    let mut active_slots: HashMap<usize, RunningSlot> = HashMap::new();
    let mut join_set: tokio::task::JoinSet<(usize, String, DownloadOutcome)> = tokio::task::JoinSet::new();
    let mut cancelled = false;
    let mut verify_pending = false;
    let mut last_tick = Instant::now();

    loop {
        if shared.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        // Speculative Tail Pre-Start: if an active file has < 6s left or >= 82% done,
        // open 1 overlap slot so the next file's TCP connections warm up BEFORE the current file ends!
        let tail_bonus = usize::from(active_slots.values().any(|s| s.progress.ready_for_tail_overlap()));
        let target_files = adaptive.target_files();
        let effective_limit = (target_files + tail_bonus).min(5);

        // If verification was requested while other downloads were running, wait cleanly for active slots
        if verify_pending && active_slots.is_empty() && next_pos < total_work {
            let remaining: Vec<usize> = work_items[next_pos..].iter().map(|(i, _)| *i).collect();
            for &r_idx in &remaining {
                shared.emit_row(&app, r_idx, "Verify needed", "active");
            }
            if let Some(wv) = wv_opt.take() {
                wv.close();
            }
            pause_for_verification(&shared, &app, remaining);
            return;
        }

        let slots_needed = if verify_pending {
            0
        } else {
            effective_limit.saturating_sub(active_slots.len()).min(total_work - next_pos)
        };

        if slots_needed > 0 {
            // If using WebView2, resolve a compact wave ahead if our pre_resolved buffer needs entries
            if allow_browser {
                let need_more_wv = (next_pos..(next_pos + slots_needed)).any(|p| {
                    let (idx, link) = &work_items[p];
                    !link.file_id.is_empty()
                        && !pre_resolved.contains_key(idx)
                        && shared.cache.get(&link.file_id).is_none()
                });
                if need_more_wv {
                    if let Some(wv) = wv_opt.as_mut() {
                        wv_cursor = wv_cursor.max(next_pos);
                        let wave_len = if wv_cursor == 0 {
                            (effective_limit + 2).max(4)
                        } else {
                            (wv.adaptive_concurrency * 2).max(6)
                        };
                        let wave_end = (wv_cursor + wave_len).min(total_work);
                        let wave_slice: Vec<(usize, Link)> = work_items[wv_cursor..wave_end]
                            .iter()
                            .filter(|(idx, l)| {
                                !l.file_id.is_empty()
                                    && !pre_resolved.contains_key(idx)
                                    && shared.cache.get(&l.file_id).is_none()
                            })
                            .cloned()
                            .collect();
                        wv_cursor = wave_end;

                        if !wave_slice.is_empty() {
                            for (idx, _) in &wave_slice {
                                shared.emit_row_progress(&app, *idx, "Getting link…", "active", 0, "");
                            }
                            let links_only: Vec<Link> = wave_slice.iter().map(|(_, l)| l.clone()).collect();
                            let s_cb = shared.clone();
                            let a_cb = app.clone();
                            match wv
                                .resolve_batch(&links_only, &shared.cache, true, &shared.cancel, move |msg| {
                                    if let Ok(mut st) = s_cb.inner.lock() {
                                        st.status_text = msg.to_string();
                                    }
                                    s_cb.emit_progress(&a_cb);
                                })
                                .await
                            {
                                Ok(resolved) => {
                                    for ((idx, _), (direct, _)) in wave_slice.iter().zip(resolved) {
                                        if let Some(u) = direct {
                                            pre_resolved.insert(*idx, u);
                                        }
                                    }
                                }
                                Err(e) => {
                                    if let Some(wv_c) = wv_opt.take() {
                                        wv_c.close();
                                    }
                                    if e == "Cancelled" {
                                        finish_run(&shared, &app, skipped_existing, true, None, None);
                                    } else {
                                        finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                                    }
                                    return;
                                }
                            }
                            if wv_cursor >= total_work {
                                if let Some(wv_c) = wv_opt.take() {
                                    wv_c.close();
                                }
                            }
                        }
                    }
                }
            }

            // Resolve needed Tier-1 HTTP links in PARALLEL when opening multiple slots at once!
            let batch_end = next_pos + slots_needed;
            let mut resolved_batch: Vec<(usize, usize, Link, Result<String, DirectResult>)> =
                Vec::with_capacity(slots_needed);
            let mut http_tasks = tokio::task::JoinSet::new();

            for (pos, (idx, link)) in work_items.iter().enumerate().take(batch_end).skip(next_pos) {
                let idx = *idx;
                let link = link.clone();
                if link.file_id.is_empty() {
                    let u = link.url.clone();
                    resolved_batch.push((pos, idx, link, Ok(u)));
                } else if let Some(u) = pre_resolved.remove(&idx) {
                    resolved_batch.push((pos, idx, link, Ok(u)));
                } else if let Some(c) = shared.cache.get(&link.file_id) {
                    resolved_batch.push((pos, idx, link, Ok(c)));
                } else if allow_browser {
                    resolved_batch.push((pos, idx, link, Err(DirectResult::Failed("Could not resolve link".into()))));
                } else {
                    shared.emit_row_progress(&app, idx, "Getting link…", "active", 0, "");
                    let s_c = shared.clone();
                    http_tasks.spawn(async move {
                        let res = resolve_direct_http_one(&s_c.http, &s_c.cache, &link, &s_c.cancel).await;
                        (pos, idx, link, res)
                    });
                }
            }

            while let Some(joined) = http_tasks.join_next().await {
                if let Ok((pos, idx, link, res)) = joined {
                    match res {
                        DirectResult::Resolved(u) => resolved_batch.push((pos, idx, link, Ok(u))),
                        other => resolved_batch.push((pos, idx, link, Err(other))),
                    }
                }
            }
            // Guarantee strict sequential order so `next_pos` never skips or duplicates an item!
            resolved_batch.sort_by_key(|(pos, _, _, _)| *pos);

            for (_, idx, link, outcome) in resolved_batch {
                if shared.cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                match outcome {
                    Ok(direct_url) => {
                        next_pos += 1;
                        let prog = Arc::new(ActiveFileProgress::new(idx));
                        let fname = link.filename.clone();
                        active_slots.insert(
                            idx,
                            RunningSlot {
                                idx,
                                filename: fname.clone(),
                                progress: prog.clone(),
                                last_bytes: 0,
                                ema_bps: 0.0,
                                size_reported: false,
                            },
                        );
                        shared.emit_row_progress(&app, idx, "Downloading…", "active", 0, "");

                        let client_c = shared.dl_http.clone();
                        let dir_c = save_dir.clone();
                        let adapt_c = adaptive.clone();
                        let cancel_c = shared.cancel.clone();
                        let shared_refresh = shared.clone();
                        let link_refresh = link.clone();
                        let active_hint = target_files.max(active_slots.len());

                        join_set.spawn(async move {
                            let outcome = download_file_segmented(
                                SegmentedDownloadJob {
                                    client: client_c,
                                    initial_url: direct_url,
                                    filename: fname.clone(),
                                    save_dir: dir_c,
                                    active_files_hint: active_hint,
                                    progress: prog,
                                    adaptive: adapt_c,
                                    cancel: cancel_c,
                                },
                                move || {
                                    let s = shared_refresh.clone();
                                    let l = link_refresh.clone();
                                    async move {
                                        if l.file_id.is_empty() {
                                            return Some(l.url.clone());
                                        }
                                        match resolve_direct_http_one(&s.http, &s.cache, &l, &s.cancel).await {
                                            DirectResult::Resolved(fresh) => Some(fresh),
                                            _ => None,
                                        }
                                    }
                                },
                            )
                            .await;
                            (idx, fname, outcome)
                        });
                    }
                    Err(DirectResult::NeedsVerification) => {
                        if active_slots.is_empty() {
                            let remaining: Vec<usize> = work_items[next_pos..].iter().map(|(i, _)| *i).collect();
                            for &r_idx in &remaining {
                                shared.emit_row(&app, r_idx, "Verify needed", "active");
                            }
                            if let Some(wv_c) = wv_opt.take() {
                                wv_c.close();
                            }
                            pause_for_verification(&shared, &app, remaining);
                            return;
                        }
                        verify_pending = true;
                        break;
                    }
                    Err(DirectResult::Cancelled) => {
                        cancelled = true;
                        break;
                    }
                    Err(DirectResult::Failed(err)) => {
                        next_pos += 1;
                        {
                            let mut st = shared.inner.lock().unwrap();
                            st.failed_indices.push(idx);
                            st.failed_count = st.failed_indices.len();
                            st.progress_done += 1;
                        }
                        shared.emit_row(&app, idx, "Failed", "failed");
                        shared.emit_log(&app, format!("Failed {}: {}", link.filename, err));
                        shared.emit_progress(&app);
                    }
                    Err(DirectResult::Resolved(_)) => {}
                }
            }
        }

        if cancelled {
            break;
        }
        if active_slots.is_empty() && next_pos >= total_work {
            break;
        }

        // Wait either for any active file to finish OR 350ms telemetry tick
        tokio::select! {
            Some(joined) = join_set.join_next() => {
                if let Ok((idx, fname, outcome)) = joined {
                    if let Some(slot) = active_slots.remove(&idx) {
                        let sz = slot.progress.total_bytes.load(Ordering::Relaxed);
                        if sz > 0 {
                            known_size_sum += sz;
                            known_size_count += 1;
                        }
                    }
                    match outcome {
                        DownloadOutcome::Completed { bytes } => {
                            completed_count += 1;
                            completed_bytes += bytes;
                            {
                                let mut st = shared.inner.lock().unwrap();
                                st.queued_count += 1;
                                st.progress_done += 1;
                            }
                            shared.emit_row_progress(&app, idx, "Completed", "done", 100, "");
                            shared.emit_log(&app, format!("Completed {} ({})", fname, format_bytes(bytes)));
                        }
                        DownloadOutcome::Cancelled => {
                            cancelled = true;
                            let pct = partial_download_progress(&save_dir, &fname)
                                .map(|(d, t)| ((d as f64 / t.max(1) as f64) * 100.0).round() as u32)
                                .unwrap_or(0);
                            shared.emit_row_progress(&app, idx, "Paused", "exists", pct, "");
                        }
                        DownloadOutcome::Failed(err) => {
                            {
                                let mut st = shared.inner.lock().unwrap();
                                st.failed_indices.push(idx);
                                st.failed_count = st.failed_indices.len();
                                st.progress_done += 1;
                            }
                            shared.emit_row(&app, idx, "Failed", "failed");
                            shared.emit_log(&app, format!("Failed {}: {err}", fname));
                        }
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(350)) => {}
        }

        // Compute real-time smoothed speeds, byte-accurate batch %, ETA & adaptive concurrency
        let dt = last_tick.elapsed().as_secs_f64().max(0.05);
        last_tick = Instant::now();

        let mut total_bps: u64 = 0;
        let mut active_downloaded_bytes: u64 = 0;
        let mut active_total_bytes: u64 = 0;
        let mut active_sized_count: u64 = 0;

        for slot in active_slots.values_mut() {
            let cur = slot.progress.downloaded_bytes.load(Ordering::Relaxed);
            let tot = slot.progress.total_bytes.load(Ordering::Relaxed);
            let delta = cur.saturating_sub(slot.last_bytes);
            slot.last_bytes = cur;
            let inst_bps = delta as f64 / dt;
            slot.ema_bps = if slot.ema_bps <= 1.0 {
                inst_bps
            } else {
                slot.ema_bps * 0.65 + inst_bps * 0.35
            };
            let spd = slot.ema_bps.round() as u64;
            slot.progress.speed_bps.store(spd, Ordering::Relaxed);

            total_bps += spd;
            active_downloaded_bytes += cur;
            if tot > 0 {
                active_total_bytes += tot;
                active_sized_count += 1;
                if !slot.size_reported {
                    slot.size_reported = true;
                    shared.record_exact_file_size(&app, slot.idx, tot, true);
                }
            }

            let pct = slot.progress.percent();
            let spd_str = format_speed(spd);
            shared.emit_row_progress(&app, slot.idx, "Downloading…", "active", pct, &spd_str);
        }

        let avg_file_size = (known_size_sum + active_total_bytes)
            .checked_div(known_size_count + active_sized_count)
            .unwrap_or(0);
        adaptive.evaluate(total_bps, active_slots.len(), avg_file_size);

        let cur_batch_bytes = completed_bytes + active_downloaded_bytes;
        let remaining_unprobed = total_work
            .saturating_sub(next_pos)
            + active_slots.len().saturating_sub(active_sized_count as usize);
        let est_total_bytes = completed_bytes
            + active_total_bytes
            + (remaining_unprobed as u64).saturating_mul(avg_file_size);

        let batch_pct = if est_total_bytes > 0 {
            ((cur_batch_bytes as f64 / est_total_bytes as f64) * 100.0)
                .round()
                .clamp(0.0, 99.0) as u32
        } else {
            ((completed_count as f64 / total_batch as f64) * 100.0).round() as u32
        };

        let eta = if total_bps > 0 && est_total_bytes > cur_batch_bytes {
            format_eta_secs((est_total_bytes - cur_batch_bytes) / total_bps)
        } else {
            String::new()
        };

        {
            let mut st = shared.inner.lock().unwrap();
            st.batch_downloaded = completed_count;
            st.batch_total = total_batch;
            st.batch_bytes = cur_batch_bytes;
            st.batch_total_bytes = est_total_bytes;
            st.batch_percent = batch_pct;
            st.speed_text = format_speed(total_bps);
            st.active_parallel = active_slots.len();
            st.eta_text = eta;
            st.status_text = if active_slots.len() == 1 {
                let name = active_slots.values().next().map(|s| s.filename.as_str()).unwrap_or("");
                format!("Downloading {name} ({completed_count}/{total_batch} done)")
            } else if active_slots.len() > 1 {
                format!(
                    "Downloading {} files at once ({completed_count}/{total_batch} done)",
                    active_slots.len()
                )
            } else {
                format!("Downloaded {completed_count} of {total_batch} files")
            };
        }
        shared.emit_progress(&app);
    }

    if let Some(wv_c) = wv_opt.take() {
        wv_c.close();
    }

    // Drain any in-flight tasks cleanly on cancel so all .flgmeta resume files flush cleanly
    if cancelled {
        shared.cancel.store(true, Ordering::SeqCst);
        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, fname, _)) = joined {
                let pct = partial_download_progress(&save_dir, &fname)
                    .map(|(d, t)| ((d as f64 / t.max(1) as f64) * 100.0).round() as u32)
                    .unwrap_or(0);
                shared.emit_row_progress(&app, idx, "Paused", "exists", pct, "");
            }
        }
        // Reset untouched "Waiting" rows back to blank
        for (idx, _) in &work_items[next_pos..] {
            shared.emit_row_progress(&app, *idx, "", "", 0, "");
        }
    }

    {
        let mut st = shared.inner.lock().unwrap();
        st.speed_text.clear();
        st.active_parallel = 0;
        st.batch_downloaded = completed_count;
        st.batch_bytes = completed_bytes;
        if !cancelled && st.failed_count == 0 {
            st.batch_total_bytes = completed_bytes;
        }
    }

    finish_run(&shared, &app, skipped_existing, cancelled, None, None);
}

async fn run_fast_mode(ctx: RunContext, mgr: ExternalManager, mgr_path: PathBuf) {
    let RunContext {
        shared,
        app,
        work_items,
        all_batch_indices,
        save_dir,
        skipped_existing,
        allow_browser,
    } = ctx;
    let total = work_items.len();
    let (mgr_tx, mut mgr_rx) = tokio::sync::mpsc::unbounded_channel::<(usize, Link, String)>();
    let queued_set = Arc::new(Mutex::new(HashSet::<usize>::new()));
    let mgr_name = mgr.display_name();
    let queued_badge = mgr.queued_badge();

    // Dedicated external download manager feeder task running in parallel with link resolution
    let feeder_shared = shared.clone();
    let feeder_app = app.clone();
    let feeder_exe = mgr_path.clone();
    let feeder_dir = save_dir.clone();
    let feeder_queued = queued_set.clone();

    let feeder_handle = tokio::task::spawn_blocking(move || {
        if mgr == ExternalManager::Mdm {
            let _ = ensure_mdm_running(&feeder_exe);
        }
        let mut started_queue = false;
        let mut probed_size = false;
        while let Some((idx, link, direct)) = mgr_rx.blocking_recv() {
            if feeder_shared.cancel.load(Ordering::Relaxed) {
                continue;
            }
            if !probed_size {
                probed_size = true;
                let s_p = feeder_shared.clone();
                let a_p = feeder_app.clone();
                let u_p = direct.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(sz) = probe_content_length(&s_p.dl_http, &u_p).await {
                        s_p.record_exact_file_size(&a_p, idx, sz, true);
                    }
                });
            }
            match mgr.add_to_queue(&feeder_exe, &direct, &link.filename, &feeder_dir) {
                Ok(()) => {
                    if !started_queue {
                        let _ = mgr.start_queue(&feeder_exe);
                        started_queue = true;
                        feeder_shared.emit_log(&feeder_app, format!("{mgr_name} started downloading"));
                    }
                    feeder_queued.lock().unwrap().insert(idx);
                    {
                        let mut st = feeder_shared.inner.lock().unwrap();
                        st.queued_count += 1;
                        st.progress_done += 1;
                        st.eta_text = st.update_eta();
                        st.status_text = format!("Sent {} of {total} to {mgr_name}", st.queued_count);
                    }
                    feeder_shared.emit_row(&feeder_app, idx, queued_badge, "queued");
                    feeder_shared.emit_log(&feeder_app, format!("Sent {} to {mgr_name}", link.filename));
                    feeder_shared.emit_progress(&feeder_app);
                }
                Err(e) => {
                    {
                        let mut st = feeder_shared.inner.lock().unwrap();
                        st.failed_indices.push(idx);
                        st.failed_count = st.failed_indices.len();
                        st.progress_done += 1;
                    }
                    feeder_shared.emit_row(&feeder_app, idx, "Failed", "failed");
                    feeder_shared.emit_log(&feeder_app, format!("{mgr_name} error on {}: {e}", link.filename));
                    feeder_shared.emit_progress(&feeder_app);
                }
            }
        }
    });

    let mut cancelled = false;
    let mut need_browser_items: Vec<(usize, Link)> = Vec::new();
    let mut to_resolve: Vec<(usize, Link)> = Vec::new();

    for (idx, link) in work_items {
        if shared.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if link.file_id.is_empty() {
            let url = link.url.clone();
            let _ = mgr_tx.send((idx, link, url));
        } else if let Some(cached) = shared.cache.get(&link.file_id) {
            let _ = mgr_tx.send((idx, link, cached));
        } else {
            to_resolve.push((idx, link));
        }
    }

    if !cancelled && !to_resolve.is_empty() && !allow_browser {
        // Tier 1: probe first item via direct async HTTP
        let (first_idx, first_link) = to_resolve[0].clone();
        shared.emit_row(&app, first_idx, "Getting link…", "active");
        match resolve_direct_http_one(&shared.http, &shared.cache, &first_link, &shared.cancel).await {
            DirectResult::NeedsVerification => {
                need_browser_items = to_resolve;
            }
            DirectResult::Cancelled => cancelled = true,
            DirectResult::Resolved(direct) => {
                let _ = mgr_tx.send((first_idx, first_link, direct));
                // Fan out remaining links with 8-way async concurrency!
                let rest = to_resolve[1..].to_vec();
                if !rest.is_empty() {
                    let sem = Arc::new(tokio::sync::Semaphore::new(8));
                    let gate_hit = Arc::new(AtomicBool::new(false));
                    let mut join_set = tokio::task::JoinSet::new();

                    for (idx, lnk) in rest {
                        shared.emit_row(&app, idx, "Getting link…", "active");
                        let sem_c = sem.clone();
                        let gate_c = gate_hit.clone();
                        let s_c = shared.clone();
                        join_set.spawn(async move {
                            let _permit = sem_c.acquire().await.ok();
                            if gate_c.load(Ordering::Relaxed) {
                                return (idx, lnk, DirectResult::NeedsVerification);
                            }
                            let res = resolve_direct_http_one(&s_c.http, &s_c.cache, &lnk, &s_c.cancel).await;
                            if matches!(res, DirectResult::NeedsVerification) {
                                gate_c.store(true, Ordering::Relaxed);
                            }
                            (idx, lnk, res)
                        });
                    }

                    while let Some(joined) = join_set.join_next().await {
                        if let Ok((idx, lnk, res)) = joined {
                            match res {
                                DirectResult::Resolved(d) => {
                                    let _ = mgr_tx.send((idx, lnk, d));
                                }
                                DirectResult::NeedsVerification => {
                                    need_browser_items.push((idx, lnk));
                                }
                                DirectResult::Cancelled => cancelled = true,
                                DirectResult::Failed(err) => {
                                    {
                                        let mut st = shared.inner.lock().unwrap();
                                        st.failed_indices.push(idx);
                                        st.failed_count = st.failed_indices.len();
                                        st.progress_done += 1;
                                        st.eta_text = st.update_eta();
                                    }
                                    shared.emit_row(&app, idx, "Failed", "failed");
                                    shared.emit_log(&app, format!("Failed {}: {err}", lnk.filename));
                                    shared.emit_progress(&app);
                                }
                            }
                        }
                    }
                }
            }
            DirectResult::Failed(err) => {
                {
                    let mut st = shared.inner.lock().unwrap();
                    st.failed_indices.push(first_idx);
                    st.failed_count = st.failed_indices.len();
                    st.progress_done += 1;
                }
                shared.emit_row(&app, first_idx, "Failed", "failed");
                shared.emit_log(&app, format!("Failed {}: {err}", first_link.filename));
                shared.emit_progress(&app);
            }
        }
    } else if !cancelled && !to_resolve.is_empty() && allow_browser {
        need_browser_items = to_resolve;
    }

    // Pause cleanly for user approval if verification is needed (zero jumpscare!)
    if !cancelled && !need_browser_items.is_empty() && !allow_browser {
        drop(mgr_tx);
        let _ = feeder_handle.await;
        let qset = queued_set.lock().unwrap().clone();
        let remaining: Vec<usize> = need_browser_items
            .iter()
            .map(|(i, _)| *i)
            .filter(|i| !qset.contains(i))
            .collect();
        for &idx in &remaining {
            shared.emit_row(&app, idx, "Verify needed", "active");
        }
        pause_for_verification(&shared, &app, remaining);
        return;
    }

    // Tier 2: Built-in Tauri WebView2 verification & sliding pool resolution
    if !cancelled && !need_browser_items.is_empty() && allow_browser {
        match WebviewResolver::open(&app).await {
            Ok(mut wv) => {
                let mut pos = 0usize;
                let mut first_wave = true;
                while pos < need_browser_items.len() {
                    if shared.cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    let wave = if first_wave { 4 } else { (wv.adaptive_concurrency * 3).max(6) };
                    first_wave = false;
                    let end = (pos + wave).min(need_browser_items.len());
                    let chunk = &need_browser_items[pos..end];
                    pos = end;

                    for (idx, _) in chunk {
                        shared.emit_row(&app, *idx, "Getting link…", "active");
                    }
                    let links_only: Vec<Link> = chunk.iter().map(|(_, l)| l.clone()).collect();
                    let s_cb = shared.clone();
                    let a_cb = app.clone();
                    match wv
                        .resolve_batch(&links_only, &shared.cache, true, &shared.cancel, move |msg| {
                            if let Ok(mut st) = s_cb.inner.lock() {
                                st.status_text = msg.to_string();
                            }
                            s_cb.emit_log(&a_cb, msg);
                            s_cb.emit_progress(&a_cb);
                        })
                        .await
                    {
                        Ok(resolved) => {
                            for ((idx, lnk), (direct, err)) in chunk.iter().zip(resolved) {
                                if let Some(d) = direct {
                                    let _ = mgr_tx.send((*idx, lnk.clone(), d));
                                } else {
                                    {
                                        let mut st = shared.inner.lock().unwrap();
                                        st.failed_indices.push(*idx);
                                        st.failed_count = st.failed_indices.len();
                                        st.progress_done += 1;
                                        st.eta_text = st.update_eta();
                                    }
                                    shared.emit_row(&app, *idx, "Failed", "failed");
                                    shared.emit_log(
                                        &app,
                                        format!("Failed {}: {}", lnk.filename, err.unwrap_or_default()),
                                    );
                                    shared.emit_progress(&app);
                                }
                            }
                        }
                        Err(e) => {
                            wv.close();
                            drop(mgr_tx);
                            let _ = feeder_handle.await;
                            if e == "Cancelled" {
                                finish_run(&shared, &app, skipped_existing, true, None, None);
                            } else {
                                finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                            }
                            return;
                        }
                    }
                }
                wv.close();
            }
            Err(e) => {
                drop(mgr_tx);
                let _ = feeder_handle.await;
                finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                return;
            }
        }
    }

    drop(mgr_tx);
    let _ = feeder_handle.await;

    let queued_now = shared.inner.lock().unwrap().queued_count;
    if queued_now > 0 && !cancelled {
        let _ = mgr.start_queue(&mgr_path);
    }

    let monitor = if queued_now > 0 && !cancelled {
        Some((save_dir, all_batch_indices, mgr))
    } else {
        None
    };
    finish_run(&shared, &app, skipped_existing, cancelled, None, monitor);
}

async fn run_live_mode(
    ctx: RunContext,
    mgr: ExternalManager,
    mgr_path: PathBuf,
    simultaneous: u32,
) {
    let RunContext {
        shared,
        app,
        work_items,
        all_batch_indices,
        save_dir,
        skipped_existing,
        allow_browser,
    } = ctx;
    struct ActiveSlot {
        idx: usize,
        link: Link,
        prev_sig: Option<(u64, u128)>,
        last_sig: Option<(u64, u128)>,
        stable: u8,
    }

    let total = work_items.len();
    let max_parallel = simultaneous.clamp(1, 5) as usize;
    let mut active: Vec<ActiveSlot> = Vec::new();
    let mut next_pos = 0usize;
    let mut cancelled = false;

    let mut wv_opt: Option<WebviewResolver> = None;
    if allow_browser && work_items.iter().any(|(_, l)| !l.file_id.is_empty()) {
        match WebviewResolver::open(&app).await {
            Ok(wv) => wv_opt = Some(wv),
            Err(e) => {
                finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                return;
            }
        }
    }

    let update_live_progress = |active: &[ActiveSlot]| {
        let (done_files, total_bytes) = shared.scan_completed(&save_dir, &all_batch_indices);
        let pct = ((done_files as f64 / all_batch_indices.len().max(1) as f64) * 100.0).round() as u32;
        {
            let mut st = shared.inner.lock().unwrap();
            st.batch_downloaded = done_files;
            st.batch_total = all_batch_indices.len();
            st.batch_bytes = total_bytes;
            st.batch_percent = pct;
            st.can_skip_wait = !active.is_empty();
            st.status_text = if active.len() == 1 {
                format!("Downloading {} ({done_files}/{} done)", active[0].link.filename, all_batch_indices.len())
            } else if active.len() > 1 {
                format!("Downloading {} files at once ({done_files}/{} done)", active.len(), all_batch_indices.len())
            } else {
                format!("Downloaded {done_files} of {} files", all_batch_indices.len())
            };
        }
        shared.emit_progress(&app);
    };

    while next_pos < total || !active.is_empty() {
        if shared.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        while active.len() < max_parallel && next_pos < total {
            if shared.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let (idx, link) = work_items[next_pos].clone();
            shared.emit_row(&app, idx, "Getting link…", "active");

            let resolved: Result<String, Option<String>> = if link.file_id.is_empty() {
                Ok(link.url.clone())
            } else if !allow_browser {
                match resolve_direct_http_one(&shared.http, &shared.cache, &link, &shared.cancel).await {
                    DirectResult::Resolved(u) => Ok(u),
                    DirectResult::NeedsVerification => {
                        if let Some(wv) = wv_opt.take() {
                            wv.close();
                        }
                        let remaining: Vec<usize> = work_items[next_pos..].iter().map(|(i, _)| *i).collect();
                        for &r_idx in &remaining {
                            shared.emit_row(&app, r_idx, "Verify needed", "active");
                        }
                        pause_for_verification(&shared, &app, remaining);
                        return;
                    }
                    DirectResult::Cancelled => {
                        cancelled = true;
                        break;
                    }
                    DirectResult::Failed(e) => Err(Some(e)),
                }
            } else if let Some(wv) = wv_opt.as_mut() {
                let s_cb = shared.clone();
                let a_cb = app.clone();
                match wv
                    .resolve_batch(std::slice::from_ref(&link), &shared.cache, false, &shared.cancel, move |msg| {
                        if let Ok(mut st) = s_cb.inner.lock() {
                            st.status_text = msg.to_string();
                        }
                        s_cb.emit_log(&a_cb, msg);
                        s_cb.emit_progress(&a_cb);
                    })
                    .await
                {
                    Ok(mut v) => match v.remove(0) {
                        (Some(u), _) => Ok(u),
                        (_, err) => Err(err),
                    },
                    Err(e) => {
                        if let Some(wv) = wv_opt.take() {
                            wv.close();
                        }
                        if e == "Cancelled" {
                            finish_run(&shared, &app, skipped_existing, true, None, None);
                        } else {
                            finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                        }
                        return;
                    }
                }
            } else {
                Err(Some("ERR_VERIFY_FAILED".into()))
            };

            next_pos += 1;
            match resolved {
                Ok(direct) => {
                    if next_pos == 1 {
                        let s_p = shared.clone();
                        let a_p = app.clone();
                        let u_p = direct.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(sz) = probe_content_length(&s_p.dl_http, &u_p).await {
                                s_p.record_exact_file_size(&a_p, idx, sz, true);
                            }
                        });
                    }
                    let prev_sig = file_signature(&save_dir.join(sanitize_filename(&link.filename, "download")));
                    if let Err(e) = mgr.start_immediate(&mgr_path, &direct, &link.filename, &save_dir) {
                        {
                            let mut st = shared.inner.lock().unwrap();
                            st.failed_indices.push(idx);
                            st.failed_count = st.failed_indices.len();
                            st.progress_done += 1;
                        }
                        shared.emit_row(&app, idx, "Failed", "failed");
                        shared.emit_log(&app, format!("{} error on {}: {e}", mgr.display_name(), link.filename));
                        shared.emit_progress(&app);
                    } else {
                        {
                            let mut st = shared.inner.lock().unwrap();
                            st.queued_count += 1;
                        }
                        shared.emit_row(&app, idx, "Downloading…", "active");
                        active.push(ActiveSlot {
                            idx,
                            link,
                            prev_sig,
                            last_sig: None,
                            stable: 0,
                        });
                        update_live_progress(&active);
                    }
                }
                Err(err) => {
                    {
                        let mut st = shared.inner.lock().unwrap();
                        st.failed_indices.push(idx);
                        st.failed_count = st.failed_indices.len();
                        st.progress_done += 1;
                    }
                    shared.emit_row(&app, idx, "Failed", "failed");
                    shared.emit_log(&app, format!("Failed {}: {}", link.filename, err.unwrap_or_default()));
                    shared.emit_progress(&app);
                }
            }
        }

        if cancelled {
            break;
        }

        if !active.is_empty() {
            if shared.skip_wait.swap(false, Ordering::SeqCst) {
                let slot = active.remove(0);
                {
                    let mut st = shared.inner.lock().unwrap();
                    st.progress_done += 1;
                    st.eta_text = st.update_eta();
                }
                shared.emit_row(&app, slot.idx, mgr.queued_badge(), "queued");
                shared.emit_log(&app, format!("Moved on from {}", slot.link.filename));
                update_live_progress(&active);
                continue;
            }

            let mut completed_pos = Vec::new();
            for (pos_i, slot) in active.iter_mut().enumerate() {
                let target = save_dir.join(sanitize_filename(&slot.link.filename, "download"));
                let sig = file_signature(&target);
                if sig.is_some_and(|s| s.0 > 0) && sig != slot.prev_sig {
                    if sig == slot.last_sig && is_completed_file(&target) {
                        slot.stable += 1;
                        if slot.stable >= 2 {
                            completed_pos.push(pos_i);
                        }
                    } else {
                        slot.last_sig = sig;
                        slot.stable = 0;
                    }
                } else {
                    slot.last_sig = None;
                    slot.stable = 0;
                }
            }

            if !completed_pos.is_empty() {
                for pos_i in completed_pos.into_iter().rev() {
                    let slot = active.remove(pos_i);
                    {
                        let mut st = shared.inner.lock().unwrap();
                        st.progress_done += 1;
                        st.eta_text = st.update_eta();
                    }
                    shared.emit_row(&app, slot.idx, "Completed", "done");
                    shared.emit_log(&app, format!("Completed {}", slot.link.filename));
                }
                update_live_progress(&active);
            } else {
                tokio::time::sleep(Duration::from_millis(1200)).await;
            }
        }
    }

    if let Some(wv) = wv_opt.take() {
        wv.close();
    }
    finish_run(&shared, &app, skipped_existing, cancelled, None, None);
}

/// Fast managed-concurrency pipeline for MDM when MDM is already running with a different
/// Main Queue limit than the user's chosen `Files at a time (1..5)`.
/// Resolves all links fast in parallel (8-way HTTP or WebView2 wave), then feeds exact `simultaneous`
/// active downloads directly into MDM via silent `/d URL /p dir /f name /n` and refills slots immediately!
async fn run_fast_managed_mdm(ctx: RunContext, mdm_path: PathBuf, simultaneous: u32) {
    let RunContext {
        shared,
        app,
        work_items,
        all_batch_indices,
        save_dir,
        skipped_existing,
        allow_browser,
    } = ctx;
    struct ActiveSlot {
        idx: usize,
        link: Link,
        prev_sig: Option<(u64, u128)>,
        last_sig: Option<(u64, u128)>,
        stable: u8,
    }

    let _ = ensure_mdm_running(&mdm_path);
    let max_parallel = simultaneous.clamp(1, 5) as usize;
    let mut ready_queue: std::collections::VecDeque<(usize, Link, String)> = std::collections::VecDeque::new();
    let mut to_resolve: Vec<(usize, Link)> = Vec::new();
    let mut need_browser: Vec<(usize, Link)> = Vec::new();
    let mut cancelled = false;

    for (idx, link) in work_items {
        if shared.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if link.file_id.is_empty() {
            let u = link.url.clone();
            ready_queue.push_back((idx, link, u));
        } else if let Some(cached) = shared.cache.get(&link.file_id) {
            ready_queue.push_back((idx, link, cached));
        } else {
            to_resolve.push((idx, link));
        }
    }

    // Fast parallel Tier-1 resolution
    if !cancelled && !to_resolve.is_empty() && !allow_browser {
        let (first_idx, first_link) = to_resolve[0].clone();
        shared.emit_row(&app, first_idx, "Getting link…", "active");
        match resolve_direct_http_one(&shared.http, &shared.cache, &first_link, &shared.cancel).await {
            DirectResult::NeedsVerification => {
                need_browser = to_resolve;
            }
            DirectResult::Cancelled => cancelled = true,
            DirectResult::Resolved(direct) => {
                ready_queue.push_back((first_idx, first_link, direct));
                let rest = to_resolve[1..].to_vec();
                if !rest.is_empty() {
                    let sem = Arc::new(tokio::sync::Semaphore::new(8));
                    let gate_hit = Arc::new(AtomicBool::new(false));
                    let mut join_set = tokio::task::JoinSet::new();
                    for (pos, (idx, lnk)) in rest.into_iter().enumerate() {
                        shared.emit_row(&app, idx, "Getting link…", "active");
                        let sem_c = sem.clone();
                        let gate_c = gate_hit.clone();
                        let s_c = shared.clone();
                        join_set.spawn(async move {
                            let _permit = sem_c.acquire().await.ok();
                            if gate_c.load(Ordering::Relaxed) {
                                return (pos, idx, lnk, DirectResult::NeedsVerification);
                            }
                            let res = resolve_direct_http_one(&s_c.http, &s_c.cache, &lnk, &s_c.cancel).await;
                            if matches!(res, DirectResult::NeedsVerification) {
                                gate_c.store(true, Ordering::Relaxed);
                            }
                            (pos, idx, lnk, res)
                        });
                    }
                    let mut collected = Vec::new();
                    while let Some(joined) = join_set.join_next().await {
                        if let Ok(v) = joined {
                            collected.push(v);
                        }
                    }
                    collected.sort_by_key(|(pos, _, _, _)| *pos);
                    for (_, idx, lnk, res) in collected {
                        match res {
                            DirectResult::Resolved(d) => ready_queue.push_back((idx, lnk, d)),
                            DirectResult::NeedsVerification => need_browser.push((idx, lnk)),
                            DirectResult::Cancelled => cancelled = true,
                            DirectResult::Failed(err) => {
                                {
                                    let mut st = shared.inner.lock().unwrap();
                                    st.failed_indices.push(idx);
                                    st.failed_count = st.failed_indices.len();
                                    st.progress_done += 1;
                                }
                                shared.emit_row(&app, idx, "Failed", "failed");
                                shared.emit_log(&app, format!("Failed {}: {err}", lnk.filename));
                                shared.emit_progress(&app);
                            }
                        }
                    }
                }
            }
            DirectResult::Failed(err) => {
                {
                    let mut st = shared.inner.lock().unwrap();
                    st.failed_indices.push(first_idx);
                    st.failed_count = st.failed_indices.len();
                    st.progress_done += 1;
                }
                shared.emit_row(&app, first_idx, "Failed", "failed");
                shared.emit_log(&app, format!("Failed {}: {err}", first_link.filename));
                shared.emit_progress(&app);
            }
        }
    } else if !cancelled && !to_resolve.is_empty() && allow_browser {
        need_browser = to_resolve;
    }

    if !cancelled && !need_browser.is_empty() && !allow_browser {
        let remaining: Vec<usize> = need_browser.iter().map(|(i, _)| *i).collect();
        for &idx in &remaining {
            shared.emit_row(&app, idx, "Verify needed", "active");
        }
        pause_for_verification(&shared, &app, remaining);
        return;
    }

    if !cancelled && !need_browser.is_empty() && allow_browser {
        match WebviewResolver::open(&app).await {
            Ok(mut wv) => {
                let links_only: Vec<Link> = need_browser.iter().map(|(_, l)| l.clone()).collect();
                let s_cb = shared.clone();
                let a_cb = app.clone();
                match wv
                    .resolve_batch(&links_only, &shared.cache, true, &shared.cancel, move |msg| {
                        if let Ok(mut st) = s_cb.inner.lock() {
                            st.status_text = msg.to_string();
                        }
                        s_cb.emit_progress(&a_cb);
                    })
                    .await
                {
                    Ok(resolved) => {
                        for ((idx, lnk), (direct, err)) in need_browser.into_iter().zip(resolved) {
                            if let Some(d) = direct {
                                ready_queue.push_back((idx, lnk, d));
                            } else {
                                {
                                    let mut st = shared.inner.lock().unwrap();
                                    st.failed_indices.push(idx);
                                    st.failed_count = st.failed_indices.len();
                                    st.progress_done += 1;
                                }
                                shared.emit_row(&app, idx, "Failed", "failed");
                                shared.emit_log(&app, format!("Failed {}: {}", lnk.filename, err.unwrap_or_default()));
                                shared.emit_progress(&app);
                            }
                        }
                    }
                    Err(e) => {
                        wv.close();
                        if e == "Cancelled" {
                            finish_run(&shared, &app, skipped_existing, true, None, None);
                        } else {
                            finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                        }
                        return;
                    }
                }
                wv.close();
            }
            Err(e) => {
                finish_run(&shared, &app, skipped_existing, false, Some(e), None);
                return;
            }
        }
    }

    // Probe exact file size from first ready direct URL in background
    if let Some((first_idx, _, first_direct)) = ready_queue.front() {
        let s_p = shared.clone();
        let a_p = app.clone();
        let idx_p = *first_idx;
        let u_p = first_direct.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(sz) = probe_content_length(&s_p.dl_http, &u_p).await {
                s_p.record_exact_file_size(&a_p, idx_p, sz, true);
            }
        });
    }

    let update_progress = |active: &[ActiveSlot]| {
        let (done_files, total_bytes) = shared.scan_completed(&save_dir, &all_batch_indices);
        let pct = ((done_files as f64 / all_batch_indices.len().max(1) as f64) * 100.0).round() as u32;
        {
            let mut st = shared.inner.lock().unwrap();
            st.batch_downloaded = done_files;
            st.batch_total = all_batch_indices.len();
            st.batch_bytes = total_bytes;
            st.batch_percent = pct;
            st.can_skip_wait = !active.is_empty();
            st.status_text = if active.len() == 1 {
                format!("Downloading {} ({done_files}/{} done)", active[0].link.filename, all_batch_indices.len())
            } else if active.len() > 1 {
                format!("Downloading {} files at once ({done_files}/{} done)", active.len(), all_batch_indices.len())
            } else {
                format!("Downloaded {done_files} of {} files", all_batch_indices.len())
            };
        }
        shared.emit_progress(&app);
    };

    let mut active: Vec<ActiveSlot> = Vec::new();
    while !ready_queue.is_empty() || !active.is_empty() {
        if shared.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        while active.len() < max_parallel {
            let Some((idx, link, direct)) = ready_queue.pop_front() else {
                break;
            };
            let prev_sig = file_signature(&save_dir.join(sanitize_filename(&link.filename, "download")));
            if let Err(e) = ExternalManager::Mdm.start_immediate(&mdm_path, &direct, &link.filename, &save_dir) {
                {
                    let mut st = shared.inner.lock().unwrap();
                    st.failed_indices.push(idx);
                    st.failed_count = st.failed_indices.len();
                    st.progress_done += 1;
                }
                shared.emit_row(&app, idx, "Failed", "failed");
                shared.emit_log(&app, format!("MDM error on {}: {e}", link.filename));
                shared.emit_progress(&app);
            } else {
                {
                    let mut st = shared.inner.lock().unwrap();
                    st.queued_count += 1;
                }
                shared.emit_row(&app, idx, "Downloading…", "active");
                active.push(ActiveSlot {
                    idx,
                    link,
                    prev_sig,
                    last_sig: None,
                    stable: 0,
                });
                update_progress(&active);
            }
        }

        if !active.is_empty() {
            if shared.skip_wait.swap(false, Ordering::SeqCst) {
                let slot = active.remove(0);
                {
                    let mut st = shared.inner.lock().unwrap();
                    st.progress_done += 1;
                    st.eta_text = st.update_eta();
                }
                shared.emit_row(&app, slot.idx, "In MDM", "queued");
                update_progress(&active);
                continue;
            }

            let mut completed_pos = Vec::new();
            for (pos_i, slot) in active.iter_mut().enumerate() {
                let target = save_dir.join(sanitize_filename(&slot.link.filename, "download"));
                let sig = file_signature(&target);
                if sig.is_some_and(|s| s.0 > 0) && sig != slot.prev_sig {
                    if sig == slot.last_sig && is_completed_file(&target) {
                        slot.stable += 1;
                        if slot.stable >= 2 {
                            completed_pos.push(pos_i);
                        }
                    } else {
                        slot.last_sig = sig;
                        slot.stable = 0;
                    }
                } else {
                    slot.last_sig = None;
                    slot.stable = 0;
                }
            }

            if !completed_pos.is_empty() {
                for pos_i in completed_pos.into_iter().rev() {
                    let slot = active.remove(pos_i);
                    {
                        let mut st = shared.inner.lock().unwrap();
                        st.progress_done += 1;
                        st.eta_text = st.update_eta();
                    }
                    shared.emit_row(&app, slot.idx, "Completed", "done");
                    shared.emit_log(&app, format!("Completed {}", slot.link.filename));
                }
                update_progress(&active);
            } else {
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
        }
    }

    finish_run(&shared, &app, skipped_existing, cancelled, None, None);
}

fn spawn_background_size_probe(shared: Arc<SharedApp>, app: AppHandle, expected_gen: u64) {
    let probes: Vec<(usize, Link)> = {
        let Ok(st) = shared.inner.lock() else { return };
        if st.links.is_empty() {
            return;
        }
        // Only probe if main files have unknown or estimated sizes
        let main_idxs: Vec<usize> = st
            .categories
            .iter()
            .enumerate()
            .filter(|(_, c)| c.category == "main")
            .map(|(i, _)| i)
            .collect();
        let target_list = if main_idxs.is_empty() {
            (0..st.links.len()).collect::<Vec<_>>()
        } else {
            main_idxs
        };
        let mut out = Vec::new();
        if let Some(&first) = target_list.first() {
            if st.item_sizes.get(&first).copied().unwrap_or(0) == 0 || st.item_sizes_estimated {
                out.push((first, st.links[first].clone()));
            }
        }
        if target_list.len() > 1 {
            if let Some(&last) = target_list.last() {
                if st.item_sizes.get(&last).copied().unwrap_or(0) == 0 || st.item_sizes_estimated {
                    out.push((last, st.links[last].clone()));
                }
            }
        }
        out
    };

    if probes.is_empty() {
        return;
    }

    tauri::async_runtime::spawn(async move {
        let dummy_cancel = AtomicBool::new(false);
        for (pos, (idx, link)) in probes.into_iter().enumerate() {
            if shared.session_gen.load(Ordering::Relaxed) != expected_gen {
                return;
            }
            let direct = if link.file_id.is_empty() {
                link.url.clone()
            } else if let Some(c) = shared.cache.get(&link.file_id) {
                c
            } else {
                match resolve_direct_http_one(&shared.http, &shared.cache, &link, &dummy_cancel).await {
                    DirectResult::Resolved(u) => u,
                    // Stop quietly if Cloudflare verification is active (zero jumpscare!)
                    _ => return,
                }
            };
            if shared.session_gen.load(Ordering::Relaxed) != expected_gen {
                return;
            }
            if let Some(sz) = probe_content_length(&shared.dl_http, &direct).await {
                if shared.session_gen.load(Ordering::Relaxed) != expected_gen {
                    return;
                }
                shared.record_exact_file_size(&app, idx, sz, pos == 0);
            }
        }
    });
}

fn pause_for_verification(shared: &Arc<SharedApp>, app: &AppHandle, remaining: Vec<usize>) {
    let payload = {
        let mut st = shared.inner.lock().unwrap();
        st.busy = false;
        st.can_skip_wait = false;
        st.verification_prompt = true;
        st.pending_verify_indices = remaining;
        st.status_text = "Website verification needed to continue".into();
        st.eta_text.clear();
        st.push_log("fuckingfast.co requested browser verification, waiting for your confirmation".into());
        st.progress_payload()
    };
    let _ = app.emit("verify_needed", payload);
}

fn start_batch_monitor(
    shared: Arc<SharedApp>,
    app: AppHandle,
    save_dir: PathBuf,
    batch_indices: Vec<usize>,
    mgr: ExternalManager,
) {
    let mgr_name = mgr.display_name();
    shared.monitor_stop.store(false, Ordering::SeqCst);
    {
        shared.inner.lock().unwrap().monitoring = true;
    }

    tauri::async_runtime::spawn(async move {
        let mut completed_set: HashSet<usize> = HashSet::new();
        loop {
            if shared.monitor_stop.load(Ordering::Relaxed) {
                return;
            }
            let links: Vec<(usize, String)> = {
                let st = shared.inner.lock().unwrap();
                batch_indices
                    .iter()
                    .filter_map(|&i| st.links.get(i).map(|l| (i, l.filename.clone())))
                    .collect()
            };

            let mut done = 0usize;
            let mut bytes = 0u64;
            let mut newly_done = Vec::new();
            for (idx, fname) in &links {
                let target = save_dir.join(sanitize_filename(fname, "download"));
                if is_completed_file(&target) {
                    if let Ok(meta) = std::fs::metadata(&target) {
                        done += 1;
                        bytes += meta.len();
                        if completed_set.insert(*idx) {
                            newly_done.push(*idx);
                        }
                    }
                }
            }

            for idx in newly_done {
                let is_preexisting = shared
                    .inner
                    .lock()
                    .unwrap()
                    .row_status
                    .get(&idx)
                    .is_some_and(|(t, _)| t == "Downloaded");
                if !is_preexisting {
                    shared.emit_row(&app, idx, "Completed", "done");
                }
            }

            let total = batch_indices.len().max(1);
            let pct = ((done as f64 / total as f64) * 100.0).round() as u32;
            let (changed, finished) = {
                let mut st = shared.inner.lock().unwrap();
                let ch = done != st.batch_downloaded || bytes != st.batch_bytes || pct != st.batch_percent;
                st.batch_downloaded = done;
                st.batch_total = batch_indices.len();
                st.batch_bytes = bytes;
                st.batch_percent = pct;
                if done >= batch_indices.len() {
                    st.monitoring = false;
                    st.finished_ok = true;
                    st.status_text = format!("All {done} files downloaded!");
                    (true, true)
                } else {
                    if ch {
                        st.status_text = format!("Downloading in {mgr_name} · {done} of {} completed", batch_indices.len());
                    }
                    (ch, false)
                }
            };

            if finished {
                let p = shared.inner.lock().unwrap().progress_payload();
                let _ = app.emit("done", DonePayload { progress: p, error: None, cancelled: false });
                return;
            }
            if changed {
                shared.emit_progress(&app);
            }

            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

fn finish_run(
    shared: &Arc<SharedApp>,
    app: &AppHandle,
    _skipped_existing: usize,
    cancelled: bool,
    error: Option<String>,
    monitor_info: Option<(PathBuf, Vec<usize>, ExternalManager)>,
) {
    let mut start_mon: Option<(PathBuf, Vec<usize>, ExternalManager)> = None;
    let done_payload = {
        let mut st = shared.inner.lock().unwrap();
        st.busy = false;
        st.can_skip_wait = false;
        st.eta_text.clear();

        if let Some(ref err) = error {
            st.finished_ok = false;
            st.status_text = format!("Error: {err}");
            st.push_log(format!("ERROR: {err}"));
        } else if cancelled {
            st.finished_ok = false;
            let msg = if st.engine == "builtin" {
                format!("Paused ({} of {} done)", st.batch_downloaded, st.batch_total)
            } else {
                let mgr_name = if st.engine == "mdm" { "MDM" } else { "IDM" };
                format!("Stopped ({} sent to {mgr_name})", st.queued_count)
            };
            st.status_text = msg.clone();
            st.push_log(msg);
        } else {
            st.progress_done = st.progress_total;
            if let Some((dir, idxs, mgr)) = monitor_info {
                let mgr_name = mgr.display_name();
                drop(st);
                let (done, bytes) = shared.scan_completed(&dir, &idxs);
                let total_len = idxs.len();
                let mut st2 = shared.inner.lock().unwrap();
                st2.batch_downloaded = done;
                st2.batch_total = total_len;
                st2.batch_bytes = bytes;
                st2.batch_percent = ((done as f64 / total_len.max(1) as f64) * 100.0).round() as u32;
                let msg = if done >= total_len && st2.failed_count == 0 {
                    st2.finished_ok = true;
                    format!("All {done} files downloaded!")
                } else {
                    st2.finished_ok = st2.failed_count == 0 && st2.queued_count > 0;
                    start_mon = Some((dir, idxs, mgr));
                    format!("Downloading in {mgr_name} · {done} of {total_len} completed")
                };
                st2.status_text = msg.clone();
                st2.push_log(msg);
                let p = st2.progress_payload();
                drop(st2);
                if let Some((d, i, m)) = start_mon {
                    start_batch_monitor(shared.clone(), app.clone(), d, i, m);
                }
                let _ = app.emit("done", DonePayload { progress: p, error: None, cancelled: false });
                return;
            } else {
                st.finished_ok = st.failed_count == 0 && st.queued_count > 0;
                let msg = if st.finished_ok {
                    st.batch_percent = 100;
                    st.batch_downloaded = st.batch_total;
                    format!("All {} files downloaded!", st.batch_total)
                } else {
                    format!("Finished · {} sent · {} failed", st.queued_count, st.failed_count)
                };
                st.status_text = msg.clone();
                st.push_log(msg);
            }
        }
        DonePayload {
            progress: st.progress_payload(),
            error,
            cancelled,
        }
    };

    let _ = app.emit("done", done_payload);
}

// --------------------------------------------------------------------------- Tauri Commands

#[tauri::command]
fn get_state(shared: State<Arc<SharedApp>>) -> StateSnapshot {
    shared.inner.lock().unwrap().snapshot()
}

#[tauri::command]
fn read_clipboard() -> String {
    arboard::Clipboard::new()
        .and_then(|mut cb| cb.get_text())
        .unwrap_or_default()
}

#[tauri::command]
async fn load_source(
    source: String,
    current_selected: Option<Vec<usize>>,
    app: AppHandle,
    shared: State<'_, Arc<SharedApp>>,
) -> Result<StateSnapshot, String> {
    if shared.inner.lock().unwrap().busy {
        return Err("ERR_BUSY".into());
    }
    shared.monitor_stop.store(true, Ordering::SeqCst);

    let (links, desc, repack_bytes) = load_links_from_source(&shared.http, &source).await?;
    if links.is_empty() {
        return Err("ERR_NO_LINKS".into());
    }

    let cleaned_src = source.trim().to_string();
    let gen_id = shared.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let snap = {
        let mut st = shared.inner.lock().unwrap();
        // Record previous view (Welcome or previous game) on the Back stack for M4/M5 navigation
        let prev = st.capture_nav_session(current_selected.unwrap_or_default());
        st.nav_back_stack.push(prev);
        if st.nav_back_stack.len() > 10 {
            st.nav_back_stack.remove(0);
        }
        st.nav_forward_stack.clear();

        let cats: Vec<LinkClassification> = links.iter().map(classify_link).collect();
        let title = infer_title(&links);
        let n = links.len();
        st.links = links;
        st.categories = cats;
        st.title = title.clone();
        st.source_desc = desc.clone();
        st.item_sizes.clear();
        st.item_sizes_estimated = false;
        st.seed_sizes_from_disk_and_repack(repack_bytes);
        st.row_status.clear();
        st.row_progress.clear();
        st.failed_indices.clear();
        st.monitoring = false;
        st.finished_ok = false;
        st.verification_prompt = false;
        st.pending_verify_indices.clear();
        st.progress_done = 0;
        st.progress_total = 0;
        st.batch_downloaded = 0;
        st.batch_total = 0;
        st.batch_bytes = 0;
        st.batch_total_bytes = 0;
        st.speed_text.clear();
        st.active_parallel = 0;
        st.batch_percent = 0;
        st.queued_count = 0;
        st.failed_count = 0;
        st.status_text = format!("Ready • {n} files found");
        st.eta_text.clear();
        st.push_log(format!("Loaded {n} download files from {desc}"));

        // Save compact sources (paste URLs / file paths / short pastes) to recent history
        if cleaned_src.len() <= 2048 && !cleaned_src.contains('\n') {
            st.history.retain(|h| h.source != cleaned_src);
            st.history.insert(
                0,
                HistoryEntry {
                    title,
                    source: cleaned_src,
                    file_count: n,
                    timestamp: now_epoch_secs(),
                },
            );
            st.history.truncate(8);
            let hist_clone = st.history.clone();
            std::thread::spawn(move || save_history(&hist_clone));
        }

        st.snapshot()
    };
    let _ = app.emit("state", &snap);
    spawn_background_size_probe(shared.inner().clone(), app, gen_id);
    Ok(snap)
}

#[tauri::command]
fn clear_source(
    current_selected: Option<Vec<usize>>,
    app: AppHandle,
    shared: State<Arc<SharedApp>>,
) -> Result<StateSnapshot, String> {
    let mut st = shared.inner.lock().unwrap();
    if st.busy {
        return Err("ERR_BUSY".into());
    }
    shared.monitor_stop.store(true, Ordering::SeqCst);
    shared.session_gen.fetch_add(1, Ordering::SeqCst);
    if !st.links.is_empty() {
        let prev = st.capture_nav_session(current_selected.unwrap_or_default());
        st.nav_back_stack.push(prev);
        if st.nav_back_stack.len() > 10 {
            st.nav_back_stack.remove(0);
        }
        st.nav_forward_stack.clear();
    }
    st.apply_nav_session(None);
    let snap = st.snapshot();
    drop(st);
    let _ = app.emit("state", &snap);
    Ok(snap)
}

#[tauri::command]
fn nav_back(
    current_selected: Vec<usize>,
    shared: State<Arc<SharedApp>>,
) -> Result<NavResult, String> {
    let mut st = shared.inner.lock().unwrap();
    if st.busy {
        return Ok(NavResult {
            moved: false,
            state: st.snapshot(),
            selected_indices: None,
        });
    }
    let Some(target) = st.nav_back_stack.pop() else {
        return Ok(NavResult {
            moved: false,
            state: st.snapshot(),
            selected_indices: None,
        });
    };
    shared.monitor_stop.store(true, Ordering::SeqCst);
    shared.session_gen.fetch_add(1, Ordering::SeqCst);
    let current = st.capture_nav_session(current_selected);
    st.nav_forward_stack.push(current);
    if st.nav_forward_stack.len() > 10 {
        st.nav_forward_stack.remove(0);
    }
    let sel = st.apply_nav_session(target);
    Ok(NavResult {
        moved: true,
        state: st.snapshot(),
        selected_indices: sel,
    })
}

#[tauri::command]
fn nav_forward(
    current_selected: Vec<usize>,
    shared: State<Arc<SharedApp>>,
) -> Result<NavResult, String> {
    let mut st = shared.inner.lock().unwrap();
    if st.busy {
        return Ok(NavResult {
            moved: false,
            state: st.snapshot(),
            selected_indices: None,
        });
    }
    let Some(target) = st.nav_forward_stack.pop() else {
        return Ok(NavResult {
            moved: false,
            state: st.snapshot(),
            selected_indices: None,
        });
    };
    shared.monitor_stop.store(true, Ordering::SeqCst);
    shared.session_gen.fetch_add(1, Ordering::SeqCst);
    let current = st.capture_nav_session(current_selected);
    st.nav_back_stack.push(current);
    if st.nav_back_stack.len() > 10 {
        st.nav_back_stack.remove(0);
    }
    let sel = st.apply_nav_session(target);
    Ok(NavResult {
        moved: true,
        state: st.snapshot(),
        selected_indices: sel,
    })
}

#[tauri::command]
fn update_settings(
    patch: SettingsPatch,
    app: AppHandle,
    shared: State<Arc<SharedApp>>,
) -> Option<StateSnapshot> {
    let mut st = shared.inner.lock().unwrap();
    let mut needs_snapshot = false;
    if let Some(theme) = patch.theme {
        if theme == "dark" || theme == "light" {
            st.theme = theme.clone();
            sync_window_theme(&app, &theme);
        }
    }
    if let Some(lang) = patch.lang {
        if lang == "en" || lang == "th" {
            st.lang = lang;
            st.lang_prompted = true;
        }
    }
    if let Some(lp) = patch.lang_prompted {
        st.lang_prompted = lp;
    }
    if let Some(se) = patch.skip_existing {
        st.skip_existing = se;
    }
    if let Some(gf) = patch.game_subfolder {
        st.game_subfolder = gf;
        st.sync_folder_status();
        needs_snapshot = true;
    }
    if let Some(sim) = patch.simultaneous {
        let clamped = sim.clamp(1, 5);
        st.simultaneous = clamped;
        std::thread::spawn(move || {
            set_idm_queue_concurrency(clamped);
            set_mdm_queue_concurrency_if_idle(clamped);
        });
    }
    if let Some(ac) = patch.auto_concurrency {
        st.auto_concurrency = ac;
    }
    if let Some(eng) = patch.engine {
        if eng == "builtin" || eng == "idm" || eng == "mdm" {
            st.engine = eng;
        }
    }
    if let Some(mode) = patch.mode {
        if mode == "batch" || mode == "live" {
            st.mode = mode;
        }
    }
    if let Some(dir) = patch.save_dir {
        if !dir.trim().is_empty() {
            st.save_dir = clean_path(&dir).to_string_lossy().to_string();
            st.sync_folder_status();
            needs_snapshot = true;
        }
    }
    let to_save = PersistedSettings {
        theme: st.theme.clone(),
        lang: st.lang.clone(),
        lang_prompted: st.lang_prompted,
        save_dir: st.save_dir.clone(),
        idm_path: st.idm_path.clone(),
        mdm_path: st.mdm_path.clone(),
        skip_existing: st.skip_existing,
        game_subfolder: st.game_subfolder,
        simultaneous: Some(st.simultaneous),
        mode: st.mode.clone(),
        engine: st.engine.clone(),
        auto_concurrency: st.auto_concurrency,
    };
    std::thread::spawn(move || save_settings(&to_save));
    if needs_snapshot {
        Some(st.snapshot())
    } else {
        None
    }
}

#[tauri::command]
fn browse_folder(shared: State<Arc<SharedApp>>) -> Result<serde_json::Value, String> {
    let start = {
        let st = shared.inner.lock().unwrap();
        let p = clean_path(&st.save_dir);
        if p.exists() { p } else { default_download_dir() }
    };
    let chosen = rfd::FileDialog::new()
        .set_title("Choose Download Folder")
        .set_directory(&start)
        .pick_folder();
    let mut st = shared.inner.lock().unwrap();
    let chosen_str = chosen.map(|p| {
        let s = p.to_string_lossy().to_string();
        st.save_dir = s.clone();
        st.sync_folder_status();
        st.persist();
        s
    });
    Ok(serde_json::json!({ "saveDir": chosen_str, "state": st.snapshot() }))
}

#[tauri::command]
fn browse_idm(shared: State<Arc<SharedApp>>) -> Result<serde_json::Value, String> {
    let chosen = rfd::FileDialog::new()
        .set_title("Locate IDMan.exe")
        .add_filter("IDMan.exe", &["exe"])
        .pick_file();
    let mut st = shared.inner.lock().unwrap();
    let chosen_str = chosen.map(|p| {
        let s = p.to_string_lossy().to_string();
        st.idm_path = s.clone();
        st.persist();
        s
    });
    Ok(serde_json::json!({ "idmPath": chosen_str, "state": st.snapshot() }))
}

#[tauri::command]
fn browse_mdm(shared: State<Arc<SharedApp>>) -> Result<serde_json::Value, String> {
    let chosen = rfd::FileDialog::new()
        .set_title("Locate misterdownloadmanager.exe")
        .add_filter("Mister Download Manager", &["exe"])
        .pick_file();
    let mut st = shared.inner.lock().unwrap();
    let chosen_str = chosen.map(|p| {
        let s = p.to_string_lossy().to_string();
        st.mdm_path = s.clone();
        st.persist();
        s
    });
    Ok(serde_json::json!({ "mdmPath": chosen_str, "state": st.snapshot() }))
}

#[tauri::command]
fn open_folder(shared: State<Arc<SharedApp>>) -> Result<(), String> {
    let dir = shared.inner.lock().unwrap().effective_save_dir();
    std::fs::create_dir_all(&dir).map_err(|_| "ERR_FOLDER_CREATE".to_string())?;
    open::that(&dir).map_err(|_| "ERR_FOLDER_OPEN".to_string())
}

#[tauri::command]
fn launch_idm(shared: State<Arc<SharedApp>>) -> Result<(), String> {
    let idm_path = {
        let st = shared.inner.lock().unwrap();
        find_idm(&st.idm_path)?
    };
    idm_open_app(&idm_path)
}

#[tauri::command]
fn launch_mdm(shared: State<Arc<SharedApp>>) -> Result<(), String> {
    let mdm_path = {
        let st = shared.inner.lock().unwrap();
        find_mdm(&st.mdm_path)?
    };
    mdm_open_app(&mdm_path)
}

#[tauri::command]
fn refresh_status(app: AppHandle, shared: State<Arc<SharedApp>>) -> StateSnapshot {
    let snap = {
        let mut st = shared.inner.lock().unwrap();
        st.sync_folder_status();
        st.snapshot()
    };
    let _ = app.emit("state", &snap);
    snap
}

#[tauri::command]
fn remove_history(source: String, shared: State<Arc<SharedApp>>) -> StateSnapshot {
    let mut st = shared.inner.lock().unwrap();
    st.history.retain(|h| h.source != source);
    let hist_clone = st.history.clone();
    std::thread::spawn(move || save_history(&hist_clone));
    st.snapshot()
}

#[tauri::command]
fn clear_history(shared: State<Arc<SharedApp>>) -> StateSnapshot {
    let mut st = shared.inner.lock().unwrap();
    st.history.clear();
    std::thread::spawn(|| save_history(&[]));
    st.snapshot()
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut cb| cb.set_text(text))
        .map_err(|_| "ERR_CLIPBOARD_WRITE".to_string())
}

#[tauri::command]
fn export_links(urls: Vec<String>, default_name: String) -> Result<bool, String> {
    if urls.is_empty() {
        return Err("ERR_NO_SELECTION".into());
    }
    let safe_base = sanitize_filename(&default_name, "links");
    let fname = if safe_base.to_lowercase().ends_with(".txt") {
        safe_base
    } else {
        format!("{safe_base}.txt")
    };
    let chosen = rfd::FileDialog::new()
        .set_title("Export Download Links")
        .set_file_name(&fname)
        .add_filter("Text file", &["txt"])
        .save_file();
    let Some(path) = chosen else {
        return Ok(false);
    };
    std::fs::write(&path, urls.join("\n")).map_err(|_| "ERR_EXPORT_FAILED".to_string())?;
    Ok(true)
}

#[tauri::command]
fn start_download(
    indices: Vec<usize>,
    app: AppHandle,
    shared: State<Arc<SharedApp>>,
) -> Result<StateSnapshot, String> {
    launch_download_task(shared.inner().clone(), app, indices, false)
}

#[tauri::command]
fn confirm_verify(app: AppHandle, shared: State<Arc<SharedApp>>) -> Result<StateSnapshot, String> {
    let pending = {
        let mut st = shared.inner.lock().unwrap();
        if st.busy {
            return Err("ERR_BUSY".into());
        }
        st.verification_prompt = false;
        std::mem::take(&mut st.pending_verify_indices)
    };
    if pending.is_empty() {
        let snap = shared.inner.lock().unwrap().snapshot();
        let _ = app.emit("state", &snap);
        return Ok(snap);
    }
    launch_download_task(shared.inner().clone(), app, pending, true)
}

#[tauri::command]
fn dismiss_verify(app: AppHandle, shared: State<Arc<SharedApp>>) -> StateSnapshot {
    let snap = {
        let mut st = shared.inner.lock().unwrap();
        st.verification_prompt = false;
        let pending = std::mem::take(&mut st.pending_verify_indices);
        for idx in pending {
            if st.row_status.get(&idx).is_some_and(|(t, _)| t == "Verify needed") {
                st.row_status.remove(&idx);
            }
        }
        st.status_text = "Ready".into();
        st.snapshot()
    };
    let _ = app.emit("state", &snap);
    snap
}

#[tauri::command]
fn cancel_download(app: AppHandle, shared: State<Arc<SharedApp>>) {
    shared.cancel.store(true, Ordering::SeqCst);
    {
        let mut st = shared.inner.lock().unwrap();
        st.status_text = "Stopping...".into();
        st.push_log("Stopping...".into());
    }
    shared.emit_progress(&app);
}

#[tauri::command]
fn skip_wait(app: AppHandle, shared: State<Arc<SharedApp>>) {
    shared.skip_wait.store(true, Ordering::SeqCst);
    {
        let mut st = shared.inner.lock().unwrap();
        st.can_skip_wait = false;
        st.push_log("Moving to next file...".into());
    }
    shared.emit_progress(&app);
}

#[tauri::command]
fn win_ready(window: tauri::Window) {
    if !window.is_visible().unwrap_or(true) {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[tauri::command]
fn win_minimize(window: tauri::Window) {
    let _ = window.minimize();
}

#[tauri::command]
fn win_toggle_maximize(window: tauri::Window) -> bool {
    let is_max = window.is_maximized().unwrap_or(false);
    if is_max {
        let _ = window.unmaximize();
        false
    } else {
        let _ = window.maximize();
        true
    }
}

#[tauri::command]
fn win_close(window: tauri::Window, shared: State<Arc<SharedApp>>) {
    shared.cancel.store(true, Ordering::SeqCst);
    shared.monitor_stop.store(true, Ordering::SeqCst);
    if let Some(v) = window.app_handle().get_webview_window("verify") {
        let _ = v.close();
    }
    let _ = window.close();
}

#[cfg(windows)]
fn dwm_flush() {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmFlush() -> i32;
    }
    unsafe {
        let _ = DwmFlush();
    }
}

#[cfg(not(windows))]
fn dwm_flush() {}

// --------------------------------------------------------------------------- App Entry

fn main() {
    let shared = Arc::new(SharedApp::new());
    let init_theme = shared.inner.lock().unwrap().theme.clone();
    let shared_for_exit = shared.clone();

    tauri::Builder::default()
        .manage(shared)
        .setup(move |app| {
            sync_window_theme(app.handle(), &init_theme);
            // Safety fallback: ensure window always appears even if webview takes unusually long
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(650));
                if let Some(w) = handle.get_webview_window("main") {
                    if !w.is_visible().unwrap_or(true) {
                        let _ = w.show();
                        let _ = w.set_focus();
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            read_clipboard,
            load_source,
            clear_source,
            nav_back,
            nav_forward,
            update_settings,
            browse_folder,
            browse_idm,
            browse_mdm,
            open_folder,
            launch_idm,
            launch_mdm,
            refresh_status,
            remove_history,
            clear_history,
            copy_text,
            export_links,
            start_download,
            confirm_verify,
            dismiss_verify,
            cancel_download,
            skip_wait,
            win_ready,
            win_minimize,
            win_toggle_maximize,
            win_close,
        ])
        .on_window_event(move |window, event| {
            if window.label() == "main" {
                match event {
                    tauri::WindowEvent::Resized(_) => {
                        // Pace Win32 WM_SIZE -> WebView2 SetBounds IPC to exact monitor VSync (60/144/240Hz)
                        // Prevents 1000Hz mouse polling from flooding WebView2 and causing UI shake/lag
                        dwm_flush();
                    }
                    tauri::WindowEvent::CloseRequested { .. } => {
                        shared_for_exit.cancel.store(true, Ordering::SeqCst);
                        shared_for_exit.monitor_stop.store(true, Ordering::SeqCst);
                        if let Some(v) = window.app_handle().get_webview_window("verify") {
                            let _ = v.close();
                        }
                    }
                    _ => {}
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Fitgirl Grabber");
}
