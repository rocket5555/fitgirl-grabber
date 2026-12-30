use crate::idm::format_bytes;
use crate::paste::sanitize_filename;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::fs::FileExt;
#[cfg(unix)]
use std::os::unix::fs::FileExt;

const MIN_SEGMENT_SPLIT_BYTES: u64 = 2 * 1024 * 1024; // 2 MB minimum to split into parallel segments
const MIN_STEAL_BYTES: u64 = 128 * 1024; // 128 KB minimum remaining to split/steal
const ENDGAME_MAX_BYTES: u64 = 6 * 1024 * 1024; // Hedge/race slow tail segments <= 6 MB in Endgame mode!
const MAX_ENDGAME_RACERS: usize = 10; // Up to 10 fast idle workers can race lagging final tails
const WRITE_BUF_CAPACITY: usize = 256 * 1024; // 256 KB reusable buffer per worker (zero per-chunk allocs)
const MAX_GLOBAL_CONNECTIONS: usize = 96;
const INIT_CONNECTIONS_PER_FILE: usize = 32; // Instant 32-conn launch eliminates cold-start valley!
const MAX_CONNECTIONS_PER_FILE: usize = 48; // Ramps to 48 in 300ms when zero host errors occur!
const MAX_RETRIES_PER_SEGMENT: u32 = 8;

// Responsive stall recovery & slow-connection shedding (eliminates last-few-percent crawl!)
const STALL_TIMEOUT: Duration = Duration::from_millis(3000);
const SHED_GRACE: Duration = Duration::from_millis(2200);
const SHED_MIN_BYTES: u64 = 256 * 1024;
const SHED_MIN_REMAINING_SECS: f64 = 1.8;
const SHED_RATIO: f64 = 0.25; // Shed lagging tail sockets (< 25% of peer average) quickly

pub const PART_EXT: &str = ".flgpart";
pub const META_EXT: &str = ".flgmeta";

// --------------------------------------------------------------------------- HTTP Bulk Client

#[cfg(test)]
pub fn build_download_client() -> reqwest::Client {
    reqwest::Client::builder()
        .http1_only() // Separate TCP sockets per segment avoids HTTP/2 single-cwnd bottleneck
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(20)))
        .pool_max_idle_per_host(MAX_GLOBAL_CONNECTIONS)
        .pool_idle_timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(8))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()
        .expect("download HTTP client build")
}

pub fn build_download_client_with_dns<R: reqwest::dns::Resolve + 'static>(dns: Arc<R>) -> reqwest::Client {
    reqwest::Client::builder()
        .dns_resolver(dns)
        .http1_only() // Separate TCP sockets per segment avoids HTTP/2 single-cwnd bottleneck
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(20)))
        .pool_max_idle_per_host(MAX_GLOBAL_CONNECTIONS)
        .pool_idle_timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(8))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()
        .expect("download HTTP client build")
}

/// Guards against saving an HTML error/challenge page as a binary archive (`.rar`, `.bin`, `.7z`, etc.).
pub fn is_unexpected_html_response(filename: &str, content_type: &str) -> bool {
    let ct = content_type.to_lowercase();
    if !ct.contains("text/html") && !ct.contains("application/xhtml") {
        return false;
    }
    let low = filename.to_lowercase();
    !(low.ends_with(".html") || low.ends_with(".htm") || low.ends_with(".txt"))
}

/// Guards against CDNs/proxies ignoring `Accept-Encoding: identity` and sending compressed
/// (`gzip`, `br`, `deflate`, `zstd`) bodies when we write raw bytes directly to disk.
pub fn has_unexpected_content_encoding(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get_all(reqwest::header::CONTENT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| {
            let trimmed = v.trim();
            !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("identity")
        })
}

/// Rolling 10-second byte/time window for smooth, non-bouncing ETA calculations on spiky Wi-Fi.
pub struct RollingSpeedWindow {
    samples: std::collections::VecDeque<(Instant, u64)>,
}

impl RollingSpeedWindow {
    pub fn new() -> Self {
        Self {
            samples: std::collections::VecDeque::with_capacity(40),
        }
    }

