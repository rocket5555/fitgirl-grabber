use crate::resolver::looks_like_challenge;
use aes_gcm::aead::consts::{U12, U16};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::aes::{Aes128, Aes256};
use aes_gcm::AesGcm;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use pbkdf2::pbkdf2_hmac;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use url::Url;

pub const FF_HOST: &str = "fuckingfast.co";
pub const FF_BASE: &str = "https://fuckingfast.co/";
pub const DN_HOST: &str = "datanodes.to";
pub const FK_HOST: &str = "filekeeper.net";
const B58_ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const ACRONYMS: &[&str] = &[
    "vo", "hd", "4k", "2k", "3d", "ost", "dlc", "sfx", "mp", "vr",
    "uk", "us", "pt", "br", "hq", "lq", "sd", "ui", "jp", "kr", "cn",
];

const DOWNLOAD_EXTS: &[&str] = &[
    "rar", "bin", "zip", "7z", "iso", "exe", "msi", "tar", "gz", "xz",
    "bz2", "zst", "apk", "dmg", "pkg", "mp4", "mkv", "avi", "mp3", "flac",
    "pdf", "epub", "cab", "nsp", "xci", "wad", "nspz",
];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub file_id: String,
    pub filename: String,
    pub hoster: String, // "fuckingfast" | "datanodes" | "filekeeper" | "direct"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_hoster: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSource {
    pub id: String,
    pub label: String,
    pub paste_url: Option<String>,
    #[serde(skip)]
    pub direct_links: Vec<Link>,
}

pub struct LoadedSource {
    pub links: Vec<Link>,
    pub desc: String,
    pub repack_bytes: Option<u64>,
    pub active_mirror: String,
    pub mirrors: Vec<MirrorSource>,
}

#[derive(Debug, Clone)]
pub struct LinkClassification {
    pub category: String, // "main" | "optional" | "selective"
    pub tag_key: String,
    pub label: String,
}

fn b58_value(byte: u8) -> Option<u32> {
    B58_ALPHABET.iter().position(|&b| b == byte).map(|p| p as u32)
}

pub fn base58_decode(text: &str) -> Result<Vec<u8>, String> {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return Err("ERR_PASTE_WRONG_KEY".into());
    }
    let mut bytes: Vec<u8> = vec![0];
    for ch in cleaned.bytes() {
        let mut carry = b58_value(ch).ok_or_else(|| "ERR_PASTE_WRONG_KEY".to_string())?;
        for b in bytes.iter_mut().rev() {
            carry += (*b as u32) * 58;
            *b = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    // Strip leading zero produced by initial vec![0]
    let first_non_zero = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let mut out = bytes[first_non_zero..].to_vec();
    let leading_ones = cleaned.bytes().take_while(|&b| b == b'1').count();
    if leading_ones > 0 {
        let mut prefixed = vec![0u8; leading_ones];
        prefixed.extend_from_slice(&out);
        out = prefixed;
    }
    Ok(out)
}

pub async fn fetch_paste(client: &reqwest::Client, paste_url: &str) -> Result<(Value, String), String> {
    let cleaned = paste_url.trim();
    let (page_url, key_fragment) = cleaned
        .split_once('#')
        .ok_or_else(|| "ERR_MISSING_KEY".to_string())?;
    let key_fragment = key_fragment.trim();
    if key_fragment.is_empty() {
        return Err("ERR_MISSING_KEY".into());
    }

    let mut current = Url::parse(page_url).map_err(|_| "ERR_INVALID_PASTE".to_string())?;
    let mut resp = None;
    for _ in 0..4 {
        let r = client
            .get(current.as_str())
            .header("X-Requested-With", "JSONHttpRequest")
            .send()
            .await
            .map_err(|_| "ERR_PASTE_NETWORK".to_string())?;
        let st = r.status().as_u16();
        if matches!(st, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = r.headers().get("location").and_then(|v| v.to_str().ok()) {
                if let Ok(next) = current.join(loc.trim()) {
                    current = next;
                    continue;
                }
            }
        }
        resp = Some(r);
        break;
    }
    let resp = resp.ok_or_else(|| "ERR_PASTE_NETWORK".to_string())?;

    if !resp.status().is_success() {
        return Err(format!("ERR_PASTE_SERVER:{}", resp.status().as_u16()));
    }

    let payload: Value = resp
        .json()
        .await
        .map_err(|_| "ERR_INVALID_PASTE".to_string())?;

    if !payload.is_object() {
        return Err("ERR_INVALID_PASTE".into());
    }
    if let Some(status) = payload.get("status").and_then(|v| v.as_i64()) {
        if status != 0 {
            return Err("ERR_PASTE_EXPIRED".into());
        }
    }
    Ok((payload, key_fragment.to_string()))
}

pub fn decrypt_paste(payload: &Value, key_fragment: &str) -> Result<String, String> {
    if payload.get("v").and_then(|v| v.as_i64()) != Some(2) {
        return Err("ERR_PASTE_UNSUPPORTED".into());
    }
    let adata = payload
        .get("adata")
        .ok_or_else(|| "ERR_PASTE_CORRUPT".to_string())?;
    let spec = adata
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.as_array())
        .filter(|s| s.len() >= 8)
        .ok_or_else(|| "ERR_PASTE_CORRUPT".to_string())?;
    let ct_b64 = payload
        .get("ct")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "ERR_PASTE_CORRUPT".to_string())?;

    let algo = spec[5].as_str().unwrap_or("");
    let mode = spec[6].as_str().unwrap_or("");
    if algo != "aes" || mode != "gcm" {
        return Err("ERR_PASTE_UNSUPPORTED".into());
    }

    let key_bits = spec[3].as_u64().ok_or("ERR_PASTE_CORRUPT")? as usize;
    let key_size = key_bits / 8;
    let iterations = spec[2].as_u64().ok_or("ERR_PASTE_CORRUPT")? as u32;
    let iv = B64
        .decode(spec[0].as_str().ok_or("ERR_PASTE_CORRUPT")?)
        .map_err(|_| "ERR_PASTE_CORRUPT")?;
    let salt = B64
        .decode(spec[1].as_str().ok_or("ERR_PASTE_CORRUPT")?)
        .map_err(|_| "ERR_PASTE_CORRUPT")?;
    let ct = B64
        .decode(ct_b64)
        .map_err(|_| "ERR_PASTE_CORRUPT")?;

    let mut raw_key = base58_decode(key_fragment)?;
    if raw_key.len() > key_size {
        let first_nz = raw_key.iter().position(|&b| b != 0).unwrap_or(raw_key.len());
        raw_key = raw_key[first_nz..].to_vec();
        if raw_key.len() > key_size {
            return Err("ERR_PASTE_WRONG_KEY".into());
        }
    }
    let mut key = vec![0u8; key_size];
    let offset = key_size - raw_key.len();
    key[offset..].copy_from_slice(&raw_key);

    let mut derived = vec![0u8; key_size];
    pbkdf2_hmac::<Sha256>(&key, &salt, iterations, &mut derived);

    let aad_str = serde_json::to_string(adata).map_err(|_| "ERR_PASTE_CORRUPT")?;
    let aead_payload = Payload {
        msg: &ct,
        aad: aad_str.as_bytes(),
    };

    let mut plain = match (key_size, iv.len()) {
        (32, 12) => {
            let cipher = AesGcm::<Aes256, U12>::new_from_slice(&derived).map_err(|_| "ERR_PASTE_CORRUPT")?;
            cipher.decrypt(iv.as_slice().into(), aead_payload)
        }
        (32, 16) => {
            let cipher = AesGcm::<Aes256, U16>::new_from_slice(&derived).map_err(|_| "ERR_PASTE_CORRUPT")?;
            cipher.decrypt(iv.as_slice().into(), aead_payload)
        }
        (16, 12) => {
            let cipher = AesGcm::<Aes128, U12>::new_from_slice(&derived).map_err(|_| "ERR_PASTE_CORRUPT")?;
            cipher.decrypt(iv.as_slice().into(), aead_payload)
        }
        (16, 16) => {
            let cipher = AesGcm::<Aes128, U16>::new_from_slice(&derived).map_err(|_| "ERR_PASTE_CORRUPT")?;
            cipher.decrypt(iv.as_slice().into(), aead_payload)
        }
        _ => return Err("ERR_PASTE_UNSUPPORTED".into()),
    }
    .map_err(|_| "ERR_PASTE_WRONG_KEY".to_string())?;

    let compression = spec[7].as_str().unwrap_or("");
    if compression == "zlib" {
        let mut decompressed = Vec::new();
        if ZlibDecoder::new(plain.as_slice()).read_to_end(&mut decompressed).is_ok() {
            plain = decompressed;
        } else {
            let mut raw_dec = Vec::new();
            DeflateDecoder::new(plain.as_slice())
                .read_to_end(&mut raw_dec)
                .map_err(|_| "ERR_PASTE_CORRUPT".to_string())?;
            plain = raw_dec;
        }
    } else if !compression.is_empty() && compression != "none" {
        return Err("ERR_PASTE_UNSUPPORTED".into());
    }

    let text = String::from_utf8_lossy(&plain).to_string();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) {
        if let Some(Value::String(inner)) = map.get("paste") {
            return Ok(inner.clone());
        }
    }
    Ok(text)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn invalid_filename_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]+"#).unwrap())
}

