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

const MIN_SEGMENT_SPLIT_BYTES: u64 = 8 * 1024 * 1024; // 8 MB minimum to split into segments
const MIN_STEAL_BYTES: u64 = 2 * 1024 * 1024; // 2 MB minimum remaining to steal half (faster tail finish)
const WRITE_BUF_CAPACITY: usize = 512 * 1024; // 512 KB write buffer per worker (low syscall overhead)
const MAX_GLOBAL_CONNECTIONS: usize = 32;
const MAX_RETRIES_PER_SEGMENT: u32 = 6;

pub const PART_EXT: &str = ".flgpart";
pub const META_EXT: &str = ".flgmeta";

// --------------------------------------------------------------------------- HTTP Bulk Client

pub fn build_download_client() -> reqwest::Client {
    reqwest::Client::builder()
        .http1_only() // Critical: separate TCP sockets per segment (avoids HTTP/2 single-cwnd bottleneck)
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .pool_max_idle_per_host(32)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::limited(8))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()
        .expect("download HTTP client build")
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
    pub segments: Vec<SegmentMeta>,
}

pub fn part_path(save_dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename, "download");
    save_dir.join(format!("{safe}{PART_EXT}"))
}

pub fn meta_path(save_dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename, "download");
    save_dir.join(format!("{safe}{META_EXT}"))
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

// --------------------------------------------------------------------------- Size-Aware & Throughput-Aware Auto Optimizer

/// Picks the optimal initial concurrent file count based on observed part size:
/// - <= 600 MB (e.g. 500 MB FitGirl parts): 3 files at once to eliminate TCP slow-start valleys
/// - 600 MB .. 1.5 GB (e.g. 1 GB parts):    2 files at once
/// - > 1.5 GB (e.g. 2 GB+ parts):           2 files (more segments per file)
pub fn recommended_files_for_size(file_size: u64) -> usize {
    if file_size == 0 {
        2
    } else if file_size <= 620 * 1024 * 1024 {
        3
    } else {
        2
    }
}

/// Picks optimal segment connections per file given file size and active parallel file count,
/// keeping total global connections disciplined (<= MAX_GLOBAL_CONNECTIONS).
pub fn optimal_segments_per_file(file_size: u64, active_files: usize) -> usize {
    if file_size < MIN_SEGMENT_SPLIT_BYTES {
        return 1;
    }
    let desired = if file_size <= 64 * 1024 * 1024 {
        4
    } else if file_size <= 620 * 1024 * 1024 {
        6
    } else if file_size <= 1536 * 1024 * 1024 {
        8
    } else {
        12
    };
    let budget = (MAX_GLOBAL_CONNECTIONS / active_files.max(1)).max(2);
    desired.min(budget).max(1)
}

#[derive(Debug)]
pub struct AdaptiveController {
    pub auto: bool,
    target_files: AtomicUsize,
    rate_limit_hits: AtomicUsize,
    last_eval: Mutex<AdaptiveState>,
}