    pub fn record(&mut self, now: Instant, total_bytes: u64) -> u64 {
        self.samples.push_back((now, total_bytes));
        while let Some(&(t, _)) = self.samples.front() {
            if now.duration_since(t) > Duration::from_secs(10) && self.samples.len() > 2 {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        let Some(&(first_t, first_b)) = self.samples.front() else {
            return 0;
        };
        let dt = now.duration_since(first_t).as_secs_f64();
        if dt < 0.35 || total_bytes <= first_b {
            return 0;
        }
        ((total_bytes - first_b) as f64 / dt).round() as u64
    }
}

// --------------------------------------------------------------------------- NTFS Sparse File Helper

/// Marks a newly allocated `.flgpart` file sparse on Windows NTFS so high-offset segment writes
/// do NOT trigger multi-second synchronous zero-filling of gigabytes on disk.
/// Cleared back to normal once all segments finish writing.
#[cfg(windows)]
fn set_sparse_file(file: &File, enable: bool) -> bool {
    use std::os::windows::io::AsRawHandle;

    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

    #[repr(C)]
    struct FileSetSparseBuffer {
        set_sparse: u8,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            h_device: *mut std::ffi::c_void,
            dw_io_control_code: u32,
            lp_in_buffer: *const std::ffi::c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut std::ffi::c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }

    let input = FileSetSparseBuffer {
        set_sparse: u8::from(enable),
    };
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            (&raw const input).cast(),
            std::mem::size_of::<FileSetSparseBuffer>() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    ok != 0
}

#[cfg(not(windows))]
fn set_sparse_file(_file: &File, _enable: bool) -> bool {
    false
}

// --------------------------------------------------------------------------- Resume Metadata & Part Helpers

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentMeta {
    pub start: u64,
    pub end: u64,
    pub pos: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeMeta {
    pub total_size: u64,
    pub etag: String,
    #[serde(default)]
    pub last_modified: String,
    #[serde(default)]
    pub clean_shutdown: bool,
    pub segments: Vec<SegmentMeta>,
}

/// Verifies that `segments` form a complete, gap-free, overlap-free partition of `[0, total_size)`
/// and that every segment satisfies `start <= pos <= end`.
fn validate_segment_coverage(segments: &[SegmentMeta], total_size: u64) -> bool {
    if total_size == 0 || segments.is_empty() {
        return false;
    }
    let mut sorted: Vec<(u64, u64, u64)> = segments
        .iter()
        .map(|s| (s.start, s.end, s.pos))
        .collect();
    sorted.sort_by_key(|&(start, _, _)| start);

    let mut cursor = 0u64;
    for (start, end, pos) in sorted {
        if start != cursor || start >= end || pos < start || pos > end {
            return false;
        }
        cursor = end;
    }
    cursor == total_size
}

pub fn part_path(save_dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename, "download");
    save_dir.join(format!("{safe}{PART_EXT}"))
}

pub fn meta_path(save_dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename, "download");
    save_dir.join(format!("{safe}{META_EXT}"))
}

/// Removes unfinished `.flgpart` and `.flgmeta` files for a filename, returning true if anything was removed.
/// Retries briefly on Windows in case a just-aborted worker task takes a few milliseconds to drop its handle.
pub fn remove_partial_files(save_dir: &Path, filename: &str) -> bool {
    let pp = part_path(save_dir, filename);
    let mp = meta_path(save_dir, filename);
    let tmp = mp.with_extension("flgmeta.tmp");
    let remove_retry = |p: &Path| -> bool {
        for attempt in 0..8 {
            if !p.is_file() {
                return false;
            }
            if std::fs::remove_file(p).is_ok() {
                return true;
            }
            if attempt < 7 {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        false
    };
    let mut removed = false;
    if remove_retry(&pp) {
        removed = true;
    }
    if remove_retry(&mp) {
        removed = true;
    }
    let _ = remove_retry(&tmp);
    removed
}

/// Checks if a resumable partial download exists on disk and returns `(downloaded_bytes, total_bytes)`.
pub fn partial_download_progress(save_dir: &Path, filename: &str) -> Option<(u64, u64)> {
    let mp = meta_path(save_dir, filename);
    let pp = part_path(save_dir, filename);
    if !mp.is_file() || !pp.is_file() {
        return None;
    }
    let meta: ResumeMeta = std::fs::read_to_string(&mp)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())?;
    if meta.total_size == 0 || meta.segments.is_empty() {
        return None;
    }
    let done: u64 = meta
        .segments
        .iter()
        .map(|s| s.pos.saturating_sub(s.start).min(s.end.saturating_sub(s.start)))
        .sum();
    if done == 0 || done >= meta.total_size {
        return None;
    }
    Some((done, meta.total_size))
}

fn save_resume_meta(path: &Path, meta: &ResumeMeta) {
    if let Ok(json) = serde_json::to_string(meta) {
        let tmp = path.with_extension("flgmeta.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

// --------------------------------------------------------------------------- Active Size & Throughput Auto Optimizer

/// Picks the optimal initial concurrent file count based on observed part size:
/// - <= 620 MB (e.g. 500 MB FitGirl parts): 3 files at once
/// - > 620 MB (e.g. 1 GB–2 GB parts):       2 files at once (with 16 connections each!)
pub fn recommended_files_for_size(file_size: u64) -> usize {
    if file_size == 0 {
        2
    } else if file_size <= 620 * 1024 * 1024 {
        3
    } else {
        2
    }
}

/// Picks optimal segment connections per file (16 for single files, 12–16 for multi-file
/// within the 64 global connection budget) — hits peak line speed without triggering
/// per-IP connection throttling on FuckingFast / FileKeeper / CDNs.
/// Picks initial segment connections per file (32 for single file, 24 for 2 files, 16–20 for 3–5 files)
/// within the 96 global connection budget for zero cold-start delay.
pub fn optimal_segments_per_file(file_size: u64, active_files: usize) -> usize {
    if file_size < MIN_SEGMENT_SPLIT_BYTES {
        return 1;
    }
    let desired = if file_size <= 16 * 1024 * 1024 {
        12
    } else if active_files <= 1 {
        INIT_CONNECTIONS_PER_FILE
    } else if active_files == 2 {
        24
    } else {
        20
    };
    let budget = (MAX_GLOBAL_CONNECTIONS / active_files.max(1)).max(8);
    desired.min(budget).clamp(1, INIT_CONNECTIONS_PER_FILE)
}

fn max_ramp_connections_for_file(file_size: u64, active_files: usize) -> usize {
    if file_size < 16 * 1024 * 1024 {
        return INIT_CONNECTIONS_PER_FILE;
    }
    let budget = (MAX_GLOBAL_CONNECTIONS / active_files.max(1)).max(INIT_CONNECTIONS_PER_FILE);
    budget.clamp(INIT_CONNECTIONS_PER_FILE, MAX_CONNECTIONS_PER_FILE)
}

#[derive(Debug)]
struct SpeedBucket {
    tokens: f64,
    last_refill: Instant,
}

#[derive(Debug)]
pub struct AdaptiveController {
    pub auto: bool,
    target_files: AtomicUsize,
    rate_limit_hits: AtomicUsize,
    active_connections: AtomicUsize,
    speed_limit_bps: AtomicU64,
    speed_bucket: Mutex<SpeedBucket>,
    last_eval: Mutex<AdaptiveState>,
}

#[derive(Debug)]
struct AdaptiveState {
    last_tick: Instant,
    cooldown_until: Instant,
    prev_bps: u64,
    prev_target: usize,
    sized_initialized: bool,
    plateau_locked: bool,
}

impl AdaptiveController {
    #[cfg(test)]
    pub fn new(auto: bool, manual_count: u32) -> Self {
        Self::new_with_hint(auto, manual_count, 0)
    }

    pub fn new_with_hint(auto: bool, manual_count: u32, known_file_size: u64) -> Self {
        let init = if auto {
            recommended_files_for_size(known_file_size)
        } else {
            manual_count.clamp(1, 5) as usize
        };
        let now = Instant::now();
        Self {
            auto,
            target_files: AtomicUsize::new(init),
            rate_limit_hits: AtomicUsize::new(0),
            active_connections: AtomicUsize::new(0),
            speed_limit_bps: AtomicU64::new(0),
            speed_bucket: Mutex::new(SpeedBucket {
                tokens: 0.0,
                last_refill: now,
            }),
            last_eval: Mutex::new(AdaptiveState {
                last_tick: now,
                cooldown_until: now,
                prev_bps: 0,
                prev_target: init,
                sized_initialized: known_file_size > 0,
                plateau_locked: false,
            }),
        }
    }

    pub fn set_speed_limit_bps(&self, limit_bps: u64) {
        self.speed_limit_bps.store(limit_bps, Ordering::Relaxed);
    }

    /// Global non-blocking token bucket pacing across all active workers (0 = unlimited, zero overhead).
    pub async fn throttle_bytes(&self, bytes: u64, cancel: &AtomicBool) {
        let limit = self.speed_limit_bps.load(Ordering::Relaxed);
        if limit == 0 || bytes == 0 {
            return;
        }
        let wait = {
            let mut b = self.speed_bucket.lock().unwrap();
            let now = Instant::now();
            let dt = now.duration_since(b.last_refill).as_secs_f64();
            b.last_refill = now;
            let cap = (limit as f64 * 0.25).max(bytes as f64);
            b.tokens = (b.tokens + dt * limit as f64).min(cap);
            b.tokens -= bytes as f64;
            if b.tokens < 0.0 {
                let secs = (-b.tokens / limit as f64).min(0.5);
                Duration::from_secs_f64(secs)
            } else {
                Duration::ZERO
            }
        };
        if !wait.is_zero() && !cancel.load(Ordering::Relaxed) {
            tokio::time::sleep(wait).await;
        }
    }

    pub fn target_files(&self) -> usize {
        self.target_files.load(Ordering::Relaxed).clamp(1, 5)
    }

    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::Relaxed)
    }

    pub fn add_connections(&self, n: usize) {
        self.active_connections.fetch_add(n, Ordering::Relaxed);
    }

    pub fn sub_connections(&self, n: usize) {
        let mut cur = self.active_connections.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_sub(n);
            match self.active_connections.compare_exchange_weak(
                cur,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn notify_file_size(&self, size: u64) {
        if !self.auto || size == 0 {
            return;
        }
        let mut st = self.last_eval.lock().unwrap();
        if !st.sized_initialized {
            st.sized_initialized = true;
            let rec = recommended_files_for_size(size);
            self.target_files.store(rec, Ordering::Relaxed);
            st.prev_target = rec;
        }
    }

    pub fn record_rate_limit(&self) {
        self.rate_limit_hits.fetch_add(1, Ordering::Relaxed);
        if !self.auto {
            return;
        }
        let mut st = self.last_eval.lock().unwrap();
        let cur = self.target_files.load(Ordering::Relaxed);
        if cur > 1 {
            let next = cur - 1;
            self.target_files.store(next, Ordering::Relaxed);
            st.prev_target = next;
        }
        st.plateau_locked = true;
        st.cooldown_until = Instant::now() + Duration::from_secs(20);
    }

    /// Actively hill-climbs parallel file count on ANY connection speed:
    /// - Fast 2.5s eval window so Auto reaches peak speed nearly 2x faster
    /// - File-duration awareness: on high-speed lines where 500 MB parts finish in < 18s,
    ///   eagerly climbs to 3–5 parallel files so TCP ramp-up valleys disappear completely
    /// - Locks in the sweet spot for 18s once bandwidth saturates (< 5% gain)
    /// - Backs off immediately on 429 rate limits
    pub fn evaluate(&self, total_bps: u64, active_count: usize, avg_file_size: u64) {
        if !self.auto || total_bps == 0 || active_count == 0 {
            return;
        }
        let mut st = self.last_eval.lock().unwrap();
        let now = Instant::now();
        if now < st.cooldown_until || now.duration_since(st.last_tick) < Duration::from_millis(2500) {
            return;
        }
        st.last_tick = now;

        let cur = self.target_files.load(Ordering::Relaxed);
        let hits = self.rate_limit_hits.swap(0, Ordering::Relaxed);
        if hits > 0 {
            if cur > 1 {
                self.target_files.store(cur - 1, Ordering::Relaxed);
                st.prev_target = cur - 1;
            }
            st.plateau_locked = true;
            st.cooldown_until = now + Duration::from_secs(18);
            st.prev_bps = total_bps;
            return;
        }

        // If individual files complete very quickly (< 18s), ramp-up overhead hurts low concurrency;
        // bias upward so at least 3 files stay at full TCP window simultaneously.
        let per_file_bps = (total_bps / active_count as u64).max(1);
        let fast_turnover = avg_file_size > 0 && (avg_file_size / per_file_bps) < 18;
        if fast_turnover && cur < 3 {
            self.target_files.store(3, Ordering::Relaxed);
            st.prev_target = cur;
            st.prev_bps = total_bps;
            return;
        }

        if st.prev_bps == 0 {
            st.prev_bps = total_bps;
            st.prev_target = cur;
            if cur < 5 && active_count >= cur {
                self.target_files.store(cur + 1, Ordering::Relaxed);
            }
            return;
        }

        if cur > st.prev_target {
            // Keep probe if aggregate speed grew >= 5% (or file turnover is ultra-fast)
            if total_bps >= (st.prev_bps * 105) / 100 || (fast_turnover && total_bps >= st.prev_bps) {
                st.prev_target = cur;
                st.prev_bps = total_bps;
                if cur < 5 {
                    self.target_files.store(cur + 1, Ordering::Relaxed);
                } else {
                    st.plateau_locked = true;
                    st.cooldown_until = now + Duration::from_secs(18);
                }
            } else {
                let back = st.prev_target.max(1);
                self.target_files.store(back, Ordering::Relaxed);
                st.prev_target = back;
                st.prev_bps = total_bps;
                st.plateau_locked = true;
                st.cooldown_until = now + Duration::from_secs(18);
            }
        } else {
            let dropped = total_bps < (st.prev_bps * 82) / 100;
            st.prev_bps = total_bps;
            if (!st.plateau_locked || dropped) && cur < 5 && active_count >= cur {
                st.plateau_locked = false;
                st.prev_target = cur;
                self.target_files.store(cur + 1, Ordering::Relaxed);
            }
        }
    }
}

// --------------------------------------------------------------------------- Live File Progress Handle

pub struct ActiveFileProgress {
    pub total_bytes: AtomicU64,
    pub downloaded_bytes: AtomicU64,
    pub speed_bps: AtomicU64,
}

impl ActiveFileProgress {
    pub fn new(_idx: usize) -> Self {
        Self {
            total_bytes: AtomicU64::new(0),
            downloaded_bytes: AtomicU64::new(0),
            speed_bps: AtomicU64::new(0),
        }
    }

    pub fn percent(&self) -> u32 {
        let tot = self.total_bytes.load(Ordering::Relaxed);
        if tot == 0 {
            return 0;
        }
        let done = self.downloaded_bytes.load(Ordering::Relaxed);
        ((done as f64 / tot as f64) * 100.0).round().clamp(0.0, 100.0) as u32
    }

    /// Returns true when this file is in its "tail" (<= 8 seconds left OR >= 78% done),
    /// signaling the orchestrator to speculatively start warming up the next queued file!
    pub fn ready_for_tail_overlap(&self) -> bool {
        let tot = self.total_bytes.load(Ordering::Relaxed);
        if tot == 0 {
            return false;
        }
        let done = self.downloaded_bytes.load(Ordering::Relaxed);
        let rem = tot.saturating_sub(done);
        let pct = (done * 100) / tot;
        if pct >= 78 {
            return true;
        }
        let spd = self.speed_bps.load(Ordering::Relaxed);
        spd > 0 && (rem / spd) <= 8
    }
}

// --------------------------------------------------------------------------- Dynamic Work-Stealing Segment Pool

struct LiveSegment {
    start: u64,
    end: Arc<AtomicU64>,
    pos: Arc<AtomicU64>,
    write_lock: Arc<Mutex<()>>,
    claimed: bool,
    racers: u8,
    worker_speed_bps: f64,
    last_active: Instant,
}

type ClaimedSegment = (usize, Arc<AtomicU64>, Arc<AtomicU64>, Arc<Mutex<()>>);

struct SegmentPool {
    segments: Vec<LiveSegment>,
    total_size: u64,
    etag: String,
    last_modified: String,
    meta_path: PathBuf,
    last_meta_save: Instant,
    range_supported: bool,
    endgame_racers: usize,
}

impl SegmentPool {
    fn from_fresh(
        total_size: u64,
        etag: String,
        last_modified: String,
        count: usize,
        meta_path: PathBuf,
    ) -> Self {
        let count = count.max(1) as u64;
        let chunk = total_size / count;
        let now = Instant::now();
        let mut segments = Vec::with_capacity(count as usize);
        for i in 0..count {
            let start = i * chunk;
            let end = if i == count - 1 { total_size } else { (i + 1) * chunk };
            if start < end {
                segments.push(LiveSegment {
                    start,
                    end: Arc::new(AtomicU64::new(end)),
                    pos: Arc::new(AtomicU64::new(start)),
                    write_lock: Arc::new(Mutex::new(())),
                    claimed: false,
                    racers: 0,
                    worker_speed_bps: 0.0,
                    last_active: now,
                });
            }
        }
        Self {
            segments,
            total_size,
            etag,
            last_modified,
            meta_path,
            last_meta_save: now,
            range_supported: true,
            endgame_racers: 0,
        }
    }

    fn from_resume(meta: ResumeMeta, meta_path: PathBuf) -> Self {
        let now = Instant::now();
        let segments = meta
            .segments
            .into_iter()
            .map(|s| LiveSegment {
                start: s.start,
                end: Arc::new(AtomicU64::new(s.end)),
                pos: Arc::new(AtomicU64::new(s.pos.clamp(s.start, s.end))),
                write_lock: Arc::new(Mutex::new(())),
                claimed: false,
                racers: 0,
                worker_speed_bps: 0.0,
                last_active: now,
            })
            .collect();
        Self {
            segments,
            total_size: meta.total_size,
            etag: meta.etag,
            last_modified: meta.last_modified,
            meta_path,
            last_meta_save: now,
            range_supported: true,
            endgame_racers: 0,
        }
    }

    /// Marks segment 0 as already claimed by the live streaming Connection #0 (zero wasted probe!).
    fn claim_initial_zero(&mut self) -> Option<ClaimedSegment> {
        let seg = self.segments.first_mut()?;
        seg.claimed = true;
        seg.last_active = Instant::now();
        Some((0, seg.pos.clone(), seg.end.clone(), seg.write_lock.clone()))
    }

    /// Server ignored `Range` headers: safely hand the entire file back to Connection #0 ONLY if
    /// Connection #0 is still active and no other segment has committed any bytes yet!
    fn collapse_to_single_stream(&mut self) -> bool {
        if self.segments.len() <= 1 || !self.segments[0].claimed {
            return false;
        }
        let others_untouched = self
            .segments
            .iter()
            .skip(1)
            .all(|s| s.pos.load(Ordering::Acquire) == s.start);
        if !others_untouched {
            return false;
        }
        self.range_supported = false;
        self.segments[0].end.store(self.total_size, Ordering::SeqCst);
        self.segments.truncate(1);
        true
    }

    fn total_written(&self) -> u64 {
        self.segments
            .iter()
            .map(|s| {
                let end = s.end.load(Ordering::Acquire);
                let pos = s.pos.load(Ordering::Acquire);
                pos.saturating_sub(s.start).min(end.saturating_sub(s.start))
            })
            .sum()
    }

    fn to_meta(&self, clean_shutdown: bool) -> ResumeMeta {
        ResumeMeta {
            total_size: self.total_size,
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
            clean_shutdown,
            segments: self
                .segments
                .iter()
                .map(|s| SegmentMeta {
                    start: s.start,
                    end: s.end.load(Ordering::Acquire),
                    pos: s.pos.load(Ordering::Acquire),
                })
                .collect(),
        }
    }

    fn maybe_save_meta(&mut self, force: bool) {
        if force || self.last_meta_save.elapsed() >= Duration::from_secs(2) {
            self.last_meta_save = Instant::now();
            // Periodic saves during active download are NOT synced to disk yet -> clean_shutdown = false!
            let meta = self.to_meta(false);
            save_resume_meta(&self.meta_path, &meta);
        }
    }

    /// Persists resume metadata marked `clean_shutdown = true` — MUST ONLY be called AFTER
    /// all workers have stopped and `shared_file.sync_data()` has succeeded!
    fn save_clean_meta(&mut self) {
        self.last_meta_save = Instant::now();
        let meta = self.to_meta(true);
        save_resume_meta(&self.meta_path, &meta);
    }

    fn report_worker_stats(&mut self, seg_idx: usize, speed_bps: f64) {
        if let Some(seg) = self.segments.get_mut(seg_idx) {
            seg.worker_speed_bps = speed_bps;
            seg.last_active = Instant::now();
        }
    }

    /// Average speed of OTHER active workers on this file (used for slow-connection shedding).
    fn peer_average_speed(&self, exclude_idx: usize) -> (f64, usize) {
        let mut sum = 0.0;
        let mut cnt = 0usize;
        for (i, seg) in self.segments.iter().enumerate() {
            if i != exclude_idx && seg.claimed && seg.worker_speed_bps > 16_384.0 {
                sum += seg.worker_speed_bps;
                cnt += 1;
            }
        }
        if cnt == 0 { (0.0, 0) } else { (sum / cnt as f64, cnt) }
    }

    /// Returns true if at least one OTHER worker received data within the last 1.8s.
    fn peers_are_receiving(&self, exclude_idx: usize) -> bool {
        self.segments.iter().enumerate().any(|(i, seg)| {
            i != exclude_idx
                && seg.claimed
                && seg.worker_speed_bps > 0.0
                && seg.last_active.elapsed() < Duration::from_millis(1800)
        })
    }

    /// Claims the next unclaimed incomplete segment, OR dynamically steals the second half
    /// of the active segment with the longest remaining work (down to `MIN_STEAL_BYTES` = 128 KB!).
    fn claim_or_steal(&mut self) -> Option<ClaimedSegment> {
        if !self.range_supported {
            return None;
        }
        // 1. Prefer any unclaimed incomplete segment
        for (i, seg) in self.segments.iter_mut().enumerate() {
            let end = seg.end.load(Ordering::Relaxed);
            let pos = seg.pos.load(Ordering::Relaxed);
            if !seg.claimed && pos < end {
                seg.claimed = true;
                seg.worker_speed_bps = 0.0;
                seg.last_active = Instant::now();
                return Some((i, seg.pos.clone(), seg.end.clone(), seg.write_lock.clone()));
            }
        }

        // 2. Dynamic work-stealing: pick active segment with highest estimated remaining time (or largest remaining bytes)
        let mut best: Option<(usize, f64)> = None; // (idx, score)
        for (i, seg) in self.segments.iter().enumerate() {
            let end = seg.end.load(Ordering::Acquire);
            let pos = seg.pos.load(Ordering::Acquire);
            let rem = end.saturating_sub(pos);
            if rem >= MIN_STEAL_BYTES {
                // Score prioritizes slower/larger tails so fast freed workers help slowest peers first
                let score = if seg.worker_speed_bps > 8_192.0 {
                    rem as f64 / seg.worker_speed_bps
                } else {
                    rem as f64 / 65_536.0
                };
                if best.is_none_or(|(_, best_score)| score > best_score) {
                    best = Some((i, score));
                }
            }
        }

        if let Some((victim_idx, _)) = best {
            // Lock victim's write_lock while re-checking pos and shrinking end so the victim
            // can NEVER write a single byte at or past `mid` after the stolen segment is created!
            let stolen = {
                let victim = &self.segments[victim_idx];
                if let Ok(_wguard) = victim.write_lock.try_lock() {
                    let pos = victim.pos.load(Ordering::Acquire);
                    let old_end = victim.end.load(Ordering::Acquire);
                    let rem = old_end.saturating_sub(pos);
                    if rem >= MIN_STEAL_BYTES {
                        let half = (rem / 2) & !4095u64;
                        let min_step = (MIN_STEAL_BYTES / 2).min(rem / 2);
                        let mid = (pos + half).clamp(pos + min_step, old_end.saturating_sub(min_step));
                        if mid > pos && mid < old_end {
                            victim.end.store(mid, Ordering::SeqCst);
                            Some((mid, old_end))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((mid, old_end)) = stolen {
                let new_pos = Arc::new(AtomicU64::new(mid));
                let new_end = Arc::new(AtomicU64::new(old_end));
                let new_lock = Arc::new(Mutex::new(()));
                let new_idx = self.segments.len();
                self.segments.push(LiveSegment {
                    start: mid,
                    end: new_end.clone(),
                    pos: new_pos.clone(),
                    write_lock: new_lock.clone(),
                    claimed: true,
                    racers: 0,
                    worker_speed_bps: 0.0,
                    last_active: Instant::now(),
                });
                return Some((new_idx, new_pos, new_end, new_lock));
            }
        }

        // 3. Endgame Speculative Tail Racing (Hedged Requests):
        //    When all segments are claimed and only small slow tails remain (<= 2 MB),
        //    let up to MAX_ENDGAME_RACERS fast idle workers race the lagging tail segment
        //    at identical immutable byte offsets (serialized by write_lock) so 1 slow socket
        //    can NEVER stall completion or corrupt a single byte!
        if self.endgame_racers < MAX_ENDGAME_RACERS {
            let mut slow_tail: Option<(usize, u64)> = None;
            for (i, seg) in self.segments.iter().enumerate() {
                let end = seg.end.load(Ordering::Acquire);
                let pos = seg.pos.load(Ordering::Acquire);
                let rem = end.saturating_sub(pos);
                if rem > 0
                    && rem <= ENDGAME_MAX_BYTES
                    && seg.racers == 0
                    && slow_tail.is_none_or(|(_, best_rem)| rem > best_rem)
                {
                    slow_tail = Some((i, rem));
                }
            }
            if let Some((idx, _)) = slow_tail {
                self.segments[idx].racers += 1;
                self.endgame_racers += 1;
                return Some((
                    idx,
                    self.segments[idx].pos.clone(),
                    self.segments[idx].end.clone(),
                    self.segments[idx].write_lock.clone(),
                ));
            }
        }
        None
    }

    fn release(&mut self, idx: usize) {
        if let Some(seg) = self.segments.get_mut(idx) {
            if seg.racers > 0 {
                seg.racers -= 1;
                self.endgame_racers = self.endgame_racers.saturating_sub(1);
            } else {
                seg.claimed = false;
                seg.worker_speed_bps = 0.0;
            }
        }
    }

    fn all_complete(&self) -> bool {
        !self.segments.is_empty()
            && self
                .segments
                .iter()
                .all(|s| s.pos.load(Ordering::Acquire) >= s.end.load(Ordering::Acquire))
    }

    /// Final pre-rename mathematical invariant check: every byte in `[0, total_size)` must be
    /// covered by a contiguous, gap-free, overlap-free partition with `pos == end` on every segment.
    fn verify_complete_coverage(&self) -> Result<(), String> {
        let meta = self.to_meta(false);
        if !validate_segment_coverage(&meta.segments, self.total_size) {
            return Err("Internal segment coverage mismatch".into());
        }
        if !meta.segments.iter().all(|s| s.pos == s.end) {
            return Err("Download ended before all parts finished".into());
        }
        Ok(())
    }
}

// --------------------------------------------------------------------------- Probe & Async Offset Disk Writer

struct ProbeInfo {
    final_url: String,
    total_size: Option<u64>,
    supports_range: bool,
    etag: String,
    last_modified: String,
}

/// Parses `Content-Range: bytes <start>-<end>/<total>` -> `(start, end, Option<total>)`.
fn parse_content_range(header: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = header.trim().strip_prefix("bytes ")?.trim();
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_s, end_s) = range_part.trim().split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };
    Some((start, end, total))
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    parse_content_range(header).and_then(|(_, _, t)| t)
}

async fn probe_url(client: &reqwest::Client, url: &str) -> Result<ProbeInfo, (u16, String)> {
    let resp = client
        .get(url)
        .header("Range", "bytes=0-0")
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|e| (0u16, format!("Network error: {e}")))?;

    let status = resp.status().as_u16();
    let final_url = resp.url().to_string();
    if has_unexpected_content_encoding(resp.headers()) {
        return Err((status, "Server sent unexpected compressed encoding".into()));
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let last_modified = resp
        .headers()
        .get("last-modified")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if status == 206 {
        let total = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total);
        let _ = resp.bytes().await;
        return Ok(ProbeInfo {
            final_url,
            total_size: total,
            supports_range: total.is_some(),
            etag,
            last_modified,
        });
    }
    if status == 200 {
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let accept_ranges = resp
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        return Ok(ProbeInfo {
            final_url,
            total_size: total,
            supports_range: accept_ranges && total.is_some(),
            etag,
            last_modified,
        });
    }

    Err((status, format!("HTTP {status}")))
}

/// Fast 1-byte Range probe to discover exact file byte size from a direct download URL.
pub async fn probe_content_length(client: &reqwest::Client, url: &str) -> Option<u64> {
    probe_url(client, url).await.ok().and_then(|p| p.total_size)
}

#[cfg(windows)]
fn write_at_offset(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = file.seek_write(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "zero bytes written",
            ));
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_at_offset(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = file.write_at(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "zero bytes written",
            ));
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

enum StreamStop {
    Done,
    Cancelled,
    Fatal,
    Retry,
    ShedSlow,
}

#[allow(clippy::too_many_arguments)]
async fn stream_response_into_segment(
    mut resp: reqwest::Response,
    start_offset: u64,
    seg_idx: usize,
    pos_arc: &Arc<AtomicU64>,
    end_arc: &Arc<AtomicU64>,
    write_lock: &Arc<Mutex<()>>,
    pool: &Arc<Mutex<SegmentPool>>,
    shared_file: &Arc<File>,
    prog: &Arc<ActiveFileProgress>,
    adaptive: &Arc<AdaptiveController>,
    cancel: &Arc<AtomicBool>,
    fatal_err: &Arc<Mutex<Option<String>>>,
) -> StreamStop {
    let mut wbuf: Vec<u8> = Vec::with_capacity(WRITE_BUF_CAPACITY);
    // CRITICAL: Always start at the exact HTTP response offset (`start_offset`), NEVER reload
    // `pos_arc`, because an Endgame racer's HTTP response begins at the requested `cur_pos`
    // even if another worker advanced `pos_arc` while the request was in flight!
    let mut buf_start_offset = start_offset;
    let seg_started = Instant::now();
    let mut seg_bytes: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if fatal_err.lock().unwrap().is_some() {
            break;
        }
        if pos_arc.load(Ordering::Acquire) >= end_arc.load(Ordering::Acquire) {
            break;
        }

        // Stall detection: if silent for STALL_TIMEOUT while peers are receiving, reconnect cleanly
        let next_chunk = tokio::time::timeout(STALL_TIMEOUT, resp.chunk()).await;
        let chunk_opt = match next_chunk {
            Ok(Ok(opt)) => opt,
            Ok(Err(_)) => {
                if !wbuf.is_empty() {
                    if let Err(e) = flush_wbuf_direct(&mut wbuf, &mut buf_start_offset, pos_arc, end_arc, write_lock, shared_file, prog, pool) {
                        *fatal_err.lock().unwrap() = Some(e);
                        return StreamStop::Fatal;
                    }
                }
                return StreamStop::Retry;
            }
            Err(_) => {
                let peers_busy = pool.lock().unwrap().peers_are_receiving(seg_idx);
                if peers_busy {
                    if !wbuf.is_empty() {
                        if let Err(e) = flush_wbuf_direct(&mut wbuf, &mut buf_start_offset, pos_arc, end_arc, write_lock, shared_file, prog, pool) {
                            *fatal_err.lock().unwrap() = Some(e);
                            return StreamStop::Fatal;
                        }
                    }
                    return StreamStop::ShedSlow;
                }
                continue;
            }
        };

        let Some(chunk) = chunk_opt else {
            break;
        };

        let live_end = end_arc.load(Ordering::Acquire);
        let buffered_end = buf_start_offset + wbuf.len() as u64;
        if buffered_end >= live_end {
            break;
        }
        let max_take = (live_end - buffered_end) as usize;
        let slice = if chunk.len() > max_take {
            &chunk[..max_take]
        } else {
            &chunk[..]
        };

        wbuf.extend_from_slice(slice);
        seg_bytes += slice.len() as u64;
        adaptive.throttle_bytes(slice.len() as u64, cancel).await;

        let reached_end = (buf_start_offset + wbuf.len() as u64) >= live_end;
        if wbuf.len() >= WRITE_BUF_CAPACITY || reached_end {
            if let Err(e) = flush_wbuf_direct(&mut wbuf, &mut buf_start_offset, pos_arc, end_arc, write_lock, shared_file, prog, pool) {
                *fatal_err.lock().unwrap() = Some(e);
                return StreamStop::Fatal;
            }

            // Update worker moving speed & check slow-connection shedding
            let elapsed = seg_started.elapsed();
            if elapsed >= Duration::from_millis(500) && seg_bytes >= 128 * 1024 {
                let my_bps = seg_bytes as f64 / elapsed.as_secs_f64();
                let should_shed = {
                    let mut p = pool.lock().unwrap();
                    p.report_worker_stats(seg_idx, my_bps);
                    if elapsed >= SHED_GRACE && seg_bytes >= SHED_MIN_BYTES {
                        let (peer_avg, peer_cnt) = p.peer_average_speed(seg_idx);
                        let rem = end_arc.load(Ordering::Acquire).saturating_sub(pos_arc.load(Ordering::Acquire));
                        let est_rem_secs = if my_bps > 1.0 { rem as f64 / my_bps } else { 99.0 };
                        peer_cnt >= 3
                            && peer_avg > 512_000.0
                            && my_bps < peer_avg * SHED_RATIO
                            && est_rem_secs > SHED_MIN_REMAINING_SECS
                    } else {
                        false
                    }
                };
                if should_shed {
                    return StreamStop::ShedSlow;
                }
            }

            if pos_arc.load(Ordering::Acquire) >= end_arc.load(Ordering::Acquire) {
                break;
            }
        }
    }

    if !wbuf.is_empty() {
        if let Err(e) = flush_wbuf_direct(&mut wbuf, &mut buf_start_offset, pos_arc, end_arc, write_lock, shared_file, prog, pool) {
            *fatal_err.lock().unwrap() = Some(e);
            return StreamStop::Fatal;
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return StreamStop::Cancelled;
    }
    if fatal_err.lock().unwrap().is_some() {
        return StreamStop::Fatal;
    }
    let final_end = end_arc.load(Ordering::Acquire);
    if buf_start_offset >= final_end || pos_arc.load(Ordering::Acquire) >= final_end {
        StreamStop::Done
    } else {
        StreamStop::Retry
    }
}

/// Zero-allocation direct parallel offset write (`OVERLAPPED` `seek_write` on Windows NTFS page cache).
/// Per-segment `write_lock` guarantees non-overlapping, strictly contiguous writes even when
/// Endgame racers or work-stealing splits operate on the same segment!
#[allow(clippy::too_many_arguments)]
fn flush_wbuf_direct(
    wbuf: &mut Vec<u8>,
    buf_start_offset: &mut u64,
    pos_arc: &Arc<AtomicU64>,
    end_arc: &Arc<AtomicU64>,
    write_lock: &Arc<Mutex<()>>,
    shared_file: &Arc<File>,
    prog: &Arc<ActiveFileProgress>,
    pool: &Arc<Mutex<SegmentPool>>,
) -> Result<(), String> {
    if wbuf.is_empty() {
        return Ok(());
    }
    {
        let _wguard = write_lock.lock().unwrap();
        let live_end = end_arc.load(Ordering::Acquire);
        let cur_committed = pos_arc.load(Ordering::Acquire);
        let buf_start = *buf_start_offset;
        let allowed = live_end.saturating_sub(buf_start) as usize;
        let flush_len = wbuf.len().min(allowed);
        if flush_len > 0 {
            let buf_end = buf_start + flush_len as u64;
            if buf_start > cur_committed {
                // Defensive guard: a worker must never leave an unwritten hole before `buf_start`
                wbuf.clear();
                return Err("Internal segment offset mismatch".into());
            }
            if buf_end > cur_committed {
                let write_from = cur_committed;
                let skip = (write_from - buf_start) as usize;
                write_at_offset(shared_file, &wbuf[skip..flush_len], write_from)
                    .map_err(|e| format!("Disk write error: {e}"))?;
                pos_arc.store(buf_end, Ordering::Release);
                prog.downloaded_bytes
                    .fetch_add(buf_end - write_from, Ordering::Relaxed);
            }
            *buf_start_offset = buf_end;
        }
        wbuf.clear();
    }

    if let Ok(mut p) = pool.try_lock() {
        p.maybe_save_meta(false);
    }
    Ok(())
}

// --------------------------------------------------------------------------- Main Per-File Segmented Download

pub enum DownloadOutcome {
    Completed { bytes: u64 },
    Cancelled,
    Failed(String),
}

/// Races an async I/O future against the `cancel` flag (50ms poll) so stalled HTTP connects,
/// reads, or retries abort immediately instead of hanging cancel/pause for 12–20 seconds!
async fn cancelable<T, F>(cancel: &AtomicBool, fut: F) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    tokio::pin!(fut);
    loop {
        tokio::select! {
            val = &mut fut => return Some(val),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
            }
        }
    }
}

pub struct SegmentedDownloadJob {
    pub client: reqwest::Client,
    pub initial_url: String,
    pub filename: String,
    pub save_dir: PathBuf,
    pub active_files_hint: usize,
    pub progress: Arc<ActiveFileProgress>,
    pub adaptive: Arc<AdaptiveController>,
    pub cancel: Arc<AtomicBool>,
}

pub async fn download_file_segmented<F, Fut>(
    job: SegmentedDownloadJob,
    refresh_url: F,
) -> DownloadOutcome
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<String>> + Send,
{
    let SegmentedDownloadJob {
        client,
        initial_url,
        filename,
        save_dir,
        active_files_hint,
        progress,
        adaptive,
        cancel,
    } = job;

    let safe_name = sanitize_filename(&filename, "download");
    let final_path = save_dir.join(&safe_name);
    let p_path = part_path(&save_dir, &safe_name);
    let m_path = meta_path(&save_dir, &safe_name);

    let has_existing_resume = p_path.is_file() && m_path.is_file();
    let mut current_url = initial_url;

    // 1. ZERO-WASTE CONNECTION #0:
    //    - On fresh downloads, send a plain GET (no Range) so Connection #0 acts as BOTH probe AND Segment 0!
    //      The moment headers arrive, Connection #0 streams byte 0 immediately while N-1 workers split the rest!
    //    - On resumes, do a 1-byte Range probe to verify total_size + ETag before resuming segments.
    let mut live_conn0: Option<reqwest::Response> = None;
    let (total_size, supports_range, etag, last_modified) = if has_existing_resume {
        let Some(probe_res) = cancelable(&cancel, probe_url(&client, &current_url)).await else {
            return DownloadOutcome::Cancelled;
        };
        let probe = match probe_res {
            Ok(p) => p,
            Err((status, err)) => {
                if matches!(status, 403 | 404 | 410) {
                    if let Some(Some(fresh)) = cancelable(&cancel, refresh_url()).await {
                        current_url = fresh;
                        let Some(p2_res) = cancelable(&cancel, probe_url(&client, &current_url)).await else {
                            return DownloadOutcome::Cancelled;
                        };
                        match p2_res {
                            Ok(p) => p,
                            Err((_, e2)) => return DownloadOutcome::Failed(e2),
                        }
                    } else if cancel.load(Ordering::Relaxed) {
                        return DownloadOutcome::Cancelled;
                    } else {
                        return DownloadOutcome::Failed(err);
                    }
                } else {
                    if status == 429 {
                        adaptive.record_rate_limit();
                    }
                    return DownloadOutcome::Failed(err);
                }
            }
        };
        current_url = probe.final_url;
        (
            probe.total_size.unwrap_or(0),
            probe.supports_range,
            probe.etag,
            probe.last_modified,
        )
    } else {
        // Fresh download: plain GET streams immediately with ZERO wasted probe RTT!
        let Some(mut resp_res) = cancelable(
            &cancel,
            client
                .get(&current_url)
                .header("Accept-Encoding", "identity")
                .send(),
        )
        .await
        else {
            return DownloadOutcome::Cancelled;
        };

        if let Ok(ref r) = resp_res {
            let st = r.status().as_u16();
            if matches!(st, 403 | 404 | 410) {
                if let Some(Some(fresh)) = cancelable(&cancel, refresh_url()).await {
                    current_url = fresh;
                    let Some(r2) = cancelable(
                        &cancel,
                        client
                            .get(&current_url)
                            .header("Accept-Encoding", "identity")
                            .send(),
                    )
                    .await
                    else {
                        return DownloadOutcome::Cancelled;
                    };
                    resp_res = r2;
                } else if cancel.load(Ordering::Relaxed) {
                    return DownloadOutcome::Cancelled;
                }
            } else if st == 429 {
                adaptive.record_rate_limit();
            }
        }

        let resp = match resp_res {
            Ok(r) if r.status().as_u16() == 200 => r,
            Ok(r) if r.status().as_u16() == 206
                && r.headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range)
                    .is_some_and(|(s, _, _)| s == 0) =>
            {
                r
            }
            Ok(r) => return DownloadOutcome::Failed(format!("HTTP {}", r.status().as_u16())),
            Err(e) => return DownloadOutcome::Failed(format!("Network error: {e}")),
        };

        if has_unexpected_content_encoding(resp.headers()) {
            return DownloadOutcome::Failed("Server sent unexpected compressed encoding".into());
        }

        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if is_unexpected_html_response(&safe_name, ct) {
            return DownloadOutcome::Failed("Server returned a webpage instead of the file".into());
        }

        current_url = resp.url().to_string();
        let total = if resp.status().as_u16() == 206 {
            resp.headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total)
                .unwrap_or(0)
        } else {
            resp.content_length().unwrap_or(0)
        };
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let last_modified = resp
            .headers()
            .get("last-modified")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let explicit_no_range = resp
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("none"));
        live_conn0 = Some(resp);
        (
            total,
            !explicit_no_range && total >= MIN_SEGMENT_SPLIT_BYTES,
            etag,
            last_modified,
        )
    };

    if cancel.load(Ordering::Relaxed) {
        return DownloadOutcome::Cancelled;
    }

    if total_size > 0 {
        progress.total_bytes.store(total_size, Ordering::Relaxed);
        adaptive.notify_file_size(total_size);
    }

    // 2. Small file or non-Range server: stream directly on the ALREADY-OPEN live Connection #0!
    if !supports_range || total_size < MIN_SEGMENT_SPLIT_BYTES {
        return download_single_stream(
            &client,
            live_conn0,
            &current_url,
            &p_path,
            &final_path,
            &m_path,
            progress,
            cancel,
        )
        .await;
    }

    // 3. Open sparse `.flgpart` file and initialize/resume segment pool.
    //    ONLY trust resume metadata if:
    //    - `clean_shutdown == true` (all bytes were synced via `sync_data()` before saving)
    //    - `.flgpart` length matches `total_size`
    //    - `etag` / `last_modified` validator matches
    //    - segments form a complete, gap-free, overlap-free partition of `[0, total_size)`
    let seg_count = optimal_segments_per_file(total_size, active_files_hint);
    let part_len_matches = p_path
        .metadata()
        .map(|m| m.len() == total_size)
        .unwrap_or(false);
    let existing_meta: Option<ResumeMeta> = if has_existing_resume && part_len_matches {
        std::fs::read_to_string(&m_path)
            .ok()
            .and_then(|s| serde_json::from_str::<ResumeMeta>(&s).ok())
            .filter(|m| {
                let etag_ok = m.etag.is_empty() || etag.is_empty() || m.etag == etag;
                let lm_ok = !m.etag.is_empty()
                    || m.last_modified.is_empty()
                    || last_modified.is_empty()
                    || m.last_modified == last_modified;
                m.clean_shutdown
                    && m.total_size == total_size
                    && etag_ok
                    && lm_ok
                    && validate_segment_coverage(&m.segments, total_size)
            })
    } else {
        None
    };

    let file = match OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&p_path)
    {
        Ok(f) => f,
        Err(e) => return DownloadOutcome::Failed(format!("Disk error: {e}")),
    };