fn part_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(\.part\d+)?\.(bin|rar|zip|7z|iso|exe|tar|gz)$").unwrap())
}

fn split_archive_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(?:r\d{2}|z\d{2}|\d{3})$").unwrap())
}

pub fn sanitize_filename(name: &str, fallback: &str) -> String {
    let decoded = percent_decode(name);
    let mut raw = decoded.trim();
    if let Some((_, tail)) = raw.rsplit_once(['/', '\\']) {
        raw = tail;
    }
    let replaced = invalid_filename_re().replace_all(raw, "_");
    let mut cleaned = replaced.trim_matches(|c| c == ' ' || c == '.').to_string();
    if cleaned.is_empty() {
        let fb = invalid_filename_re().replace_all(fallback, "_");
        cleaned = fb.trim_matches(|c| c == ' ' || c == '.').to_string();
        if cleaned.is_empty() {
            cleaned = "download".into();
        }
    }
    let stem = cleaned.split('.').next().unwrap_or("").to_uppercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        cleaned = format!("_{cleaned}");
    }
    cleaned
}

fn extract_ff_file_id(parsed: &Url) -> String {
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    if host != FF_HOST && host != format!("www.{FF_HOST}") {
        return String::new();
    }
    let segs: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() == 1 {
        segs[0].to_string()
    } else if segs.len() == 2 && segs[0].eq_ignore_ascii_case("f") {
        segs[1].to_string()
    } else {
        String::new()
    }
}

fn extract_hosted_file(parsed: &Url) -> Option<(&'static str, String, String)> {
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    let (hoster, prefix) = if host == DN_HOST || host == format!("www.{DN_HOST}") {
        ("datanodes", "dn")
    } else if host == FK_HOST || host == format!("www.{FK_HOST}") {
        ("filekeeper", "fk")
    } else {
        return None;
    };
    let segs: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
    let id = *segs.first()?;
    // Ignore non-file site pages like /download, /login, /register
    if id.len() < 8
        || matches!(
            id.to_lowercase().as_str(),
            "download" | "login" | "register" | "premium" | "contact" | "tos" | "dmca" | "faq"
        )
    {
        return None;
    }
    let path_name = segs
        .get(1)
        .map(|s| percent_decode(s))
        .unwrap_or_else(|| id.to_string());
    Some((hoster, format!("{prefix}:{id}"), path_name))
}

fn is_downloadable_direct_url(parsed: &Url, filename: &str) -> bool {
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    if host == format!("dl.{FF_HOST}") || host.ends_with(&format!(".{FF_HOST}")) {
        return true;
    }
    let low = filename.to_lowercase();
    if let Some(ext) = Path::new(&low).extension().and_then(|e| e.to_str()) {
        if DOWNLOAD_EXTS.contains(&ext) {
            return true;
        }
    }
    split_archive_re().is_match(&low)
}