#[derive(Debug)]
struct AdaptiveState {
    last_tick: Instant,
    cooldown_until: Instant,
    prev_bps: u64,
    prev_target: usize,
    sized_initialized: bool,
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
            last_eval: Mutex::new(AdaptiveState {
                last_tick: now,
                cooldown_until: now,
                prev_bps: 0,
                prev_target: init,
                sized_initialized: known_file_size > 0,
            }),
        }
    }

    pub fn target_files(&self) -> usize {
        self.target_files.load(Ordering::Relaxed).clamp(1, 5)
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
        st.cooldown_until = Instant::now() + Duration::from_secs(20);
    }

    /// Periodically evaluates total throughput and average file duration to hill-climb
    /// to the fastest sustainable concurrency without thrashing disk or triggering 429s.
    pub fn evaluate(&self, total_bps: u64, active_count: usize, avg_file_size: u64) {
        if !self.auto || total_bps == 0 || active_count == 0 {
            return;
        }
        let mut st = self.last_eval.lock().unwrap();
        let now = Instant::now();
        if now < st.cooldown_until || now.duration_since(st.last_tick) < Duration::from_secs(5) {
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
            st.cooldown_until = now + Duration::from_secs(20);
            st.prev_bps = total_bps;
            return;
        }

        // Estimate how fast one average file finishes at current per-file speed
        let per_file_bps = (total_bps / active_count as u64).max(1);
        let est_file_secs = if avg_file_size > 0 {
            avg_file_size / per_file_bps
        } else {
            30
        };

        if st.prev_bps == 0 {
            // First steady reading: if files finish very fast (< 12s each, e.g. 500MB on fast fiber),
            // nudge up to keep ramp-up pipelines completely full.
            if est_file_secs < 12 && cur < 4 {
                st.prev_target = cur;
                st.prev_bps = total_bps;
                self.target_files.store(cur + 1, Ordering::Relaxed);
            } else {
                st.prev_bps = total_bps;
                st.prev_target = cur;
            }
            return;
        }

        if cur > st.prev_target {
            // We recently scaled UP: keep it only if aggregate speed grew >= 8%
            if total_bps >= (st.prev_bps * 108) / 100 {
                st.prev_target = cur;
                st.prev_bps = total_bps;
                // Still seeing strong gains and fast parts? Try one more step up (max 5)
                if cur < 5 && (est_file_secs < 14 || total_bps >= (st.prev_bps * 120) / 100) {
                    self.target_files.store(cur + 1, Ordering::Relaxed);
                } else {
                    st.cooldown_until = now + Duration::from_secs(12);
                }
            } else {
                // Line is already saturated: step back to reduce disk contention
                let back = st.prev_target.max(1);
                self.target_files.store(back, Ordering::Relaxed);
                st.prev_target = back;
                st.prev_bps = total_bps;
                st.cooldown_until = now + Duration::from_secs(18);
            }
        } else {
            // Steady state: probe +1 if single-file duration is short (< 10s) and we're below 4
            if est_file_secs < 10 && cur < 4 {
                st.prev_target = cur;
                st.prev_bps = total_bps;
                self.target_files.store(cur + 1, Ordering::Relaxed);
            } else {
                st.prev_bps = total_bps;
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

    /// Returns true when this file is in its "tail" (< 6 seconds left OR >= 82% done),
    /// signaling the orchestrator to speculatively start warming up the next queued file!
    pub fn ready_for_tail_overlap(&self) -> bool {
        let tot = self.total_bytes.load(Ordering::Relaxed);
        if tot == 0 {
            return false;
        }
        let done = self.downloaded_bytes.load(Ordering::Relaxed);
        let rem = tot.saturating_sub(done);
        let pct = (done * 100) / tot;
        if pct >= 82 {
            return true;
        }
        let spd = self.speed_bps.load(Ordering::Relaxed);
        spd > 0 && (rem / spd) <= 6
    }
}

// --------------------------------------------------------------------------- Dynamic Work-Stealing Segment Pool

struct LiveSegment {
    start: u64,
    end: Arc<AtomicU64>,
    pos: Arc<AtomicU64>,
    claimed: bool,
}

struct SegmentPool {
    segments: Vec<LiveSegment>,
    total_size: u64,
    etag: String,
    meta_path: PathBuf,
    last_meta_save: Instant,
}

impl SegmentPool {
    fn from_fresh(total_size: u64, etag: String, count: usize, meta_path: PathBuf) -> Self {
        let count = count.max(1) as u64;
        let chunk = total_size / count;
        let mut segments = Vec::with_capacity(count as usize);
        for i in 0..count {
            let start = i * chunk;
            let end = if i == count - 1 { total_size } else { (i + 1) * chunk };
            if start < end {
                segments.push(LiveSegment {
                    start,
                    end: Arc::new(AtomicU64::new(end)),
                    pos: Arc::new(AtomicU64::new(start)),
                    claimed: false,
                });
            }
        }
        Self {
            segments,
            total_size,
            etag,
            meta_path,
            last_meta_save: Instant::now(),
        }
    }

    fn from_resume(meta: ResumeMeta, meta_path: PathBuf) -> Self {
        let segments = meta
            .segments
            .into_iter()
            .map(|s| LiveSegment {
                start: s.start,
                end: Arc::new(AtomicU64::new(s.end)),
                pos: Arc::new(AtomicU64::new(s.pos.clamp(s.start, s.end))),
                claimed: false,
            })
            .collect();
        Self {
            segments,
            total_size: meta.total_size,
            etag: meta.etag,
            meta_path,
            last_meta_save: Instant::now(),
        }
    }

    fn total_written(&self) -> u64 {
        self.segments
            .iter()
            .map(|s| {
                let end = s.end.load(Ordering::Relaxed);
                let pos = s.pos.load(Ordering::Relaxed);
                pos.saturating_sub(s.start).min(end.saturating_sub(s.start))
            })
            .sum()
    }

    fn to_meta(&self) -> ResumeMeta {
        ResumeMeta {
            total_size: self.total_size,
            etag: self.etag.clone(),
            segments: self
                .segments
                .iter()
                .map(|s| SegmentMeta {
                    start: s.start,
                    end: s.end.load(Ordering::Relaxed),
                    pos: s.pos.load(Ordering::Relaxed),
                })
                .collect(),
        }
    }

    fn maybe_save_meta(&mut self, force: bool) {
        if force || self.last_meta_save.elapsed() >= Duration::from_secs(2) {
            self.last_meta_save = Instant::now();
            let meta = self.to_meta();
            save_resume_meta(&self.meta_path, &meta);
        }
    }

    /// Claims the next unclaimed incomplete segment, OR dynamically steals the second half
    /// of the largest active segment when >= MIN_STEAL_BYTES remain (eliminates slow tails!).
    fn claim_or_steal(&mut self) -> Option<(usize, Arc<AtomicU64>, Arc<AtomicU64>)> {
        // 1. Prefer any unclaimed incomplete segment
        for (i, seg) in self.segments.iter_mut().enumerate() {
            let end = seg.end.load(Ordering::Relaxed);
            let pos = seg.pos.load(Ordering::Relaxed);
            if !seg.claimed && pos < end {
                seg.claimed = true;
                return Some((i, seg.pos.clone(), seg.end.clone()));
            }
        }

        // 2. Dynamic work-stealing: find active segment with largest remaining bytes
        let mut best: Option<(usize, u64, u64, u64)> = None; // (idx, pos, end, remaining)
        for (i, seg) in self.segments.iter().enumerate() {
            let end = seg.end.load(Ordering::Relaxed);
            let pos = seg.pos.load(Ordering::Relaxed);
            let rem = end.saturating_sub(pos);
            if rem >= MIN_STEAL_BYTES && best.is_none_or(|(_, _, _, best_rem)| rem > best_rem) {
                best = Some((i, pos, end, rem));
            }
        }

        if let Some((victim_idx, pos, old_end, rem)) = best {
            // Align split point to 4 KB boundary for clean NTFS I/O
            let half = (rem / 2) & !4095u64;
            let mid = (pos + half).clamp(pos + 65536, old_end.saturating_sub(65536));
            if mid > pos && mid < old_end {
                // Shrink victim segment's upper bound atomically
                self.segments[victim_idx].end.store(mid, Ordering::SeqCst);
                let new_pos = Arc::new(AtomicU64::new(mid));
                let new_end = Arc::new(AtomicU64::new(old_end));
                let new_idx = self.segments.len();
                self.segments.push(LiveSegment {
                    start: mid,
                    end: new_end.clone(),
                    pos: new_pos.clone(),
                    claimed: true,
                });
                return Some((new_idx, new_pos, new_end));
            }
        }
        None
    }

    fn release(&mut self, idx: usize) {
        if let Some(seg) = self.segments.get_mut(idx) {
            seg.claimed = false;
        }
    }

    fn all_complete(&self) -> bool {
        self.segments
            .iter()
            .all(|s| s.pos.load(Ordering::Relaxed) >= s.end.load(Ordering::Relaxed))
    }
}

// --------------------------------------------------------------------------- Probe & Offset Write

struct ProbeInfo {
    final_url: String,
    total_size: Option<u64>,
    supports_range: bool,
    etag: String,
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    // Format: "bytes 0-0/524288000"
    let (_, total_str) = header.rsplit_once('/')?;
    total_str.trim().parse::<u64>().ok()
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
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if status == 206 {
        let total = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total);
        // Drain the 1-byte body so reqwest keeps the warm TCP+TLS socket in its connection pool!
        let _ = resp.bytes().await;
        return Ok(ProbeInfo {
            final_url,
            total_size: total,
            supports_range: total.is_some(),
            etag,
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

// --------------------------------------------------------------------------- Main Per-File Segmented Download

pub enum DownloadOutcome {
    Completed { bytes: u64 },
    Cancelled,
    Failed(String),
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

    // 1. Probe file size & Range support (refreshing URL once if initial token already expired)
    let mut current_url = initial_url;
    let probe = match probe_url(&client, &current_url).await {
        Ok(p) => p,
        Err((status, err)) => {
            if matches!(status, 403 | 404 | 410) {
                if let Some(fresh) = refresh_url().await {
                    current_url = fresh;
                    match probe_url(&client, &current_url).await {
                        Ok(p) => p,
                        Err((_, e2)) => return DownloadOutcome::Failed(e2),
                    }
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

    if cancel.load(Ordering::Relaxed) {
        return DownloadOutcome::Cancelled;
    }

    current_url = probe.final_url;
    let total_size = probe.total_size.unwrap_or(0);
    if total_size > 0 {
        progress.total_bytes.store(total_size, Ordering::Relaxed);
        adaptive.notify_file_size(total_size);
    }

    // 2. Fallback: single-stream download when server doesn't support Range or file is small (< 8 MB)
    if !probe.supports_range || total_size < MIN_SEGMENT_SPLIT_BYTES {
        return download_single_stream(
            &client,
            &current_url,
            &p_path,
            &final_path,
            &m_path,
            progress,
            cancel,
        )
        .await;
    }

    // 3. Open or pre-allocate .flgpart file and initialize / resume segment pool
    let seg_count = optimal_segments_per_file(total_size, active_files_hint);
    let existing_meta: Option<ResumeMeta> = if p_path.is_file() && m_path.is_file() {
        std::fs::read_to_string(&m_path)
            .ok()
            .and_then(|s| serde_json::from_str::<ResumeMeta>(&s).ok())
            .filter(|m| {
                m.total_size == total_size
                    && !m.segments.is_empty()
                    && (m.etag.is_empty() || probe.etag.is_empty() || m.etag == probe.etag)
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

    if existing_meta.is_none() {
        if let Err(e) = file.set_len(total_size) {
            return DownloadOutcome::Failed(format!("Could not allocate file space: {e}"));
        }
    }

    let pool = Arc::new(Mutex::new(match existing_meta {
        Some(meta) => SegmentPool::from_resume(meta, m_path.clone()),
        None => SegmentPool::from_fresh(total_size, probe.etag.clone(), seg_count, m_path.clone()),
    }));

    let already_written = pool.lock().unwrap().total_written();
    progress.downloaded_bytes.store(already_written, Ordering::Relaxed);
    pool.lock().unwrap().maybe_save_meta(true);

    let shared_file = Arc::new(file);
    let shared_url = Arc::new(Mutex::new(current_url));
    let refresh_fn = Arc::new(refresh_url);
    let refresh_lock = Arc::new(tokio::sync::Mutex::new(()));
    let fatal_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    // 4. Spawn worker pool with dynamic work-stealing + mid-download link auto-refresh
    let mut join_set = tokio::task::JoinSet::new();
    for _ in 0..seg_count {
        let client_c = client.clone();
        let pool_c = pool.clone();
        let file_c = shared_file.clone();
        let url_c = shared_url.clone();
        let refresh_c = refresh_fn.clone();
        let refresh_lock_c = refresh_lock.clone();
        let prog_c = progress.clone();
        let adapt_c = adaptive.clone();
        let cancel_c = cancel.clone();
        let err_c = fatal_err.clone();

        join_set.spawn(async move {
            let mut wbuf: Vec<u8> = Vec::with_capacity(WRITE_BUF_CAPACITY);

            loop {
                if cancel_c.load(Ordering::Relaxed) || err_c.lock().unwrap().is_some() {
                    return;
                }

                let next_seg = {
                    let mut p = pool_c.lock().unwrap();
                    p.claim_or_steal()
                };
                let Some((seg_idx, pos_arc, end_arc)) = next_seg else {
                    return;
                };

                let mut retries = 0u32;
                let mut refreshed_for_seg = false;

                loop {
                    if cancel_c.load(Ordering::Relaxed) || err_c.lock().unwrap().is_some() {
                        pool_c.lock().unwrap().release(seg_idx);
                        return;
                    }

                    let cur_pos = pos_arc.load(Ordering::Relaxed);
                    let cur_end = end_arc.load(Ordering::Relaxed);
                    if cur_pos >= cur_end {
                        break;
                    }

                    let req_url = url_c.lock().unwrap().clone();
                    let range_hdr = format!("bytes={cur_pos}-{}", cur_end - 1);
                    let resp_res = client_c
                        .get(&req_url)
                        .header("Range", &range_hdr)
                        .header("Accept-Encoding", "identity")
                        .send()
                        .await;

                    let mut resp = match resp_res {
                        Ok(r) => r,
                        Err(e) => {
                            retries += 1;
                            if retries > MAX_RETRIES_PER_SEGMENT {
                                *err_c.lock().unwrap() = Some(format!("Network error: {e}"));
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(500 * retries as u64)).await;
                            continue;
                        }
                    };

                    let status = resp.status().as_u16();
                    if status == 429 {
                        adapt_c.record_rate_limit();
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() = Some("ERR_RATE_LIMIT".into());
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        let wait_secs = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u64>().ok())
                            .unwrap_or(2 * retries as u64)
                            .clamp(1, 30);
                        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                        continue;
                    }

                    // Mid-download expired token recovery (403/404/410)
                    if matches!(status, 403 | 404 | 410) && !refreshed_for_seg {
                        refreshed_for_seg = true;
                        let _guard = refresh_lock_c.lock().await;
                        // Check if another worker already refreshed the URL while we waited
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

                    if status != 206 && !(status == 200 && cur_pos == 0) {
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() = Some(format!("Server error (HTTP {status})"));
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(600 * retries as u64)).await;
                        continue;
                    }

                    // Stream response chunks into 512 KB buffer and flush directly to exact byte offset
                    wbuf.clear();
                    let mut buf_start_offset = cur_pos;
                    let mut stream_err = false;

                    while let Some(chunk_res) = match resp.chunk().await {
                        Ok(opt) => opt.map(Ok),
                        Err(e) => Some(Err(e)),
                    } {
                        if cancel_c.load(Ordering::Relaxed) || err_c.lock().unwrap().is_some() {
                            break;
                        }
                        let chunk = match chunk_res {
                            Ok(b) => b,
                            Err(_) => {
                                stream_err = true;
                                break;
                            }
                        };

                        // Respect dynamic work-stealing: check if another worker shrank our end bound!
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

                        if wbuf.len() >= WRITE_BUF_CAPACITY || (buf_start_offset + wbuf.len() as u64) >= live_end {
                            let to_write = wbuf.len() as u64;
                            if let Err(e) = write_at_offset(&file_c, &wbuf, buf_start_offset) {
                                *err_c.lock().unwrap() = Some(format!("Disk write error: {e}"));
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                            buf_start_offset += to_write;
                            pos_arc.store(buf_start_offset, Ordering::Release);
                            prog_c.downloaded_bytes.fetch_add(to_write, Ordering::Relaxed);
                            wbuf.clear();

                            if let Ok(mut p) = pool_c.try_lock() {
                                p.maybe_save_meta(false);
                            }
                            if buf_start_offset >= end_arc.load(Ordering::Acquire) {
                                break;
                            }
                        }
                    }

                    // Flush any remaining buffered bytes on segment end / cancel / drop
                    if !wbuf.is_empty() {
                        let live_end = end_arc.load(Ordering::Acquire);
                        let allowed = live_end.saturating_sub(buf_start_offset) as usize;
                        let flush_len = wbuf.len().min(allowed);
                        if flush_len > 0 {
                            if let Err(e) = write_at_offset(&file_c, &wbuf[..flush_len], buf_start_offset) {
                                *err_c.lock().unwrap() = Some(format!("Disk write error: {e}"));
                                pool_c.lock().unwrap().release(seg_idx);
                                return;
                            }
                            buf_start_offset += flush_len as u64;
                            pos_arc.store(buf_start_offset, Ordering::Release);
                            prog_c.downloaded_bytes.fetch_add(flush_len as u64, Ordering::Relaxed);
                        }
                        wbuf.clear();
                    }

                    if pos_arc.load(Ordering::Relaxed) >= end_arc.load(Ordering::Relaxed) {
                        break;
                    }
                    if cancel_c.load(Ordering::Relaxed) || err_c.lock().unwrap().is_some() {
                        pool_c.lock().unwrap().release(seg_idx);
                        return;
                    }
                    if stream_err {
                        retries += 1;
                        if retries > MAX_RETRIES_PER_SEGMENT {
                            *err_c.lock().unwrap() = Some("Connection dropped repeatedly".into());
                            pool_c.lock().unwrap().release(seg_idx);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(450 * retries as u64)).await;
                    }
                }

                pool_c.lock().unwrap().release(seg_idx);
            }
        });
    }

    while join_set.join_next().await.is_some() {}

    // Always persist exact resume state before dropping handle
    {
        let mut p = pool.lock().unwrap();
        p.maybe_save_meta(true);
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = shared_file.sync_data();
        return DownloadOutcome::Cancelled;
    }
    if let Some(err) = fatal_err.lock().unwrap().take() {
        let _ = shared_file.sync_data();
        return DownloadOutcome::Failed(err);
    }
    if !pool.lock().unwrap().all_complete() {
        let _ = shared_file.sync_data();
        return DownloadOutcome::Failed("Download ended before all parts finished".into());
    }

    // Flush & close file handle before atomic rename on Windows
    let _ = shared_file.sync_data();
    drop(shared_file);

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

async fn download_single_stream(
    client: &reqwest::Client,
    url: &str,
    p_path: &Path,
    final_path: &Path,
    m_path: &Path,
    progress: Arc<ActiveFileProgress>,
    cancel: Arc<AtomicBool>,
) -> DownloadOutcome {
    let mut resp = match client
        .get(url)
        .header("Accept-Encoding", "identity")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => return DownloadOutcome::Failed(format!("HTTP {}", r.status().as_u16())),
        Err(e) => return DownloadOutcome::Failed(format!("Network error: {e}")),
    };

    if let Some(len) = resp.content_length() {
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
    while let Some(chunk_res) = match resp.chunk().await {
        Ok(opt) => opt.map(Ok),
        Err(e) => Some(Err(e)),
    } {
        if cancel.load(Ordering::Relaxed) {
            return DownloadOutcome::Cancelled;
        }
        let chunk = match chunk_res {
            Ok(b) => b,
            Err(e) => return DownloadOutcome::Failed(format!("Network error: {e}")),
        };
        if let Err(e) = file.write_all(&chunk) {
            return DownloadOutcome::Failed(format!("Disk write error: {e}"));
        }
        written += chunk.len() as u64;
        progress.downloaded_bytes.store(written, Ordering::Relaxed);
    }

    let _ = file.sync_data();
    drop(file);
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

// --------------------------------------------------------------------------- Unit Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_size_aware_concurrency_and_segments() {
        // 500 MB parts -> 3 concurrent files, 6 segments each (18 total sockets)
        let mb500 = 500 * 1024 * 1024;
        assert_eq!(recommended_files_for_size(mb500), 3);
        assert_eq!(optimal_segments_per_file(mb500, 3), 6);

        // 1 GB parts -> 2 concurrent files, 8 segments each (16 total sockets)
        let gb1 = 1024 * 1024 * 1024;
        assert_eq!(recommended_files_for_size(gb1), 2);
        assert_eq!(optimal_segments_per_file(gb1, 2), 8);

        // 2 GB parts -> 2 concurrent files, 12 segments each (24 total sockets)
        let gb2 = 2 * 1024 * 1024 * 1024;
        assert_eq!(recommended_files_for_size(gb2), 2);
        assert_eq!(optimal_segments_per_file(gb2, 2), 12);

        // Respects global connection budget when 5 files run simultaneously
        assert!(optimal_segments_per_file(gb2, 5) * 5 <= MAX_GLOBAL_CONNECTIONS);
    }

    #[tokio::test]
    async fn test_builtin_segmented_download_and_resume_integrity() {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 10 MB deterministic payload (> MIN_SEGMENT_SPLIT_BYTES so multi-segment + work-stealing runs!)
        let payload: Arc<Vec<u8>> = Arc::new((0..(10 * 1024 * 1024)).map(|i| ((i * 31 + 17) & 0xFF) as u8).collect());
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
                            if let Some(rest) = line.strip_prefix("Range: bytes=").or_else(|| line.strip_prefix("range: bytes=")) {
                                if let Some((a, b)) = rest.trim().split_once('-') {
                                    if let (Ok(s), Ok(e)) = (a.parse::<usize>(), b.parse::<usize>()) {
                                        range_bounds = Some((s.min(total - 1), e.min(total - 1)));
                                    }
                                }
                            }
                        }
                        if let Some((s, e)) = range_bounds {
                            let slice = &data[s..=e];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\nETag: \"test-etag\"\r\nConnection: keep-alive\r\n\r\n",
                                slice.len()
                            );
                            if sock.write_all(hdr.as_bytes()).await.is_err() { return; }
                            if sock.write_all(slice).await.is_err() { return; }
                        } else {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nETag: \"test-etag\"\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                            return;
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
        let prog = Arc::new(ActiveFileProgress::new(0));
        let adapt = Arc::new(AdaptiveController::new(true, 2));
        let cancel = Arc::new(AtomicBool::new(false));

        let outcome = download_file_segmented(
            SegmentedDownloadJob {
                client: client.clone(),
                initial_url: url.clone(),
                filename: "game.part01.rar".into(),
                save_dir: tmp_dir.clone(),
                active_files_hint: 2,
                progress: prog.clone(),
                adaptive: adapt.clone(),
                cancel: cancel.clone(),
            },
            || async { None },
        )
        .await;

        match outcome {
            DownloadOutcome::Completed { bytes } => assert_eq!(bytes as usize, payload.len()),
            DownloadOutcome::Cancelled => panic!("unexpected cancel"),
            DownloadOutcome::Failed(e) => panic!("download failed: {e}"),
        }

        let written = std::fs::read(tmp_dir.join("game.part01.rar")).unwrap();
        assert_eq!(Sha256::digest(&written).to_vec(), expected_hash);
        assert!(!part_path(&tmp_dir, "game.part01.rar").exists());
        assert!(!meta_path(&tmp_dir, "game.part01.rar").exists());

        let _ = std::fs::remove_dir_all(&tmp_dir);
        srv.abort();
    }

    #[test]
    fn test_dynamic_work_stealing_splits_largest_active_segment() {
        let mut pool = SegmentPool::from_fresh(
            100 * 1024 * 1024,
            "etag-1".into(),
            2,
            PathBuf::from("unused.flgmeta"),
        );
        // Claim both initial segments (0..50MB and 50..100MB)
        let (i0, pos0, end0) = pool.claim_or_steal().unwrap();
        let (_i1, pos1, end1) = pool.claim_or_steal().unwrap();
        assert_eq!(end0.load(Ordering::Relaxed), 50 * 1024 * 1024);
        assert_eq!(end1.load(Ordering::Relaxed), 100 * 1024 * 1024);

        // Worker 0 finishes its entire 50MB while Worker 1 is only at 60MB (40MB left)
        pos0.store(50 * 1024 * 1024, Ordering::Relaxed);
        pos1.store(60 * 1024 * 1024, Ordering::Relaxed);
        pool.release(i0);

        // Worker 0 steals half of Worker 1's remaining 40MB -> splits at 80MB!
        let (_i2, pos2, end2) = pool.claim_or_steal().unwrap();
        assert_eq!(end1.load(Ordering::Relaxed), 80 * 1024 * 1024);
        assert_eq!(pos2.load(Ordering::Relaxed), 80 * 1024 * 1024);
        assert_eq!(end2.load(Ordering::Relaxed), 100 * 1024 * 1024);
    }

    #[test]
    fn test_tail_overlap_trigger() {
        let p = ActiveFileProgress::new(0);
        p.total_bytes.store(500 * 1024 * 1024, Ordering::Relaxed);
        p.downloaded_bytes.store(200 * 1024 * 1024, Ordering::Relaxed);
        p.speed_bps.store(20 * 1024 * 1024, Ordering::Relaxed); // 15s left, 40%
        assert!(!p.ready_for_tail_overlap());

        // Speed ramps to 60 MB/s -> 5s left -> triggers early overlap!
        p.speed_bps.store(60 * 1024 * 1024, Ordering::Relaxed);
        assert!(p.ready_for_tail_overlap());

        // Or >= 82% complete even at slow speed
        p.speed_bps.store(1024 * 1024, Ordering::Relaxed);
        p.downloaded_bytes.store(420 * 1024 * 1024, Ordering::Relaxed);
        assert!(p.ready_for_tail_overlap());
    }
}