    let is_fresh = existing_meta.is_none();
    let marked_sparse = if is_fresh {
        // Clear any leftover/untrusted partial bytes before allocating fresh sparse file!
        if let Err(e) = file.set_len(0) {
            return DownloadOutcome::Failed(format!("Could not reset partial file: {e}"));
        }
        let sp = set_sparse_file(&file, true);
        if let Err(e) = file.set_len(total_size) {
            return DownloadOutcome::Failed(format!("Could not allocate file space: {e}"));
        }
        sp
    } else {
        false
    };

    let pool = Arc::new(Mutex::new(match existing_meta {
        Some(meta) => SegmentPool::from_resume(meta, m_path.clone()),
        None => SegmentPool::from_fresh(
            total_size,
            etag.clone(),
            last_modified.clone(),
            seg_count,
            m_path.clone(),
        ),
    }));

    let already_written = pool.lock().unwrap().total_written();
    progress.downloaded_bytes.store(already_written, Ordering::Relaxed);
    // Mark in-progress metadata with `clean_shutdown = false` until cleanly synced on exit!
    pool.lock().unwrap().maybe_save_meta(true);

    // 4. Parallel lock-free offset writes via shared Windows OVERLAPPED file handle
    let shared_file = Arc::new(file);
    let fatal_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let shared_url = Arc::new(Mutex::new(current_url));
    let safe_name_arc = Arc::new(safe_name.clone());
    let expected_etag_arc = Arc::new(etag.clone());
    let refresh_fn = Arc::new(refresh_url);
    let refresh_lock = Arc::new(tokio::sync::Mutex::new(()));
    let host_throttle_hits = Arc::new(AtomicUsize::new(0));
    let max_ramp = max_ramp_connections_for_file(total_size, active_files_hint);