fn trim_unmatched_parens(s: &str) -> &str {
    let mut out = s.trim_end_matches(&[']', '}', '>', '"', '\'', '.', ',', ';'][..]);
    while out.ends_with(')') {
        let opens = out.bytes().filter(|&b| b == b'(').count();
        let closes = out.bytes().filter(|&b| b == b')').count();
        if closes > opens {
            out = &out[..out.len() - 1];
        } else {
            break;
        }
    }
    out
}

pub fn parse_links(paste_text: &str) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();

    for line in paste_text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Find all http:// or https:// starts on this line
        let lower = line.to_lowercase();
        let mut starts: Vec<usize> = Vec::new();
        let mut search_from = 0;
        while search_from < lower.len() {
            let next_http = lower[search_from..].find("http://").map(|i| search_from + i);
            let next_https = lower[search_from..].find("https://").map(|i| search_from + i);
            let next = match (next_http, next_https) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            match next {
                Some(idx) => {
                    starts.push(idx);
                    search_from = idx + 7;
                }
                None => break,
            }
        }

        for (i, &start) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(line.len());
            let candidate = trim_unmatched_parens(line[start..end].trim());
            let (raw_base, raw_frag) = match candidate.split_once('#') {
                Some((b, f)) => (b, Some(f)),
                None => (candidate, None),
            };
            let base = trim_unmatched_parens(raw_base.split_whitespace().next().unwrap_or(""));
            let frag = raw_frag.map(|f| {
                let mut f = trim_unmatched_parens(f.trim());
                if let Some((head, _)) = f.split_once(") ") {
                    f = head;
                } else if let Some((head, _)) = f.split_once("] ") {
                    f = head;
                }
                f
            });

            let Ok(parsed) = Url::parse(base) else {
                continue;
            };
            if parsed.host_str().is_none() {
                continue;
            }

            let file_id = extract_ff_file_id(&parsed);
            let (hoster, resolved_id, filename, dedup_key) = if !file_id.is_empty() {
                let name_src = frag.filter(|f| !f.is_empty()).unwrap_or(&file_id);
                (
                    "fuckingfast".to_string(),
                    file_id.clone(),
                    sanitize_filename(name_src, &file_id),
                    format!("ff:{file_id}"),
                )
            } else if let Some((h, hid, hname)) = extract_hosted_file(&parsed) {
                let name_src = frag.filter(|f| !f.is_empty()).unwrap_or(&hname);
                (
                    h.to_string(),
                    hid.clone(),
                    sanitize_filename(name_src, &hid),
                    hid,
                )
            } else {
                let path_name = parsed
                    .path_segments()
                    .and_then(|mut s| s.next_back())
                    .map(percent_decode)
                    .unwrap_or_default();
                let raw_name = frag
                    .filter(|f| !f.is_empty())
                    .map(|f| f.to_string())
                    .unwrap_or(path_name);
                if !is_downloadable_direct_url(&parsed, &raw_name) {
                    continue;
                }
                let fallback = if raw_name.is_empty() { "download" } else { &raw_name };
                (
                    "direct".to_string(),
                    String::new(),
                    sanitize_filename(fallback, "download"),
                    format!("url:{base}"),
                )
            };

            if let Some(&existing_idx) = seen.get(&dedup_key) {
                let placeholder = sanitize_filename(
                    if resolved_id.is_empty() { "download" } else { &resolved_id },
                    "download",
                );
                if frag.is_some_and(|f| !f.is_empty()) && links[existing_idx].filename == placeholder {
                    links[existing_idx].filename = filename;
                }
                continue;
            }

            seen.insert(dedup_key, links.len());
            links.push(Link {
                url: base.to_string(),
                file_id: resolved_id,
                filename,
                hoster,
                backup_url: None,
                backup_hoster: None,
            });
        }
    }

    links
}

pub fn is_privatebin_url(text: &str) -> bool {
    let cleaned = text.trim();
    if cleaned.is_empty() || cleaned.contains(['\n', '\r', ' ']) {
        return false;
    }
    let low = cleaned.to_lowercase();
    if !low.starts_with("http://") && !low.starts_with("https://") {
        return false;
    }
    let Some((base, frag)) = cleaned.split_once('#') else {
        return false;
    };
    if frag.is_empty() || frag.contains(['.', '/']) {
        return false;
    }
    let Ok(parsed) = Url::parse(base) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    if host == FF_HOST || host.ends_with(&format!(".{FF_HOST}")) {
        return false;
    }
    frag.bytes().all(|b| b58_value(b).is_some())
}

fn anchor_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<a\b[^>]*\bhref\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s>"']+))[^>]*>(.*?)</a>"#)
            .unwrap()
    })
}

fn html_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap())
}

fn ff_url_in_html_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)https?://(?:www\.|dl\.)?fuckingfast\.co/[^\s"'<>\\]+"#).unwrap()
    })
}

fn dn_url_in_html_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)https?://(?:www\.)?datanodes\.to/[^\s"'<>\\]+"#).unwrap()
    })
}

fn fk_url_in_html_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)https?://(?:www\.)?filekeeper\.net/[^\s"'<>\\]+"#).unwrap()
    })
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&#038;", "&")
        .replace("&#38;", "&")
        .replace("&#8211;", "--")
        .replace("&ndash;", "--")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub enum PageExtract {
    PasteUrl(String),
    DirectLinks(Vec<Link>),
    NoMirror,
}

