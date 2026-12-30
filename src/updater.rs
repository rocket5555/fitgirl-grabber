use crate::idm::format_bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

pub const GITHUB_REPO: &str = "rocket5555/fitgirl-grabber";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub available: bool,
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub download_url: String,
    pub sha256_url: String,
    pub size_bytes: u64,
    pub size_text: String,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub stage: String, // "downloading" | "verifying" | "restarting"
    pub percent: u32,
    pub downloaded_text: String,
    pub total_text: String,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    match (parse_semver(remote), parse_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

fn parse_expected_sha256(checksum_text: &str) -> Option<String> {
    for line in checksum_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let token = trimmed.split_whitespace().next()?;
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(token.to_lowercase());
        }
    }
    None
}

/// Cleans up the `.old` backup left over from a completed OTA self-update on startup.
pub fn cleanup_old_exe() {
    if let Ok(cur) = std::env::current_exe() {
        let old = old_backup_path(&cur);
        if old.is_file() {
            let _ = std::fs::remove_file(old);
        }
        let staged = staged_update_path(&cur);
        if staged.is_file() {
            let _ = std::fs::remove_file(staged);
        }
    }
}

fn old_backup_path(current_exe: &Path) -> PathBuf {
    let mut s = current_exe.as_os_str().to_os_string();
    s.push(".old");
    PathBuf::from(s)
}

fn staged_update_path(current_exe: &Path) -> PathBuf {
    let mut s = current_exe.as_os_str().to_os_string();
    s.push(".update.tmp");
    PathBuf::from(s)
}

pub async fn check_for_update(http: &reqwest::Client) -> Result<UpdateInfo, String> {
    let api_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let resp = http
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("Fitgirl-Grabber/{CURRENT_VERSION}"))
        .send()
        .await
        .map_err(|_| "ERR_UPDATE_NETWORK".to_string())?;

    if !resp.status().is_success() {
        return Err("ERR_UPDATE_NETWORK".into());
    }

    let rel: GhRelease = resp
        .json()
        .await
        .map_err(|_| "ERR_UPDATE_NETWORK".to_string())?;

    let latest_clean = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    let exe_asset = rel
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().ends_with(".exe"));
    let sha_asset = rel
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().contains("sha256"));

    let (download_url, size_bytes) = match exe_asset {
        Some(a) => (a.browser_download_url.clone(), a.size),
        None => (String::new(), 0),
    };
    let sha256_url = sha_asset
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default();

    let available = is_newer_version(&latest_clean, CURRENT_VERSION) && !download_url.is_empty();

    Ok(UpdateInfo {
        available,
        current_version: CURRENT_VERSION.to_string(),
        latest_version: latest_clean,
        release_url: rel.html_url,
        download_url,
        sha256_url,
        size_bytes,
        size_text: format_bytes(size_bytes),
        notes: rel.body.trim().to_string(),
    })
}