    // Helper closure factory for spawning a segmented worker (initial wave + dynamic adaptive ramp-up waves!)
    let spawn_worker = |join_set: &mut tokio::task::JoinSet<()>, initial_resp: Option<reqwest::Response>| {
        let client_c = client.clone();
        let pool_c = pool.clone();
        let file_c = shared_file.clone();
        let url_c = shared_url.clone();
        let name_c = safe_name_arc.clone();
        let etag_c = expected_etag_arc.clone();
        let refresh_c = refresh_fn.clone();
        let refresh_lock_c = refresh_lock.clone();
        let prog_c = progress.clone();
        let adapt_c = adaptive.clone();
        let cancel_c = cancel.clone();
        let err_c = fatal_err.clone();
        let throttle_c = host_throttle_hits.clone();

        join_set.spawn(async move {
            // If this is Worker 0 carrying the already-streaming initial GET response, stream Segment 0 immediately!
            if let Some(resp0) = initial_resp {
                let claimed0 = pool_c.lock().unwrap().claim_initial_zero();
                if let Some((seg_idx, pos_arc, end_arc, write_lock)) = claimed0 {
                    let stop = stream_response_into_segment(
                        resp0,
                        0,
                        seg_idx,
                        &pos_arc,
                        &end_arc,
                        &write_lock,
                        &pool_c,
                        &file_c,
                        &prog_c,
                        &adapt_c,
                        &cancel_c,
                        &err_c,
                    )
                    .await;
                    pool_c.lock().unwrap().release(seg_idx);
                    if matches!(stop, StreamStop::Cancelled | StreamStop::Fatal) {
                        return;
                    }
                }
            }

            loop {
                if cancel_c.load(Ordering::Relaxed) || err_c.lock().unwrap().is_some() {
                    return;
                }

                let next_seg = pool_c.lock().unwrap().claim_or_steal();
                let Some((seg_idx, pos_arc, end_arc, write_lock)) = next_seg else {
                    return;
                };

                let mut retries = 0u32;
                let mut refreshed_for_seg = false;

                loop {
                    if cancel_c.load(Ordering::Relaxed) || err_c.lock().unwrap().is_some() {
                        pool_c.lock().unwrap().release(seg_idx);
                        return;
                    }

                    let cur_pos = pos_arc.load(Ordering::Acquire);
                    let cur_end = end_arc.load(Ordering::Acquire);
                    if cur_pos >= cur_end {
                        break;
                    }

                    let req_url = url_c.lock().unwrap().clone();
                    let range_hdr = format!("bytes={cur_pos}-{}", cur_end - 1);
                    let resp = match client_c
                        .get(&req_url)
                        .header("Range", &range_hdr)
                        .header("Accept-Encoding", "identity")
                        .send()
                        .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            throttle_c.fetch_add(1, Ordering::Relaxed);
                            retries += 1;
                            if retries > MAX_RETRIES_PER_SEGMENT {
                                *err_c.lock().unwrap() = Some(format!("Network error: {e}"));
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                            if retries > 1 {
                                tokio::time::sleep(Duration::from_millis(350 * retries as u64)).await;
                            }
                            continue;
                        }
                    };

                    let status = resp.status().as_u16();
                    if status == 429 || status == 503 {
                        throttle_c.fetch_add(1, Ordering::Relaxed);
                        if status == 429 {
                            adapt_c.record_rate_limit();
                        }
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() = Some(if status == 429 {
                                "ERR_RATE_LIMIT".into()
                            } else {
                                format!("Server error (HTTP {status})")
                            });
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        let wait_secs = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u64>().ok())
                            .unwrap_or(2 * retries as u64)
                            .clamp(1, 20);
                        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                        continue;
                    }

                    if matches!(status, 403 | 404 | 410) && !refreshed_for_seg {
                        refreshed_for_seg = true;
                        let _guard = refresh_lock_c.lock().await;
                        let latest = url_c.lock().unwrap().clone();
                        if latest == req_url {
                            if let Some(fresh) = (refresh_c)().await {
                                *url_c.lock().unwrap() = fresh;
                            } else {
                                *err_c.lock().unwrap() = Some(format!("Link expired (HTTP {status})"));
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                        }
                        continue;
                    }

                    // Reject unexpected Content-Encoding (gzip/br/deflate) on EVERY segment!
                    if has_unexpected_content_encoding(resp.headers()) {
                        *err_c.lock().unwrap() =
                            Some("Server sent unexpected compressed encoding".into());
                        pool_c.lock().unwrap().release(seg_idx);
                        return;
                    }

                    // Reject HTML error/challenge pages on EVERY segment (not just Connection #0!)
                    let ct = resp
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if is_unexpected_html_response(&name_c, ct) {
                        throttle_c.fetch_add(1, Ordering::Relaxed);
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() =
                                Some("Server returned a webpage instead of the file".into());
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(500 * retries as u64)).await;
                        continue;
                    }

                    // Server ignored Range header (returned 200 for non-zero offset): hand entire file to Worker 0
                    // ONLY if Worker 0 is still active and no other segments have written bytes yet!
                    if status == 200 && cur_pos > 0 {
                        if pool_c.lock().unwrap().collapse_to_single_stream() {
                            return;
                        }
                        throttle_c.fetch_add(1, Ordering::Relaxed);
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() =
                                Some("Server returned full file instead of requested range".into());
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(450 * retries as u64)).await;
                        continue;
                    }

                    if status != 206 && !(status == 200 && cur_pos == 0) {
                        throttle_c.fetch_add(1, Ordering::Relaxed);
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() = Some(format!("Server error (HTTP {status})"));
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(450 * retries as u64)).await;
                        continue;
                    }

                    // Verify ETag consistency across segments so a rotated/replaced file can NEVER be spliced!
                    if !etag_c.is_empty() {
                        if let Some(resp_etag) = resp.headers().get("etag").and_then(|v| v.to_str().ok()) {
                            if !resp_etag.is_empty() && resp_etag != etag_c.as_str() {
                                *err_c.lock().unwrap() =
                                    Some("File changed on server during download".into());
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                        }
                    }

                    // Strict Content-Range verification on HTTP 206: NEVER write bytes if the server
                    // returned a different start offset or total length than requested!
                    if status == 206 {
                        let cr_ok = resp
                            .headers()
                            .get("content-range")
                            .and_then(|v| v.to_str().ok())
                            .and_then(parse_content_range)
                            .is_some_and(|(r_start, _, r_total)| {
                                r_start == cur_pos && r_total.is_none_or(|t| t == total_size)
                            });
                        if !cr_ok {
                            throttle_c.fetch_add(1, Ordering::Relaxed);
                            retries += 1;
                            if retries > MAX_RETRIES_PER_SEGMENT {
                                *err_c.lock().unwrap() =
                                    Some("Server returned mismatched byte range".into());
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(400 * retries as u64)).await;
                            continue;
                        }
                    }

                    match stream_response_into_segment(
                        resp,
                        cur_pos,
                        seg_idx,
                        &pos_arc,
                        &end_arc,
                        &write_lock,
                        &pool_c,
                        &file_c,
                        &prog_c,
                        &adapt_c,
                        &cancel_c,
                        &err_c,
                    )
                    .await
                    {
                        StreamStop::Done => break,
                        StreamStop::Cancelled | StreamStop::Fatal => {
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        StreamStop::ShedSlow => {
                            throttle_c.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        StreamStop::Retry => {
                            throttle_c.fetch_add(1, Ordering::Relaxed);
                            retries += 1;
                            if retries > MAX_RETRIES_PER_SEGMENT {
                                *err_c.lock().unwrap() = Some("Connection dropped repeatedly".into());
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                            if retries > 1 {
                                tokio::time::sleep(Duration::from_millis(350 * retries as u64)).await;
                            }
                        }
                    }
                }

                pool_c.lock().unwrap().release(seg_idx);
            }
        });
    };