fn extract_scoped_host_links(html: &str, around_pos: Option<usize>, re: &Regex) -> Vec<Link> {
    if let Some(pos) = around_pos {
        let tail = &html[ceil_char_boundary(html, pos)..];
        let li_end = tail
            .to_lowercase()
            .find("</li>")
            .unwrap_or_else(|| tail.len().min(60_000));
        let slice = &tail[..li_end];
        let scoped: String = re
            .find_iter(slice)
            .map(|m| decode_html_entities(m.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_links(&scoped);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    let joined: String = re
        .find_iter(html)
        .map(|m| decode_html_entities(m.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    parse_links(&joined)
}

#[cfg(test)]
fn extract_scoped_ff_links(html: &str, around_pos: Option<usize>) -> Vec<Link> {
    extract_scoped_host_links(html, around_pos, ff_url_in_html_re())
}

/// Extracts ALL supported direct download mirrors from a FitGirl / repack webpage in priority order:
/// 1. FuckingFast (fastest, instant direct HTTP, zero CAPTCHA)
/// 2. FileKeeper.net (100% automated background HTTP, zero CAPTCHA)
/// 3. DataNodes (backup mirror #2, requires human Turnstile check in built-in window)
pub fn extract_mirrors_from_html(html: &str) -> Vec<MirrorSource> {
    struct Slot {
        id: &'static str,
        label: &'static str,
        needle: &'static str,
        paste_prio: u8,
        paste_url: Option<String>,
        mention_pos: Option<usize>,
    }

    let mut slots = [
        Slot {
            id: "fuckingfast",
            label: "FuckingFast",
            needle: "fuckingfast",
            paste_prio: 255,
            paste_url: None,
            mention_pos: None,
        },
        Slot {
            id: "filekeeper",
            label: "FileKeeper",
            needle: "filekeeper",
            paste_prio: 255,
            paste_url: None,
            mention_pos: None,
        },
        Slot {
            id: "datanodes",
            label: "DataNodes",
            needle: "datanodes",
            paste_prio: 255,
            paste_url: None,
            mention_pos: None,
        },
    ];

    for cap in anchor_tag_re().captures_iter(html) {
        let full_match = cap.get(0).unwrap();
        let raw_href = cap
            .get(1)
            .or_else(|| cap.get(2))
            .or_else(|| cap.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        let href = decode_html_entities(raw_href.trim());
        let inner_raw = cap.get(4).map(|m| m.as_str()).unwrap_or("");
        let inner_text = html_tag_re().replace_all(inner_raw, " ").to_lowercase();

        for slot in &mut slots {
            if slot.mention_pos.is_none() && inner_text.contains(slot.needle) {
                slot.mention_pos = Some(full_match.start());
            }
        }

        if !is_privatebin_url(&href) {
            continue;
        }

        let mut matched_direct = false;
        for slot in &mut slots {
            if inner_text.contains(slot.needle) {
                matched_direct = true;
                let is_update = inner_text.contains("update") || inner_text.contains("patch");
                let prio = if is_update { 2 } else { 1 };
                if prio < slot.paste_prio {
                    slot.paste_prio = prio;
                    slot.paste_url = Some(href.clone());
                }
                break;
            }
        }
        if matched_direct {
            continue;
        }

        // Skip anchors explicitly naming unsupported filehosters
        if inner_text.contains("onedrive")
            || inner_text.contains("multiupload")
            || inner_text.contains("qiwi")
            || inner_text.contains("rapidgator")
        {
            continue;
        }

        let start = floor_char_boundary(html, full_match.start().saturating_sub(140));
        let end = ceil_char_boundary(html, (full_match.end() + 100).min(html.len()));
        let ctx = html_tag_re().replace_all(&html[start..end], " ").to_lowercase();
        for slot in &mut slots {
            if ctx.contains(slot.needle) && 3 < slot.paste_prio {
                slot.paste_prio = 3;
                slot.paste_url = Some(href.clone());
                break;
            }
        }
    }

    let mut out = Vec::new();
    for slot in slots {
        let re = match slot.id {
            "fuckingfast" => ff_url_in_html_re(),
            "datanodes" => dn_url_in_html_re(),
            _ => fk_url_in_html_re(),
        };
        let direct_links = extract_scoped_host_links(html, slot.mention_pos, re);
        if slot.paste_url.is_some() || !direct_links.is_empty() {
            out.push(MirrorSource {
                id: slot.id.to_string(),
                label: slot.label.to_string(),
                paste_url: slot.paste_url,
                direct_links,
            });
        }
    }
    out
}

/// Detects when the user pasted or dropped 2+ standalone game page / PrivateBin paste URLs at once,
/// so the app can load the first game immediately and auto-queue the rest!
pub fn extract_multi_game_sources(raw: &str) -> Option<Vec<String>> {
    let lines: Vec<String> = raw
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return None;
    }
    let all_game_or_paste = lines.iter().all(|line| {
        if line.contains(' ') {
            return false;
        }
        let low = line.to_lowercase();
        if !(low.starts_with("http://") || low.starts_with("https://")) {
            return false;
        }
        if is_privatebin_url(line) {
            return true;
        }
        // Standalone webpage URL (e.g. fitgirl-repacks.site/game/) that is NOT an individual filehoster link
        parse_links(line).is_empty()
    });
    if all_game_or_paste {
        Some(lines)
    } else {
        None
    }
}

pub fn attach_backup_links(primary: &mut [Link], backup: &[Link]) {
    if backup.is_empty() {
        return;
    }
    let by_name: HashMap<String, (&str, &str)> = backup
        .iter()
        .map(|b| (b.filename.to_lowercase(), (b.url.as_str(), b.hoster.as_str())))
        .collect();
    for item in primary.iter_mut() {
        if item.backup_url.is_none() {
            if let Some(&(b_url, b_host)) = by_name.get(&item.filename.to_lowercase()) {
                item.backup_url = Some(b_url.to_string());
                item.backup_hoster = Some(b_host.to_string());
            }
        }
    }
}

pub async fn load_links_for_mirror(
    client: &reqwest::Client,
    mirror: &MirrorSource,
) -> Result<Vec<Link>, String> {
    if let Some(ref paste_url) = mirror.paste_url {
        match fetch_paste(client, paste_url).await {
            Ok((payload, key)) => {
                let text = decrypt_paste(&payload, &key)?;
                let parsed = parse_links(&text);
                if !parsed.is_empty() {
                    return Ok(parsed);
                }
            }
            Err(err) => {
                if !mirror.direct_links.is_empty() {
                    return Ok(mirror.direct_links.clone());
                }
                return Err(err);
            }
        }
    }
    if !mirror.direct_links.is_empty() {
        return Ok(mirror.direct_links.clone());
    }
    Err("ERR_NO_LINKS".into())
}

/// Extracts the FuckingFast PrivateBin paste URL (preferred) or embedded direct
/// `fuckingfast.co` links from a FitGirl / repack webpage HTML document.
#[cfg(test)]
pub fn extract_fuckingfast_from_html(html: &str) -> PageExtract {
    let mut best_paste: Option<(u8, String, usize)> = None; // (priority, url, match_pos)
    let mut ff_mention_pos: Option<usize> = None;

    for cap in anchor_tag_re().captures_iter(html) {
        let full_match = cap.get(0).unwrap();
        let raw_href = cap
            .get(1)
            .or_else(|| cap.get(2))
            .or_else(|| cap.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        let href = decode_html_entities(raw_href.trim());
        let inner_raw = cap.get(4).map(|m| m.as_str()).unwrap_or("");
        let inner_text = html_tag_re().replace_all(inner_raw, " ").to_lowercase();

        if ff_mention_pos.is_none() && inner_text.contains("fuckingfast") {
            ff_mention_pos = Some(full_match.start());
        }

        if !is_privatebin_url(&href) {
            continue;
        }

        // Priority 1: Anchor text directly names FuckingFast (e.g. "Filehoster: FuckingFast")
        if inner_text.contains("fuckingfast") {
            let is_update = inner_text.contains("update") || inner_text.contains("patch");
            let prio = if is_update { 2 } else { 1 };
            if best_paste.as_ref().is_none_or(|(p, _, _)| prio < *p) {
                best_paste = Some((prio, href, full_match.start()));
                if prio == 1 {
                    break;
                }
            }
            continue;
        }

        // Skip anchors explicitly naming a different filehoster
        if inner_text.contains("datanodes")
            || inner_text.contains("filekeeper")
            || inner_text.contains("onedrive")
            || inner_text.contains("multiupload")
            || inner_text.contains("qiwi")
            || inner_text.contains("rapidgator")
        {
            continue;
        }

        // Priority 3: Surrounding list-item/context text mentions FuckingFast
        let start = floor_char_boundary(html, full_match.start().saturating_sub(140));
        let end = ceil_char_boundary(html, (full_match.end() + 100).min(html.len()));
        let ctx = html_tag_re().replace_all(&html[start..end], " ").to_lowercase();
        if ctx.contains("fuckingfast") {
            let prio = 3;
            if best_paste.as_ref().is_none_or(|(p, _, _)| prio < *p) {
                best_paste = Some((prio, href, full_match.start()));
            }
        }
    }

    if let Some((_, paste_url, _)) = best_paste {
        return PageExtract::PasteUrl(paste_url);
    }

    // Fallback: extract direct fuckingfast.co links (scoped to the FuckingFast <li> spoiler first)
    let links = extract_scoped_ff_links(html, ff_mention_pos);
    if !links.is_empty() {
        return PageExtract::DirectLinks(links);
    }

    PageExtract::NoMirror
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

async fn fetch_webpage_html(client: &reqwest::Client, page_url: &str) -> Result<String, String> {
    let mut current = Url::parse(page_url).map_err(|_| "ERR_MISSING_KEY".to_string())?;
    if current.scheme() != "http" && current.scheme() != "https" {
        return Err("ERR_MISSING_KEY".into());
    }

    for _hop in 0..6 {
        let resp = client
            .get(current.as_str())
            .header(
                "Accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await
            .map_err(|_| "ERR_PASTE_NETWORK".to_string())?;

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
                if let Ok(next_url) = current.join(loc.trim()) {
                    current = next_url;
                    continue;
                }
            }
            return Err("ERR_PASTE_NETWORK".into());
        }

        if status == 404 || status == 410 {
            return Err("ERR_PAGE_NOT_FOUND".into());
        }
        if matches!(status, 401 | 403 | 503 | 520..=524) {
            return Err("ERR_PAGE_BLOCKED".into());
        }
        if !resp.status().is_success() {
            return Err(format!("ERR_PASTE_SERVER:{status}"));
        }

        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        if !content_type.is_empty()
            && !content_type.contains("text/html")
            && !content_type.contains("application/xhtml")
            && !content_type.contains("text/plain")
        {
            return Err("ERR_MISSING_KEY".into());
        }

        // Guard memory against unexpectedly large non-HTML downloads (4 MB max)
        if resp.content_length().is_some_and(|len| len > 4 * 1024 * 1024) {
            return Err("ERR_MISSING_KEY".into());
        }

        let body = resp.text().await.map_err(|_| "ERR_PASTE_NETWORK".to_string())?;
        let head = &body[..ceil_char_boundary(&body, body.len().min(3000))];
        if looks_like_challenge(head) {
            return Err("ERR_PAGE_BLOCKED".into());
        }
        return Ok(body);
    }

    Err("ERR_PASTE_NETWORK".into())
}

fn repack_size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)repack\s+size\s*:\s*(?:from\s+)?(\d+(?:\.\d+)?)\s*(?:/\s*\d+(?:\.\d+)?\s*)?(tb|gb|mb)\b")
            .unwrap()
    })
}

/// Extracts FitGirl's stated "Repack Size" (e.g. "17.1 GB", "from 68.8 GB", "from 38.4/41.2 GB")
/// from a game webpage HTML document so total download size and disk-space checks work immediately.
pub fn extract_repack_size_from_html(html: &str) -> Option<u64> {
    let plain = html_tag_re().replace_all(html, " ");
    let cap = repack_size_re().captures(&plain)?;
    let val: f64 = cap.get(1)?.as_str().parse().ok()?;
    let unit = cap.get(2)?.as_str().to_lowercase();
    let mult: f64 = match unit.as_str() {
        "tb" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "gb" => 1024.0 * 1024.0 * 1024.0,
        "mb" => 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = (val * mult).round() as u64;
    if bytes > 0 { Some(bytes) } else { None }
}

pub async fn load_source_with_mirrors(
    client: &reqwest::Client,
    source: &str,
) -> Result<LoadedSource, String> {
    let cleaned = source.trim();
    if cleaned.is_empty() {
        return Err("ERR_EMPTY_INPUT".into());
    }

    let unquoted = cleaned.trim_matches(&['"', '\''][..]);
    if !unquoted.contains(['\n', '\r']) {
        let p = Path::new(unquoted);
        if p.is_file() {
            let text = std::fs::read_to_string(p).map_err(|_| "ERR_READ_FILE".to_string())?;
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            let links = parse_links(&text);
            let active = links.first().map(|l| l.hoster.clone()).unwrap_or_default();
            return Ok(LoadedSource {
                links,
                desc: name,
                repack_bytes: None,
                active_mirror: active,
                mirrors: Vec::new(),
            });
        }
    }

    if is_privatebin_url(cleaned) {
        let (payload, key) = fetch_paste(client, cleaned).await?;
        let text = decrypt_paste(&payload, &key)?;
        let links = parse_links(&text);
        let active = links.first().map(|l| l.hoster.clone()).unwrap_or_default();
        return Ok(LoadedSource {
            links,
            desc: "paste link".into(),
            repack_bytes: None,
            active_mirror: active,
            mirrors: Vec::new(),
        });
    }

    let links = parse_links(cleaned);
    if !links.is_empty() {
        let active = links.first().map(|l| l.hoster.clone()).unwrap_or_default();
        return Ok(LoadedSource {
            links,
            desc: "pasted links".into(),
            repack_bytes: None,
            active_mirror: active,
            mirrors: Vec::new(),
        });
    }

    // Webpage URL: extract ALL supported mirrors (FuckingFast -> DataNodes -> FileKeeper)
    // and automatically fall back if the primary mirror is missing or expired!
    let low = cleaned.to_lowercase();
    if !cleaned.contains(['\n', '\r', ' '])
        && (low.starts_with("http://") || low.starts_with("https://"))
    {
        let html = fetch_webpage_html(client, cleaned).await?;
        let repack_bytes = extract_repack_size_from_html(&html);
        let mirrors = extract_mirrors_from_html(&html);
        if mirrors.is_empty() {
            return Err("ERR_PAGE_NO_FF".into());
        }

        let mut last_err = "ERR_NO_LINKS".to_string();
        for (idx, mirror) in mirrors.iter().enumerate() {
            match load_links_for_mirror(client, mirror).await {
                Ok(mut primary_links) if !primary_links.is_empty() => {
                    // Attach backup mirror direct links by filename match (fast, zero extra network calls!)
                    for (other_i, other) in mirrors.iter().enumerate() {
                        if other_i != idx && !other.direct_links.is_empty() {
                            attach_backup_links(&mut primary_links, &other.direct_links);
                        }
                    }
                    let desc = if mirror.id == "fuckingfast" {
                        "game page".to_string()
                    } else {
                        format!("game page ({})", mirror.label)
                    };
                    return Ok(LoadedSource {
                        links: primary_links,
                        desc,
                        repack_bytes,
                        active_mirror: mirror.id.clone(),
                        mirrors,
                    });
                }
                Ok(_) => {}
                Err(e) => {
                    last_err = e;
                }
            }
        }
        return Err(last_err);
    }

    Err("ERR_NO_LINKS".into())
}

#[cfg(test)]
pub async fn load_links_from_source(
    client: &reqwest::Client,
    source: &str,
) -> Result<(Vec<Link>, String, Option<u64>), String> {
    let loaded = load_source_with_mirrors(client, source).await?;
    Ok((loaded.links, loaded.desc, loaded.repack_bytes))
}

fn humanize_tag(slug: &str) -> String {
    let stem_cow = part_ext_re().replace(slug, "");
    let stem = stem_cow.split('.').next().unwrap_or(&stem_cow);
    let words: Vec<String> = stem
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let low = w.to_lowercase();
            if ACRONYMS.contains(&low.as_str()) {
                low.to_uppercase()
            } else {
                let mut chars = low.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().to_string() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect();
    if words.is_empty() {
        slug.to_string()
    } else {
        words.join(" ")
    }
}

pub fn classify_link(link: &Link) -> LinkClassification {
    let low = link.filename.to_lowercase();
    if let Some(slug) = low.strip_prefix("fg-optional-") {
        let stem_cow = part_ext_re().replace(slug, "");
        let stem = stem_cow.split('.').next().unwrap_or(&stem_cow);
        return LinkClassification {
            category: "optional".into(),
            tag_key: format!("opt:{stem}"),
            label: humanize_tag(slug),
        };
    }
    if let Some(slug) = low.strip_prefix("fg-selective-") {
        let stem_cow = part_ext_re().replace(slug, "");
        let stem = stem_cow.split('.').next().unwrap_or(&stem_cow);
        return LinkClassification {
            category: "selective".into(),
            tag_key: format!("sel:{stem}"),
            label: humanize_tag(slug),
        };
    }
    LinkClassification {
        category: "main".into(),
        tag_key: "main".into(),
        label: "Game".into(),
    }
}

pub fn infer_title(links: &[Link]) -> String {
    // Pass 1: prefer standard repack main archives containing "_--_" / " -- " / "--fitgirl"
    // so prepended setup-fix files (e.g. "RDR2_Updated_Setup_Files.part1.rar") don't override the game title.
    for require_marker in [true, false] {
        for link in links {
            if classify_link(link).category != "main" {
                continue;
            }
            let mut name = link.filename.as_str();
            let mut found_marker = false;
            for marker in ["_--_", " -- ", "--fitgirl"] {
                if let Some((head, _)) = name.split_once(marker) {
                    name = head;
                    found_marker = true;
                    break;
                }
            }
            if require_marker && !found_marker {
                continue;
            }
            let stripped = part_ext_re().replace(name, "");
            let cleaned = stripped
                .replace(['_', '.'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let trimmed = cleaned.trim_matches(|c| c == '-' || c == '_' || c == ' ');
            if trimmed.len() >= 3 && !trimmed.to_lowercase().starts_with("fg-") {
                return trimmed.to_string();
            }
        }
    }
    "Download Queue".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn b58_encode(data: &[u8]) -> String {
        let mut digits = vec![0u8];
        for &byte in data {
            let mut carry = byte as u32;
            for d in digits.iter_mut().rev() {
                carry += (*d as u32) * 256;
                *d = (carry % 58) as u8;
                carry /= 58;
            }
            while carry > 0 {
                digits.insert(0, (carry % 58) as u8);
                carry /= 58;
            }
        }
        let first_nz = digits.iter().position(|&d| d != 0).unwrap_or(digits.len());
        let leading_zeros = data.iter().take_while(|&&b| b == 0).count();
        let mut out = "1".repeat(leading_zeros);
        for &d in &digits[first_nz..] {
            out.push(B58_ALPHABET[d as usize] as char);
        }
        out
    }

    #[test]
    fn test_base58_and_privatebin_roundtrip() {
        let key = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
                   16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31];
        let enc = b58_encode(&key);
        assert_eq!(base58_decode(&enc).unwrap(), key);

        let iv = [7u8; 12];
        let salt = [9u8; 8];
        let adata = serde_json::json!([
            [B64.encode(iv), B64.encode(salt), 1000, 256, 128, "aes", "gcm", "zlib"],
            "plaintext", 0, 0
        ]);
        let mut derived = [0u8; 32];
        pbkdf2_hmac::<Sha256>(&key, &salt, 1000, &mut derived);

        let raw = serde_json::json!({"paste": "https://fuckingfast.co/abc123#Forza_Horizon_6_--_fitgirl-repacks.site_--_.part01.rar"}).to_string();
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(raw.as_bytes()).unwrap();
        let compressed = z.finish().unwrap();

        let cipher = AesGcm::<Aes256, U12>::new_from_slice(&derived).unwrap();
        let aad_str = serde_json::to_string(&adata).unwrap();
        let ct = cipher
            .encrypt(iv.as_slice().into(), Payload { msg: &compressed, aad: aad_str.as_bytes() })
            .unwrap();
        let payload = serde_json::json!({ "v": 2, "status": 0, "adata": adata, "ct": B64.encode(ct) });

        let decrypted = decrypt_paste(&payload, &enc).unwrap();
        assert!(decrypted.contains("Forza_Horizon_6"));
    }

    #[test]
    fn test_parse_links_filters_webpages_and_classifies_optional() {
        let sample = "\
            https://fitgirl-repacks.site/forza-horizon-6/\n\
            https://discord.gg/abc\n\
            - [P1](https://fuckingfast.co/a1#Forza_Horizon_6_--_fitgirl-repacks.site_--_.part01.rar)\n\
            https://fuckingfast.co/a1\n\
            https://dl.fuckingfast.co/dl/tok/direct.rar\n\
            https://fuckingfast.co/o1#fg-optional-brazilian-vo.bin\n\
            https://fuckingfast.co/o2#fg-optional-hd-videos.bin\n\
            https://fuckingfast.co/s1#fg-selective-english.bin\n";

        let links = parse_links(sample);
        assert_eq!(links.len(), 5);
        assert_eq!(infer_title(&links), "Forza Horizon 6");
        assert_eq!(links[0].file_id, "a1");
        assert_eq!(links[1].file_id, "");
        assert_eq!(classify_link(&links[2]).category, "optional");
        assert_eq!(classify_link(&links[2]).label, "Brazilian VO");
        assert_eq!(classify_link(&links[3]).label, "HD Videos");
        assert_eq!(classify_link(&links[4]).category, "selective");
        assert_eq!(classify_link(&links[4]).label, "English");
    }

    #[test]
    fn test_structured_error_codes() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let client = reqwest::Client::new();
        assert_eq!(
            rt.block_on(load_links_from_source(&client, "   ")).unwrap_err(),
            "ERR_EMPTY_INPUT"
        );
        assert_eq!(
            rt.block_on(load_links_from_source(&client, "not a link at all")).unwrap_err(),
            "ERR_NO_LINKS"
        );
        assert_eq!(base58_decode("0OIl").unwrap_err(), "ERR_PASTE_WRONG_KEY");
    }

    #[test]
    fn test_extract_fuckingfast_from_html_variants() {
        // 1. Multiple mirrors with paste links -> picks FuckingFast specifically (even with &amp;)
        let html_multi = r#"
            <h3>Download Mirrors (Direct Links)</h3>
            <ul>
              <li><a href="https://paste.fitgirl-repacks.site/?dn111#AAA111BBB">Filehoster: DataNodes</a></li>
              <li><a href="https://paste.fitgirl-repacks.site/?ff222&amp;x=1#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ">Filehoster: FuckingFast</a> (REALLY Fucking Fast)</li>
              <li><a href="https://paste.fitgirl-repacks.site/?fk333#CCC333DDD">Filehoster: FileKeeper.net</a></li>
            </ul>
        "#;
        assert_eq!(
            extract_fuckingfast_from_html(html_multi),
            PageExtract::PasteUrl(
                "https://paste.fitgirl-repacks.site/?ff222&x=1#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ".into()
            )
        );

        // 2. Context text outside <a> mentions FuckingFast
        let html_ctx = r#"
            <li>Filehoster: FuckingFast - <a href="https://paste.fitgirl-repacks.site/?ff999#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ">Open paste</a></li>
        "#;
        assert_eq!(
            extract_fuckingfast_from_html(html_ctx),
            PageExtract::PasteUrl(
                "https://paste.fitgirl-repacks.site/?ff999#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ".into()
            )
        );

        // 3. Direct embedded fuckingfast.co links inside collapsible spoiler (no paste link)
        let html_direct = r#"
            <div class="su-spoiler-content">
              <a href="https://fuckingfast.co/abc123#The_Legend_of_Zelda_--_fitgirl-repacks.site_--_.part01.rar">part01</a>
              <a href="https://fuckingfast.co/def456#The_Legend_of_Zelda_--_fitgirl-repacks.site_--_.part02.rar">part02</a>
              <a href="https://1337x.to/torrent/99999/">Torrent</a>
            </div>
        "#;
        match extract_fuckingfast_from_html(html_direct) {
            PageExtract::DirectLinks(links) => {
                assert_eq!(links.len(), 2);
                assert_eq!(links[0].file_id, "abc123");
                assert_eq!(links[1].file_id, "def456");
            }
            other => panic!("Expected DirectLinks, got {other:?}"),
        }

        // 4. Page with no FuckingFast mirror at all
        let html_none = r#"
            <ul>
              <li><a href="https://paste.fitgirl-repacks.site/?dn111#AAA111BBB">Filehoster: DataNodes</a></li>
              <li><a href="https://1337x.to/torrent/12345/">1337x</a></li>
            </ul>
        "#;
        assert_eq!(extract_fuckingfast_from_html(html_none), PageExtract::NoMirror);
    }

    #[test]
    fn test_extract_repack_size_from_html() {
        assert_eq!(
            extract_repack_size_from_html("<p>Repack Size: <strong>17.1 GB</strong></p>"),
            Some((17.1 * 1024.0 * 1024.0 * 1024.0f64).round() as u64)
        );
        assert_eq!(
            extract_repack_size_from_html("Repack Size: from 68.8 GB"),
            Some((68.8 * 1024.0 * 1024.0 * 1024.0f64).round() as u64)
        );
        assert_eq!(
            extract_repack_size_from_html("Repack Size: from 38.4/41.2 GB"),
            Some((38.4 * 1024.0 * 1024.0 * 1024.0f64).round() as u64)
        );
        assert_eq!(
            extract_repack_size_from_html("Repack Size: 850 MB"),
            Some(850 * 1024 * 1024)
        );
    }

    #[test]
    fn test_backup_mirrors_and_multi_game_split() {
        let html_multi = r#"
            <h3>Download Mirrors (Direct Links)</h3>
            <ul>
              <li><a href="https://paste.fitgirl-repacks.site/?dn111#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ">Filehoster: DataNodes</a>
                <div class="su-spoiler-content">
                  <a href="https://datanodes.to/1j2g7w6vw09i/Game_--_fitgirl-repacks.site_--_.part01.rar">part01</a>
                  <a href="https://datanodes.to/ifv6sm3h1jdl/Game_--_fitgirl-repacks.site_--_.part02.rar">part02</a>
                </div>
              </li>
              <li><a href="https://paste.fitgirl-repacks.site/?ff222#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ">Filehoster: FuckingFast</a>
                <div class="su-spoiler-content">
                  <a href="https://fuckingfast.co/4l22180lwn0x#Game_--_fitgirl-repacks.site_--_.part01.rar">part01</a>
                  <a href="https://fuckingfast.co/cyfy2jhsusum#Game_--_fitgirl-repacks.site_--_.part02.rar">part02</a>
                </div>
              </li>
              <li><a href="https://paste.fitgirl-repacks.site/?fk333#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ">Filehoster: FileKeeper.net</a></li>
            </ul>
        "#;

        let mirrors = extract_mirrors_from_html(html_multi);
        assert_eq!(mirrors.len(), 3);
        // Strict priority order: FuckingFast -> FileKeeper -> DataNodes
        assert_eq!(mirrors[0].id, "fuckingfast");
        assert_eq!(mirrors[1].id, "filekeeper");
        assert_eq!(mirrors[2].id, "datanodes");
        assert_eq!(mirrors[2].direct_links.len(), 2);
        assert_eq!(mirrors[2].direct_links[0].hoster, "datanodes");
        assert_eq!(mirrors[2].direct_links[0].file_id, "dn:1j2g7w6vw09i");

        // Attach backup mirror URLs to primary links by matching filename
        let mut primary = mirrors[0].direct_links.clone();
        attach_backup_links(&mut primary, &mirrors[2].direct_links);
        assert_eq!(primary[0].backup_hoster.as_deref(), Some("datanodes"));
        assert!(primary[0].backup_url.as_deref().unwrap().contains("datanodes.to/1j2g7w6vw09i"));

        // Page with ONLY DataNodes (no FuckingFast) still extracts DataNodes cleanly!
        let html_dn_only = r#"
            <ul>
              <li><a href="https://paste.fitgirl-repacks.site/?dn111#5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ">Filehoster: DataNodes</a>
                <a href="https://datanodes.to/1j2g7w6vw09i/Game_--_fitgirl-repacks.site_--_.part01.rar">part01</a>
              </li>
            </ul>
        "#;
        let dn_only = extract_mirrors_from_html(html_dn_only);
        assert_eq!(dn_only.len(), 1);
        assert_eq!(dn_only[0].id, "datanodes");

        // Multi-game paste split
        let multi = "https://fitgirl-repacks.site/elden-ring/\nhttps://fitgirl-repacks.site/cyberpunk-2077/\n";
        let split = extract_multi_game_sources(multi).expect("Should split 2 game URLs");
        assert_eq!(split.len(), 2);
        // Individual filehoster links must NOT be treated as multi-game queue
        let ff_list = "https://fuckingfast.co/abc123#a.rar\nhttps://fuckingfast.co/def456#b.rar\n";
        assert!(extract_multi_game_sources(ff_list).is_none());
    }

    #[test]
    #[ignore]
    fn test_live_game_page_urls() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .unwrap();

        for url in [
            "https://fitgirl-repacks.site/legend-of-zelda-ocarina-of-time/",
            "https://fitgirl-repacks.site/red-dead-redemption-2/",
        ] {
            let loaded = rt.block_on(load_source_with_mirrors(&client, url)).expect("live FitGirl page load");
            println!(
                "OK {url} -> {} links, active='{}', mirrors={:?}, backups_attached={}",
                loaded.links.len(),
                loaded.active_mirror,
                loaded.mirrors.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                loaded.links.iter().filter(|l| l.backup_url.is_some()).count()
            );
            assert!(!loaded.links.is_empty());
            assert!(loaded.mirrors.len() >= 2, "Expected FuckingFast + DataNodes mirrors");

            // Also verify switching to DataNodes backup mirror loads real DataNodes links!
            if let Some(dn) = loaded.mirrors.iter().find(|m| m.id == "datanodes") {
                let dn_links = rt.block_on(load_links_for_mirror(&client, dn)).expect("DataNodes mirror load");
                println!("  Backup mirror DataNodes -> {} links (first={})", dn_links.len(), dn_links[0].url);
                assert!(!dn_links.is_empty());
                assert_eq!(dn_links[0].hoster, "datanodes");
            }
            if let Some(fk) = loaded.mirrors.iter().find(|m| m.id == "filekeeper") {
                let fk_links = rt.block_on(load_links_for_mirror(&client, fk)).expect("FileKeeper mirror load");
                println!("  Backup mirror FileKeeper -> {} links (first={})", fk_links.len(), fk_links[0].url);
                assert!(!fk_links.is_empty());
                assert_eq!(fk_links[0].hoster, "filekeeper");
            }
        }
    }
}