/// Downloads the latest verified `.exe`, checks its SHA-256 hash against `SHA256SUMS.txt`,
/// atomically swaps the running Windows executable (zero `.bat`/`cmd.exe` flash!), and relaunches.
pub async fn download_and_install_update(
    client: &reqwest::Client,
    info: &UpdateInfo,
    app: &AppHandle,
) -> Result<(), String> {
    if info.download_url.is_empty() {
        return Err("ERR_UPDATE_FAILED".into());
    }
    let current_exe = std::env::current_exe().map_err(|_| "ERR_UPDATE_FAILED".to_string())?;
    let staged_path = staged_update_path(&current_exe);

    // Verify target folder is writable before downloading
    let mut out_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&staged_path)
        .map_err(|_| "ERR_UPDATE_READONLY".to_string())?;

    let _ = app.emit(
        "update_progress",
        UpdateProgressEvent {
            stage: "downloading".into(),
            percent: 0,
            downloaded_text: String::new(),
            total_text: info.size_text.clone(),
        },
    );

    let mut resp = client
        .get(&info.download_url)
        .header("User-Agent", format!("Fitgirl-Grabber/{CURRENT_VERSION}"))
        .send()
        .await
        .map_err(|_| {
            let _ = std::fs::remove_file(&staged_path);
            "ERR_UPDATE_NETWORK".to_string()
        })?;

    if !resp.status().is_success() {
        let _ = std::fs::remove_file(&staged_path);
        return Err("ERR_UPDATE_FAILED".into());
    }

    let total = resp.content_length().unwrap_or(info.size_bytes);
    let total_text = format_bytes(total);
    let mut downloaded: u64 = 0;
    let mut hasher = Sha256::new();
    let mut first_two = [0u8; 2];
    let mut header_read = 0usize;
    let mut last_pct: u32 = 999;

    while let Some(chunk) = resp.chunk().await.map_err(|_| {
        let _ = std::fs::remove_file(&staged_path);
        "ERR_UPDATE_NETWORK".to_string()
    })? {
        if header_read < 2 {
            let take = (2 - header_read).min(chunk.len());
            first_two[header_read..header_read + take].copy_from_slice(&chunk[..take]);
            header_read += take;
        }
        hasher.update(&chunk);
        out_file.write_all(&chunk).map_err(|_| {
            let _ = std::fs::remove_file(&staged_path);
            "ERR_UPDATE_FAILED".to_string()
        })?;
        downloaded += chunk.len() as u64;

        let pct = if total > 0 {
            ((downloaded as f64 / total as f64) * 100.0).round().clamp(0.0, 100.0) as u32
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            let _ = app.emit(
                "update_progress",
                UpdateProgressEvent {
                    stage: "downloading".into(),
                    percent: pct,
                    downloaded_text: format_bytes(downloaded),
                    total_text: total_text.clone(),
                },
            );
        }
    }

    let _ = out_file.sync_all();
    drop(out_file);

    // Basic PE executable sanity check ("MZ" header + >= 1 MB)
    if &first_two != b"MZ" || downloaded < 1024 * 1024 {
        let _ = std::fs::remove_file(&staged_path);
        return Err("ERR_UPDATE_HASH_MISMATCH".into());
    }

    let _ = app.emit(
        "update_progress",
        UpdateProgressEvent {
            stage: "verifying".into(),
            percent: 100,
            downloaded_text: format_bytes(downloaded),
            total_text,
        },
    );

    // Cryptographic SHA-256 verification against the release's SHA256SUMS.txt
    if !info.sha256_url.is_empty() {
        let actual_hex: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sum_text = client
            .get(&info.sha256_url)
            .header("User-Agent", format!("Fitgirl-Grabber/{CURRENT_VERSION}"))
            .send()
            .await
            .map_err(|_| {
                let _ = std::fs::remove_file(&staged_path);
                "ERR_UPDATE_NETWORK".to_string()
            })?
            .text()
            .await
            .map_err(|_| {
                let _ = std::fs::remove_file(&staged_path);
                "ERR_UPDATE_NETWORK".to_string()
            })?;
        let Some(expected_hex) = parse_expected_sha256(&sum_text) else {
            let _ = std::fs::remove_file(&staged_path);
            return Err("ERR_UPDATE_HASH_MISMATCH".into());
        };
        if actual_hex != expected_hex {
            let _ = std::fs::remove_file(&staged_path);
            return Err("ERR_UPDATE_HASH_MISMATCH".into());
        }
    }

    let _ = app.emit(
        "update_progress",
        UpdateProgressEvent {
            stage: "restarting".into(),
            percent: 100,
            downloaded_text: String::new(),
            total_text: String::new(),
        },
    );

    // Atomic Windows self-replace: NTFS allows renaming a running .exe, then moving the verified update in!
    let old_path = old_backup_path(&current_exe);
    if old_path.exists() {
        let _ = std::fs::remove_file(&old_path);
    }
    std::fs::rename(&current_exe, &old_path).map_err(|_| {
        let _ = std::fs::remove_file(&staged_path);
        "ERR_UPDATE_READONLY".to_string()
    })?;

    if std::fs::rename(&staged_path, &current_exe).is_err() {
        // Rollback cleanly so the user is never left without an .exe!
        let _ = std::fs::rename(&old_path, &current_exe);
        let _ = std::fs::remove_file(&staged_path);
        return Err("ERR_UPDATE_FAILED".into());
    }

    // Spawn the newly updated executable with --relaunch so it waits cleanly for our mutex release
    let _ = std::process::Command::new(&current_exe)
        .arg("--relaunch")
        .spawn();
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("v1.0.1", "1.0.0"));
        assert!(is_newer_version("1.1.0", "1.0.9"));
        assert!(is_newer_version("2.0.0", "1.9.9"));
        assert!(!is_newer_version("1.0.0", "1.0.0"));
        assert!(!is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("v1.0.0", "1.0.1"));
    }

    #[test]
    fn test_parse_expected_sha256() {
        let line = "B4806125FEE906482D1CC5A3257B18E00D6F564D67AB7A2D4D0FF6D4994550E2  Fitgirl.Grabber.exe\n";
        assert_eq!(
            parse_expected_sha256(line).as_deref(),
            Some("b4806125fee906482d1cc5a3257b18e00d6f564d67ab7a2d4d0ff6d4994550e2")
        );
        assert_eq!(parse_expected_sha256("invalid checksum"), None);
    }
}