    // 5. Spawn initial safe wave (`seg_count` = 16), then dynamically ramp +8 workers every 650ms
    //    up to `max_ramp` (48) ONLY while zero host errors/throttles occur and speed keeps rising!
    let mut join_set = tokio::task::JoinSet::new();
    let mut spawned_workers = seg_count;
    adaptive.add_connections(seg_count);
    for worker_i in 0..seg_count {
        let initial_resp = if worker_i == 0 { live_conn0.take() } else { None };
        spawn_worker(&mut join_set, initial_resp);
    }

    let mut last_ramp_bytes = already_written;
    let mut last_ramp_at = Instant::now();
    let mut prev_wave_bps: f64 = 0.0;
    let mut ramp_locked = max_ramp <= spawned_workers;

    while !join_set.is_empty() {
        if pool.lock().unwrap().all_complete() {
            join_set.abort_all();
            while join_set.join_next().await.is_some() {}
            break;
        }
        // Instant cancellation: abort all in-flight HTTP workers immediately instead of waiting
        // 12–20s for stalled sockets or retry-after sleeps! (Safe because `flush_wbuf_direct` is
        // synchronous and only updates `pos_arc` after `seek_write` succeeds.)
        if cancel.load(Ordering::Relaxed) {
            join_set.abort_all();
            while join_set.join_next().await.is_some() {}
            break;
        }
        if ramp_locked || fatal_err.lock().unwrap().is_some() {
            tokio::select! {
                _ = join_set.join_next() => {}
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
            continue;
        }
        tokio::select! {
            _ = join_set.join_next() => {}
            _ = tokio::time::sleep(Duration::from_millis(300)) => {
                if cancel.load(Ordering::Relaxed) || fatal_err.lock().unwrap().is_some() {
                    ramp_locked = true;
                    continue;
                }
                if host_throttle_hits.load(Ordering::Relaxed) > 0 {
                    ramp_locked = true;
                    continue;
                }
                let cur_bytes = progress.downloaded_bytes.load(Ordering::Relaxed);
                let rem = total_size.saturating_sub(cur_bytes);
                let dt = last_ramp_at.elapsed().as_secs_f64().max(0.1);
                let wave_bps = cur_bytes.saturating_sub(last_ramp_bytes) as f64 / dt;
                last_ramp_bytes = cur_bytes;
                last_ramp_at = Instant::now();

                if rem < 8 * 1024 * 1024 || spawned_workers >= max_ramp {
                    ramp_locked = true;
                    continue;
                }
                let should_grow = prev_wave_bps <= 1.0 || wave_bps >= prev_wave_bps * 1.08;
                if should_grow {
                    prev_wave_bps = wave_bps;
                    let add = (max_ramp - spawned_workers).min(16);
                    if add > 0 {
                        spawned_workers += add;
                        adaptive.add_connections(add);
                        for _ in 0..add {
                            spawn_worker(&mut join_set, None);
                        }
                    }
                    if spawned_workers >= max_ramp {
                        ramp_locked = true;
                    }
                } else {
                    ramp_locked = true;
                }
            }
        }
    }
    adaptive.sub_connections(spawned_workers);

    if cancel.load(Ordering::Relaxed) {
        // Sync written bytes off the async executor thread FIRST, THEN mark clean_shutdown = true
        // so paused files stay 100% crash-safe & resumable without stalling Tokio!
        let f_sync = shared_file;
        let p_sync = pool;
        let _ = tokio::task::spawn_blocking(move || {
            if f_sync.sync_data().is_ok() {
                p_sync.lock().unwrap().save_clean_meta();
            }
        })
        .await;
        return DownloadOutcome::Cancelled;
    }
    if let Some(err) = fatal_err.lock().unwrap().take() {
        if shared_file.sync_data().is_ok() {
            pool.lock().unwrap().save_clean_meta();
        }
        return DownloadOutcome::Failed(err);
    }
    if let Err(err) = pool.lock().unwrap().verify_complete_coverage() {
        if shared_file.sync_data().is_ok() {
            pool.lock().unwrap().save_clean_meta();
        }
        return DownloadOutcome::Failed(err);
    }

    if marked_sparse {
        set_sparse_file(&shared_file, false);
    }
    // Strict File Integrity Guard: verify exact byte length on disk before finalizing!
    // (Skip blocking FlushFileBuffers so OS page cache flushes asynchronously — saves ~0.8s per file)
    let actual_len = shared_file.metadata().map(|m| m.len()).unwrap_or(0);
    drop(shared_file);
    if actual_len != total_size {
        return DownloadOutcome::Failed(format!(
            "File size mismatch ({} vs {} bytes)",
            actual_len, total_size
        ));
    }

    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    if let Err(e) = std::fs::rename(&p_path, &final_path) {
        return DownloadOutcome::Failed(format!("Could not finalize file: {e}"));
    }
    let _ = std::fs::remove_file(&m_path);

    progress.downloaded_bytes.store(total_size, Ordering::Relaxed);
    DownloadOutcome::Completed { bytes: total_size }
}

#[allow(clippy::too_many_arguments)]
async fn download_single_stream(
    client: &reqwest::Client,
    existing_resp: Option<reqwest::Response>,
    url: &str,
    p_path: &Path,
    final_path: &Path,
    m_path: &Path,
    progress: Arc<ActiveFileProgress>,
    cancel: Arc<AtomicBool>,
) -> DownloadOutcome {
    let mut resp = match existing_resp {
        Some(r) => r,
        None => {
            let Some(res) = cancelable(
                &cancel,
                client
                    .get(url)
                    .header("Accept-Encoding", "identity")
                    .send(),
            )
            .await
            else {
                return DownloadOutcome::Cancelled;
            };
            match res {
                Ok(r) if r.status().as_u16() == 200 => r,
                Ok(r) => return DownloadOutcome::Failed(format!("HTTP {}", r.status().as_u16())),
                Err(e) => return DownloadOutcome::Failed(format!("Network error: {e}")),
            }
        }
    };

    if has_unexpected_content_encoding(resp.headers()) {
        return DownloadOutcome::Failed("Server sent unexpected compressed encoding".into());
    }
    let expected_len = resp.content_length();
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let fname_check = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if is_unexpected_html_response(fname_check, ct) {
        return DownloadOutcome::Failed("Server returned a webpage instead of the file".into());
    }

    if let Some(len) = expected_len {
        progress.total_bytes.store(len, Ordering::Relaxed);
    }

    let mut file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(p_path)
    {
        Ok(f) => f,
        Err(e) => return DownloadOutcome::Failed(format!("Disk error: {e}")),
    };

    let mut written: u64 = 0;
    use std::io::Write;
    while let Some(chunk_opt) = cancelable(&cancel, resp.chunk()).await {
        let chunk = match chunk_opt {
            Ok(Some(b)) => b,
            Ok(None) => break,
            Err(e) => return DownloadOutcome::Failed(format!("Network error: {e}")),
        };
        if let Err(e) = file.write_all(&chunk) {
            return DownloadOutcome::Failed(format!("Disk write error: {e}"));
        }
        written += chunk.len() as u64;
        progress.downloaded_bytes.store(written, Ordering::Relaxed);
    }
    if cancel.load(Ordering::Relaxed) {
        return DownloadOutcome::Cancelled;
    }

    let _ = file.sync_data();
    drop(file);
    if let Some(exp) = expected_len {
        if exp > 0 && written != exp {
            return DownloadOutcome::Failed(format!(
                "File size mismatch ({written} vs {exp} bytes)"
            ));
        }
    } else if written == 0 {
        return DownloadOutcome::Failed("Empty file received from server".into());
    }
    if final_path.exists() {
        let _ = std::fs::remove_file(final_path);
    }
    if let Err(e) = std::fs::rename(p_path, final_path) {
        return DownloadOutcome::Failed(format!("Could not finalize file: {e}"));
    }
    let _ = std::fs::remove_file(m_path);
    if progress.total_bytes.load(Ordering::Relaxed) == 0 {
        progress.total_bytes.store(written, Ordering::Relaxed);
    }
    DownloadOutcome::Completed { bytes: written }
}

pub fn format_speed(bps: u64) -> String {
    if bps == 0 {
        return String::new();
    }
    format!("{}/s", format_bytes(bps))
}

// --------------------------------------------------------------------------- Unit & Benchmark Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_size_aware_concurrency_and_segments() {
        let mb500 = 500 * 1024 * 1024;
        assert_eq!(recommended_files_for_size(mb500), 3);
        assert_eq!(optimal_segments_per_file(mb500, 1), 32);
        assert_eq!(optimal_segments_per_file(mb500, 3), 20);
        assert_eq!(max_ramp_connections_for_file(mb500, 1), 48);

        let gb2 = 2 * 1024 * 1024 * 1024;
        assert_eq!(recommended_files_for_size(gb2), 2);
        assert_eq!(optimal_segments_per_file(gb2, 2), 24);
        assert!(optimal_segments_per_file(gb2, 5) * 5 <= MAX_GLOBAL_CONNECTIONS);
    }

    #[test]
    fn test_adaptive_auto_actively_climbs_and_locks() {
        let ctrl = AdaptiveController::new(true, 2);
        assert_eq!(ctrl.target_files(), 2);

        // Simulate 4s elapsed windows: first reading establishes baseline and probes +1 -> 3
        {
            let mut st = ctrl.last_eval.lock().unwrap();
            st.last_tick = Instant::now() - Duration::from_secs(5);
        }
        ctrl.evaluate(15 * 1024 * 1024, 2, 500 * 1024 * 1024);
        assert_eq!(ctrl.target_files(), 3);

        // Speed grows +33% at 3 files -> climbs to 4!
        {
            let mut st = ctrl.last_eval.lock().unwrap();
            st.last_tick = Instant::now() - Duration::from_secs(5);
        }
        ctrl.evaluate(20 * 1024 * 1024, 3, 500 * 1024 * 1024);
        assert_eq!(ctrl.target_files(), 4);

        // Speed plateaus at 4 files (+1% only) -> steps back to sweet spot (3) and locks!
        {
            let mut st = ctrl.last_eval.lock().unwrap();
            st.last_tick = Instant::now() - Duration::from_secs(5);
        }
        ctrl.evaluate(20_200_000, 4, 500 * 1024 * 1024);
        assert_eq!(ctrl.target_files(), 3);
    }

    #[test]
    fn test_dynamic_work_stealing_splits_largest_active_segment() {
        let mut pool = SegmentPool::from_fresh(
            100 * 1024 * 1024,
            "etag-1".into(),
            String::new(),
            2,
            PathBuf::from("unused.flgmeta"),
        );
        let (i0, pos0, end0, _) = pool.claim_or_steal().unwrap();
        let (_i1, pos1, end1, _) = pool.claim_or_steal().unwrap();
        assert_eq!(end0.load(Ordering::Relaxed), 50 * 1024 * 1024);
        assert_eq!(end1.load(Ordering::Relaxed), 100 * 1024 * 1024);

        pos0.store(50 * 1024 * 1024, Ordering::Relaxed);
        pos1.store(60 * 1024 * 1024, Ordering::Relaxed);
        pool.release(i0);

        let (_i2, pos2, end2, _) = pool.claim_or_steal().unwrap();
        assert_eq!(end1.load(Ordering::Relaxed), 80 * 1024 * 1024);
        assert_eq!(pos2.load(Ordering::Relaxed), 80 * 1024 * 1024);
        assert_eq!(end2.load(Ordering::Relaxed), 100 * 1024 * 1024);
    }

    /// Regression test for Endgame + Work-Stealing + High-Latency RTT corruption:
    /// Injects 80-320ms staggered server response latencies and varying per-socket speeds
    /// so Endgame racers GUARANTEED arrive after the original worker has advanced `pos_arc`,
    /// then verifies exact byte-for-byte SHA-256 of a 24 MB non-repeating pseudo-random payload!
    #[tokio::test]
    async fn test_endgame_high_latency_zero_corruption() {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 24 MB non-repeating high-entropy payload (xorshift64 so ANY shifted byte fails SHA-256!)
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..(24 * 1024 * 1024))
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x & 0xFF) as u8
                })
                .collect(),
        );
        let expected_hash = Sha256::digest(&*payload).to_vec();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_srv = payload.clone();
        let conn_counter = Arc::new(AtomicUsize::new(0));
        let conn_counter_srv = conn_counter.clone();

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let data = payload_srv.clone();
                let cid = conn_counter_srv.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 {
                            return;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let total = data.len();
                        let mut range_bounds: Option<(usize, usize)> = None;
                        for line in req.lines() {
                            if let Some(rest) = line
                                .strip_prefix("Range: bytes=")
                                .or_else(|| line.strip_prefix("range: bytes="))
                            {
                                if let Some((a, b)) = rest.trim().split_once('-') {
                                    if let (Ok(s), Ok(e)) = (a.parse::<usize>(), b.parse::<usize>()) {
                                        range_bounds = Some((s.min(total - 1), e.min(total - 1)));
                                    }
                                }
                            }
                        }

                        // Inject realistic staggered internet RTT (40ms to 280ms) before headers arrive!
                        // This specifically forces Endgame racers to arrive AFTER the original worker
                        // has already advanced `pos_arc` by 256-512 KB!
                        let rtt_ms = 40 + ((cid * 73) % 240) as u64;
                        tokio::time::sleep(Duration::from_millis(rtt_ms)).await;

                        let (hdr, slice) = if let Some((s, e)) = range_bounds {
                            let sl = &data[s..=e];
                            (
                                format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: \"chaos-etag\"\r\nConnection: keep-alive\r\n\r\n",
                                    sl.len()
                                ),
                                sl,
                            )
                        } else {
                            (
                                format!(
                                    "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nETag: \"chaos-etag\"\r\nConnection: keep-alive\r\n\r\n"
                                ),
                                &data[..],
                            )
                        };
                        if sock.write_all(hdr.as_bytes()).await.is_err() {
                            return;
                        }
                        // Mix very slow sockets (triggering work-stealing & Endgame racing) with fast sockets!
                        let chunk_delay_ms = if cid.is_multiple_of(5) { 45 } else { 4 };
                        for chunk in slice.chunks(32_768) {
                            if sock.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(chunk_delay_ms)).await;
                        }
                    }
                });
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("fg_test_endgame_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let client = build_download_client();
        let url = format!("http://{addr}/chaos.part01.rar");
        let prog = Arc::new(ActiveFileProgress::new(0));
        let adapt = Arc::new(AdaptiveController::new(false, 1));
        let cancel = Arc::new(AtomicBool::new(false));

        let outcome = download_file_segmented(
            SegmentedDownloadJob {
                client,
                initial_url: url,
                filename: "chaos.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: prog,
                adaptive: adapt,
                cancel,
            },
            || async { None },
        )
        .await;

        match outcome {
            DownloadOutcome::Completed { bytes } => assert_eq!(bytes as usize, payload.len()),
            DownloadOutcome::Cancelled => panic!("unexpected cancel"),
            DownloadOutcome::Failed(e) => panic!("download failed: {e}"),
        }

        let written = std::fs::read(tmp_dir.join("chaos.part01.rar")).unwrap();
        assert_eq!(written.len(), payload.len(), "length mismatch");
        assert_eq!(
            Sha256::digest(&written).to_vec(),
            expected_hash,
            "SHA-256 mismatch — file corrupted under high-latency Endgame/work-stealing!"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
        srv.abort();
    }

    #[test]
    fn test_validate_segment_coverage_catches_gaps_and_overlaps() {
        let valid = vec![
            SegmentMeta { start: 0, end: 50, pos: 50 },
            SegmentMeta { start: 50, end: 100, pos: 75 },
        ];
        assert!(validate_segment_coverage(&valid, 100));

        // Out of order input still valid when contiguous
        let unsorted = vec![
            SegmentMeta { start: 50, end: 100, pos: 100 },
            SegmentMeta { start: 0, end: 50, pos: 50 },
        ];
        assert!(validate_segment_coverage(&unsorted, 100));

        // Gap between 40 and 50
        let gap = vec![
            SegmentMeta { start: 0, end: 40, pos: 40 },
            SegmentMeta { start: 50, end: 100, pos: 100 },
        ];
        assert!(!validate_segment_coverage(&gap, 100));

        // Overlap between 0..60 and 50..100
        let overlap = vec![
            SegmentMeta { start: 0, end: 60, pos: 60 },
            SegmentMeta { start: 50, end: 100, pos: 100 },
        ];
        assert!(!validate_segment_coverage(&overlap, 100));

        // Truncated end (90 != 100)
        let trunc = vec![SegmentMeta { start: 0, end: 90, pos: 90 }];
        assert!(!validate_segment_coverage(&trunc, 100));

        // Invalid pos > end
        let bad_pos = vec![SegmentMeta { start: 0, end: 100, pos: 101 }];
        assert!(!validate_segment_coverage(&bad_pos, 100));
    }

    #[tokio::test]
    async fn test_resume_pause_and_crash_safety() {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let mut x: u64 = 0xD1B5_4A32_D192_ED03;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..(8 * 1024 * 1024))
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x & 0xFF) as u8
                })
                .collect(),
        );
        let expected_hash = Sha256::digest(&*payload).to_vec();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_srv = payload.clone();

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let data = payload_srv.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { return; }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let total = data.len();
                        let mut range_bounds: Option<(usize, usize)> = None;
                        for line in req.lines() {
                            if let Some(rest) = line
                                .strip_prefix("Range: bytes=")
                                .or_else(|| line.strip_prefix("range: bytes="))
                            {
                                if let Some((a, b)) = rest.trim().split_once('-') {
                                    if let (Ok(s), Ok(e)) = (a.parse::<usize>(), b.parse::<usize>()) {
                                        range_bounds = Some((s.min(total - 1), e.min(total - 1)));
                                    }
                                }
                            }
                        }
                        let (hdr, slice) = if let Some((s, e)) = range_bounds {
                            let sl = &data[s..=e];
                            (
                                format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: \"resume-etag\"\r\nConnection: keep-alive\r\n\r\n",
                                    sl.len()
                                ),
                                sl,
                            )
                        } else {
                            (
                                format!(
                                    "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nETag: \"resume-etag\"\r\nConnection: keep-alive\r\n\r\n"
                                ),
                                &data[..],
                            )
                        };
                        if sock.write_all(hdr.as_bytes()).await.is_err() { return; }
                        for chunk in slice.chunks(32_768) {
                            if sock.write_all(chunk).await.is_err() { return; }
                            tokio::time::sleep(Duration::from_millis(8)).await;
                        }
                    }
                });
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("fg_test_resume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let client = build_download_client();
        let url = format!("http://{addr}/resume.part01.rar");

        // 1. Clean Pause mid-download -> Resume -> Exact SHA-256!
        let prog1 = Arc::new(ActiveFileProgress::new(0));
        let adapt1 = Arc::new(AdaptiveController::new(false, 1));
        let cancel1 = Arc::new(AtomicBool::new(false));
        let c_trig = cancel1.clone();
        let p_trig = prog1.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if p_trig.downloaded_bytes.load(Ordering::Relaxed) >= 2 * 1024 * 1024 {
                    c_trig.store(true, Ordering::SeqCst);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let out1 = download_file_segmented(
            SegmentedDownloadJob {
                client: client.clone(),
                initial_url: url.clone(),
                filename: "resume.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: prog1,
                adaptive: adapt1,
                cancel: cancel1,
            },
            || async { None },
        )
        .await;
        assert!(matches!(out1, DownloadOutcome::Cancelled));
        let saved_meta: ResumeMeta = serde_json::from_str(
            &std::fs::read_to_string(meta_path(&tmp_dir, "resume.part01.rar")).unwrap(),
        )
        .unwrap();
        assert!(saved_meta.clean_shutdown, "clean pause must mark clean_shutdown=true");

        let out2 = download_file_segmented(
            SegmentedDownloadJob {
                client: client.clone(),
                initial_url: url.clone(),
                filename: "resume.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: Arc::new(ActiveFileProgress::new(0)),
                adaptive: Arc::new(AdaptiveController::new(false, 1)),
                cancel: Arc::new(AtomicBool::new(false)),
            },
            || async { None },
        )
        .await;
        assert!(matches!(out2, DownloadOutcome::Completed { bytes } if bytes as usize == payload.len()));
        let written = std::fs::read(tmp_dir.join("resume.part01.rar")).unwrap();
        assert_eq!(Sha256::digest(&written).to_vec(), expected_hash, "resumed file SHA-256 mismatch!");
        let _ = std::fs::remove_file(tmp_dir.join("resume.part01.rar"));

        // 2. Simulate power-loss crash (`clean_shutdown: false`) with ZEROED garbage bytes in `.flgpart`:
        //    Engine MUST discard the untrusted partial and produce exact SHA-256!
        let pp = part_path(&tmp_dir, "crash.part01.rar");
        let mp = meta_path(&tmp_dir, "crash.part01.rar");
        std::fs::write(&pp, vec![0xAAu8; payload.len()]).unwrap();
        let dirty_meta = ResumeMeta {
            total_size: payload.len() as u64,
            etag: "\"resume-etag\"".into(),
            last_modified: String::new(),
            clean_shutdown: false,
            segments: vec![SegmentMeta {
                start: 0,
                end: payload.len() as u64,
                pos: (payload.len() / 2) as u64,
            }],
        };
        save_resume_meta(&mp, &dirty_meta);

        let out3 = download_file_segmented(
            SegmentedDownloadJob {
                client,
                initial_url: url,
                filename: "crash.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: Arc::new(ActiveFileProgress::new(0)),
                adaptive: Arc::new(AdaptiveController::new(false, 1)),
                cancel: Arc::new(AtomicBool::new(false)),
            },
            || async { None },
        )
        .await;
        assert!(matches!(out3, DownloadOutcome::Completed { bytes } if bytes as usize == payload.len()));
        let crash_written = std::fs::read(tmp_dir.join("crash.part01.rar")).unwrap();
        assert_eq!(
            Sha256::digest(&crash_written).to_vec(),
            expected_hash,
            "unclean crash partial was NOT discarded — corruption leaked!"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
        srv.abort();
    }

    #[tokio::test]
    async fn test_rejects_gzip_encoding_and_etag_change_mid_download() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let total = 4 * 1024 * 1024usize;
        let data = Arc::new(vec![0x5Au8; total]);

        // Server 1: returns Content-Encoding: gzip despite Accept-Encoding: identity
        let l_gzip = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_gzip = l_gzip.local_addr().unwrap();
        let d1 = data.clone();
        let s1 = tokio::spawn(async move {
            if let Ok((mut sock, _)) = l_gzip.accept().await {
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                    d1.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("fg_test_guards_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let client = build_download_client();

        let out_gzip = download_file_segmented(
            SegmentedDownloadJob {
                client: client.clone(),
                initial_url: format!("http://{addr_gzip}/bad.part01.rar"),
                filename: "bad.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: Arc::new(ActiveFileProgress::new(0)),
                adaptive: Arc::new(AdaptiveController::new(false, 1)),
                cancel: Arc::new(AtomicBool::new(false)),
            },
            || async { None },
        )
        .await;
        assert!(matches!(out_gzip, DownloadOutcome::Failed(_)), "must reject gzip encoding!");
        assert!(!tmp_dir.join("bad.part01.rar").exists());
        s1.abort();

        // Server 2: changes ETag on Range requests (file rotated mid-download!)
        let l_etag = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_etag = l_etag.local_addr().unwrap();
        let d2 = data.clone();
        let s2 = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l_etag.accept().await else { break };
                let dd = d2.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = sock.read(&mut buf).await else { return };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.contains("Range:") || req.contains("range:") {
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-1023/{}\r\nContent-Length: 1024\r\nETag: \"v2-CHANGED\"\r\n\r\n",
                            dd.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&dd[..1024]).await;
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nETag: \"v1-ORIG\"\r\n\r\n",
                            dd.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        let _ = sock.write_all(&dd[..65_536]).await;
                    }
                });
            }
        });

        let out_etag = download_file_segmented(
            SegmentedDownloadJob {
                client,
                initial_url: format!("http://{addr_etag}/rotated.part01.rar"),
                filename: "rotated.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: Arc::new(ActiveFileProgress::new(0)),
                adaptive: Arc::new(AdaptiveController::new(false, 1)),
                cancel: Arc::new(AtomicBool::new(false)),
            },
            || async { None },
        )
        .await;
        assert!(matches!(out_etag, DownloadOutcome::Failed(_)), "must reject mid-download ETag change!");
        assert!(!tmp_dir.join("rotated.part01.rar").exists());

        let _ = std::fs::remove_dir_all(&tmp_dir);
        s2.abort();
    }

    #[test]
    fn test_tail_overlap_trigger() {
        let p = ActiveFileProgress::new(0);
        p.total_bytes.store(500 * 1024 * 1024, Ordering::Relaxed);
        p.downloaded_bytes.store(200 * 1024 * 1024, Ordering::Relaxed);
        p.speed_bps.store(20 * 1024 * 1024, Ordering::Relaxed);
        assert!(!p.ready_for_tail_overlap());

        p.speed_bps.store(60 * 1024 * 1024, Ordering::Relaxed);
        assert!(p.ready_for_tail_overlap());

        p.speed_bps.store(1024 * 1024, Ordering::Relaxed);
        p.downloaded_bytes.store(420 * 1024 * 1024, Ordering::Relaxed);
        assert!(p.ready_for_tail_overlap());
    }

    #[test]
    fn test_integrity_html_guard_and_rolling_eta() {
        assert!(is_unexpected_html_response("game.part01.rar", "text/html; charset=utf-8"));
        assert!(is_unexpected_html_response("fg-01.bin", "application/xhtml+xml"));
        assert!(!is_unexpected_html_response("game.part01.rar", "application/octet-stream"));
        assert!(!is_unexpected_html_response("readme.txt", "text/html"));

        let mut rw = RollingSpeedWindow::new();
        let t0 = Instant::now();
        assert_eq!(rw.record(t0, 0), 0);
        let spd = rw.record(t0 + Duration::from_secs(2), 20 * 1024 * 1024);
        assert_eq!(spd, 10 * 1024 * 1024);
    }

    #[tokio::test]
    #[ignore]
    async fn bench_direct_url_env() {
        let url = std::env::var("FG_BENCH_URL").expect("FG_BENCH_URL required");
        let name = std::env::var("FG_BENCH_NAME").unwrap_or_else(|_| "bench.bin".into());
        let dir = std::env::temp_dir().join("fg_h2h_builtin");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(dir.join(&name));
        let client = build_download_client();
        let prog = Arc::new(ActiveFileProgress::new(0));
        let adapt = Arc::new(AdaptiveController::new(false, 1));
        let cancel = Arc::new(AtomicBool::new(false));
        let t0 = Instant::now();
        let prog_mon = prog.clone();
        let adapt_mon = adapt.clone();
        let done_flag = Arc::new(AtomicBool::new(false));
        let done_mon = done_flag.clone();
        let mon = tokio::spawn(async move {
            let mut prev = 0u64;
            let mut sec = 0u32;
            while !done_mon.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if done_mon.load(Ordering::Relaxed) { break; }
                sec += 1;
                let cur = prog_mon.downloaded_bytes.load(Ordering::Relaxed);
                let delta = cur.saturating_sub(prev);
                prev = cur;
                println!(
                    "  [t={}s] total={:.1} MB (+{:.1} MB/s) conns={}",
                    sec,
                    cur as f64 / 1_048_576.0,
                    delta as f64 / 1_048_576.0,
                    adapt_mon.active_connections()
                );
            }
        });
        let out = download_file_segmented(
            SegmentedDownloadJob {
                client,
                initial_url: url,
                filename: name.clone(),
                save_dir: dir.clone(),
                active_files_hint: 1,
                progress: prog,
                adaptive: adapt,
                cancel,
            },
            || async { None },
        )
        .await;
        done_flag.store(true, Ordering::Relaxed);
        let _ = mon.await;
        match out {
            DownloadOutcome::Completed { bytes } => {
                let secs = t0.elapsed().as_secs_f64().max(0.01);
                let mbps = (bytes as f64 / (1024.0 * 1024.0)) / secs;
                println!(
                    "BUILTIN_RESULT: {:.2} MB in {:.2}s -> {:.2} MB/s ({:.0} Mbps)",
                    bytes as f64 / (1024.0 * 1024.0),
                    secs,
                    mbps,
                    mbps * 8.0
                );
            }
            DownloadOutcome::Failed(e) => panic!("BUILTIN FAILED: {e}"),
            DownloadOutcome::Cancelled => panic!("BUILTIN CANCELLED"),
        }
        let _ = std::fs::remove_file(dir.join(&name));
    }

    #[tokio::test]
    async fn test_builtin_segmented_download_and_throttled_speedup() {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 16 MB deterministic payload on a server that throttles EACH TCP connection to ~4 MB/s
        // (simulating real filehost CDN per-connection caps like fuckingfast.co!):
        // Single-connection would take ~4.0s; our 8-12 connection zero-probe engine should finish in < 0.9s!
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..(16 * 1024 * 1024))
                .map(|i| ((i * 31 + 17) & 0xFF) as u8)
                .collect(),
        );
        let expected_hash = Sha256::digest(&*payload).to_vec();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_srv = payload.clone();

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let data = payload_srv.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 {
                            return;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let total = data.len();
                        let mut range_bounds: Option<(usize, usize)> = None;
                        for line in req.lines() {
                            if let Some(rest) = line
                                .strip_prefix("Range: bytes=")
                                .or_else(|| line.strip_prefix("range: bytes="))
                            {
                                if let Some((a, b)) = rest.trim().split_once('-') {
                                    if let (Ok(s), Ok(e)) = (a.parse::<usize>(), b.parse::<usize>()) {
                                        range_bounds = Some((s.min(total - 1), e.min(total - 1)));
                                    }
                                }
                            }
                        }
                        let (hdr, slice) = if let Some((s, e)) = range_bounds {
                            let sl = &data[s..=e];
                            (
                                format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: \"test-etag\"\r\nConnection: keep-alive\r\n\r\n",
                                    sl.len()
                                ),
                                sl,
                            )
                        } else {
                            (
                                format!(
                                    "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nETag: \"test-etag\"\r\nConnection: keep-alive\r\n\r\n"
                                ),
                                &data[..],
                            )
                        };
                        if sock.write_all(hdr.as_bytes()).await.is_err() {
                            return;
                        }
                        // Throttle each connection (~2 MB/s on Windows 15.6ms timer, ~4 MB/s on Linux)
                        for chunk in slice.chunks(65_536) {
                            if sock.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(16)).await;
                        }
                    }
                });
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("fg_test_dl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let client = build_download_client();
        let url = format!("http://{addr}/game.part01.rar");

        // Measure 1-connection baseline on first 2 MB so speedup ratio is OS-timer-independent!
        let b0 = Instant::now();
        let single_resp = client
            .get(&url)
            .header("Range", "bytes=0-2097151")
            .send()
            .await
            .unwrap();
        let _ = single_resp.bytes().await.unwrap();
        let single_mbps = 2.0 / b0.elapsed().as_secs_f64();

        let prog = Arc::new(ActiveFileProgress::new(0));
        let adapt = Arc::new(AdaptiveController::new(true, 2));
        let cancel = Arc::new(AtomicBool::new(false));

        let t0 = Instant::now();
        let outcome = download_file_segmented(
            SegmentedDownloadJob {
                client: client.clone(),
                initial_url: url.clone(),
                filename: "game.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: prog.clone(),
                adaptive: adapt.clone(),
                cancel: cancel.clone(),
            },
            || async { None },
        )
        .await;
        let elapsed = t0.elapsed();

        match outcome {
            DownloadOutcome::Completed { bytes } => assert_eq!(bytes as usize, payload.len()),
            DownloadOutcome::Cancelled => panic!("unexpected cancel"),
            DownloadOutcome::Failed(e) => panic!("download failed: {e}"),
        }

        let mb_per_sec = (payload.len() as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
        let speedup = mb_per_sec / single_mbps;
        println!(
            "Single-conn baseline: {single_mbps:.1} MB/s -> Built-in (8 conns): {mb_per_sec:.1} MB/s ({speedup:.1}x speedup!)"
        );
        // Must achieve >= 4.5x true parallel speedup over single-connection baseline with exact SHA-256!
        assert!(speedup >= 4.5, "Expected >= 4.5x speedup, got {speedup:.1}x ({mb_per_sec:.1} vs {single_mbps:.1} MB/s)");

        let written = std::fs::read(tmp_dir.join("game.part01.rar")).unwrap();
        assert_eq!(Sha256::digest(&written).to_vec(), expected_hash);
        assert!(!part_path(&tmp_dir, "game.part01.rar").exists());
        assert!(!meta_path(&tmp_dir, "game.part01.rar").exists());

        let _ = std::fs::remove_dir_all(&tmp_dir);
        srv.abort();
    }

    #[tokio::test]
    #[ignore]
    async fn bench_live_cdn_50mb() {
        let tmp_dir = std::env::temp_dir().join(format!("fg_bench_50mb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let client = build_download_client();
        let url = "https://sgp-ping.vultr.com/vultr.com.100MB.bin".to_string();
        let prog = Arc::new(ActiveFileProgress::new(0));
        let adapt = Arc::new(AdaptiveController::new(true, 2));
        let cancel = Arc::new(AtomicBool::new(false));

        let t0 = Instant::now();
        let outcome = download_file_segmented(
            SegmentedDownloadJob {
                client,
                initial_url: url,
                filename: "100Mb.dat".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: prog,
                adaptive: adapt,
                cancel,
            },
            || async { None },
        )
        .await;
        let elapsed = t0.elapsed();
        match outcome {
            DownloadOutcome::Completed { bytes } => {
                let mbps = (bytes as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
                println!(
                    "BUILTIN LIVE 100MB (sgp-ping.vultr.com): {:.2}s -> {:.1} MB/s ({:.0} Mbps)",
                    elapsed.as_secs_f64(),
                    mbps,
                    mbps * 8.0
                );
            }
            DownloadOutcome::Failed(e) => panic!("Benchmark failed: {e}"),
            DownloadOutcome::Cancelled => panic!("Benchmark cancelled"),
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn test_instant_cancel_aborts_stalled_workers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let total_size: u64 = 10 * 1024 * 1024;
        let stop_srv = Arc::new(AtomicBool::new(false));
        let stop_srv_c = stop_srv.clone();

        tokio::spawn(async move {
            loop {
                if stop_srv_c.load(Ordering::Relaxed) {
                    break;
                }
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let stop_c = stop_srv_c.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let has_range = req.lines().any(|l| l.to_ascii_lowercase().starts_with("range:"));
                    let hdr = if has_range {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-1023/{total_size}\r\nContent-Length: 1024\r\nAccept-Ranges: bytes\r\nETag: \"stall\"\r\n\r\n"
                        )
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total_size}\r\nAccept-Ranges: bytes\r\nETag: \"stall\"\r\n\r\n"
                        )
                    };
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    // Intentionally hang socket open forever until test ends
                    while !stop_c.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                });
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("fg_fast_cancel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let client = build_download_client();
        let url = format!("http://{addr}/stalled.part01.rar");
        let prog = Arc::new(ActiveFileProgress::new(0));
        let adapt = Arc::new(AdaptiveController::new(false, 1));
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_c = cancel.clone();

        let cancel_at = Instant::now() + Duration::from_millis(200);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel_c.store(true, Ordering::SeqCst);
        });

        let out = download_file_segmented(
            SegmentedDownloadJob {
                client,
                initial_url: url,
                filename: "stalled.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 1,
                progress: prog,
                adaptive: adapt,
                cancel,
            },
            || async { None },
        )
        .await;

        let cancel_latency = Instant::now().saturating_duration_since(cancel_at);
        stop_srv.store(true, Ordering::Relaxed);
        assert!(matches!(out, DownloadOutcome::Cancelled));
        assert!(
            cancel_latency < Duration::from_secs(1),
            "Cancel took too long on stalled sockets: {:?}",
            cancel_latency
        );
        let meta: ResumeMeta = serde_json::from_str(
            &std::fs::read_to_string(meta_path(&tmp_dir, "stalled.part01.rar")).unwrap(),
        )
        .unwrap();
        assert!(meta.clean_shutdown, "Pause metadata must remain crash-safe!");
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
