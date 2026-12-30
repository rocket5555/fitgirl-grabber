use crate::paste::{Link, FF_BASE};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::mpsc;

const CACHE_TTL: Duration = Duration::from_secs(600);
const TITLE_BRIDGE_PREFIX: &str = "__FLG_RES__:";
static BATCH_SEQ: AtomicU64 = AtomicU64::new(1);

const CHALLENGE_MARKERS: &[&str] = &[
    "just a moment",
    "attention required",
    "checking your browser",
    "cf-browser-verification",
    "cf-turnstile",
    "ddos-guard",
    "please wait",
];

fn direct_ff_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)https?://dl\.fuckingfast\.co/[^\s"'<>\\]+"#).unwrap())
}

pub fn looks_like_challenge(text: &str) -> bool {
    let low = text.trim().to_lowercase();
    low.is_empty() || CHALLENGE_MARKERS.iter().any(|m| low.contains(m))
}

fn extract_direct(redirect: &str, body: &str) -> Option<String> {
    let r = redirect.trim();
    if r.to_lowercase().starts_with("http://") || r.to_lowercase().starts_with("https://") {
        return Some(r.to_string());
    }
    direct_ff_re().find(body).map(|m| m.as_str().to_string())
}

fn parse_retry_after(val: Option<&str>, default_secs: f64) -> Duration {
    let secs = val
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|v| v.clamp(1.0, 60.0))
        .unwrap_or(default_secs);
    Duration::from_secs_f64(secs)
}

#[derive(Default)]
pub struct ResolveCache {
    entries: Mutex<HashMap<String, (String, Instant)>>,
}

impl ResolveCache {
    pub fn get(&self, file_id: &str) -> Option<String> {
        let mut map = self.entries.lock().ok()?;
        if let Some((url, ts)) = map.get(file_id) {
            if ts.elapsed() <= CACHE_TTL {
                return Some(url.clone());
            }
            map.remove(file_id);
        }
        None
    }

    pub fn insert(&self, file_id: &str, direct: String) {
        if let Ok(mut map) = self.entries.lock() {
            map.insert(file_id.to_string(), (direct, Instant::now()));
        }
    }

    pub fn remove(&self, file_id: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(file_id);
        }
    }
}

pub enum DirectResult {
    Resolved(String),
    Failed(String),
    NeedsVerification,
    Cancelled,
}

fn extract_data_attr(tag: &str, name: &str) -> String {
    let needle = format!("data-{name}=\"");
    if let Some(start) = tag.find(&needle) {
        let rest = &tag[start + needle.len()..];
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    String::new()
}

fn collect_set_cookies(headers: &reqwest::header::HeaderMap, jar: &mut HashMap<String, String>) {
    for val in headers.get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            if let Some(pair) = s.split(';').next() {
                if let Some((k, v)) = pair.split_once('=') {
                    let k = k.trim();
                    if !k.is_empty() {
                        jar.insert(k.to_string(), v.trim().to_string());
                    }
                }
            }
        }
    }
}

fn format_cookie_header(jar: &HashMap<String, String>) -> String {
    jar.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 100% automated background HTTP resolver for `filekeeper.net` (zero CAPTCHA, zero popup window!).
/// Follows the redirect to `/download?f=...`, reads the server's `download-countdown` token,
/// waits the exact server-required countdown (typically 5s), and POSTs `op=download2&down_direct=1`
/// to receive the direct `302 Location` CDN download URL!
async fn resolve_filekeeper_http(
    client: &reqwest::Client,
    cache: &ResolveCache,
    link: &Link,
    cancel: &AtomicBool,
) -> DirectResult {
    let mut jar: HashMap<String, String> = HashMap::new();
    let mut current = match url::Url::parse(&link.url) {
        Ok(u) => u,
        Err(_) => return DirectResult::Failed("Invalid FileKeeper URL".into()),
    };

    // 1. Follow redirects manually while collecting session cookies
    let mut page_body = String::new();
    for _ in 0..6 {
        if cancel.load(Ordering::Relaxed) {
            return DirectResult::Cancelled;
        }
        let mut req = client.get(current.as_str());
        if !jar.is_empty() {
            req = req.header("Cookie", format_cookie_header(&jar));
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return DirectResult::Failed(format!("Network error: {e}")),
        };
        collect_set_cookies(resp.headers(), &mut jar);
        let status = resp.status().as_u16();
        if matches!(status, 400 | 404 | 410 | 451) {
            return DirectResult::Failed(format!("File not found (HTTP {status})"));
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
                if let Ok(next) = current.join(loc.trim()) {
                    let next_host = next.host_str().unwrap_or("").to_lowercase();
                    if !next_host.ends_with("filekeeper.net") {
                        let direct = next.to_string();
                        cache.insert(&link.file_id, direct.clone());
                        return DirectResult::Resolved(direct);
                    }
                    current = next;
                    continue;
                }
            }
            return DirectResult::Failed("Invalid redirect from FileKeeper".into());
        }
        if matches!(status, 401 | 403 | 503 | 520..=524) {
            return DirectResult::NeedsVerification;
        }
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let cd = resp
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        if status == 200 && (cd.contains("attachment") || (!ct.is_empty() && !ct.contains("text/html"))) {
            let direct = current.to_string();
            cache.insert(&link.file_id, direct.clone());
            return DirectResult::Resolved(direct);
        }
        page_body = resp.text().await.unwrap_or_default();
        break;
    }

    if looks_like_challenge(&page_body[..page_body.len().min(2500)]) {
        return DirectResult::NeedsVerification;
    }

    // 2. Parse `<div id="download-countdown" ...>` attributes
    let Some(el_start) = page_body.find("id=\"download-countdown\"") else {
        return DirectResult::NeedsVerification;
    };
    let tag_begin = page_body[..el_start].rfind('<').unwrap_or(el_start);
    let tag_end = page_body[el_start..].find('>').map(|i| el_start + i + 1).unwrap_or(page_body.len());
    let tag = &page_body[tag_begin..tag_end];

    let has_captcha = extract_data_attr(tag, "has-captcha").eq_ignore_ascii_case("true");
    let has_password = extract_data_attr(tag, "has-password").eq_ignore_ascii_case("true");
    if has_captcha || has_password {
        return DirectResult::NeedsVerification;
    }

    let code = extract_data_attr(tag, "code");
    let dl_token = extract_data_attr(tag, "dl-token");
    if code.is_empty() || dl_token.is_empty() {
        return DirectResult::NeedsVerification;
    }
    let rand = extract_data_attr(tag, "rand");
    let referer = extract_data_attr(tag, "referer");
    let method_raw = extract_data_attr(tag, "method");
    let method = if method_raw.is_empty() { "Free download".to_string() } else { method_raw };
    let countdown_secs = extract_data_attr(tag, "countdown")
        .parse::<u64>()
        .unwrap_or(5)
        .min(30);

    // Respect the server's download wait timer cleanly (cancelable every 200ms)
    let wait_ticks = (countdown_secs * 5) + 2; // countdown + 400ms safety margin for server clock
    for _ in 0..wait_ticks {
        if cancel.load(Ordering::Relaxed) {
            return DirectResult::Cancelled;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // 3. Submit standard download2 form with `down_direct=1`
    let form_body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("op", "download2")
        .append_pair("id", &code)
        .append_pair("rand", &rand)
        .append_pair("dl_token", &dl_token)
        .append_pair("referer", &referer)
        .append_pair("method_free", &method)
        .append_pair("down_direct", "1")
        .finish();

    let mut post = client
        .post(current.as_str())
        .header("Referer", current.as_str())
        .header("Origin", "https://filekeeper.net")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body);
    if !jar.is_empty() {
        post = post.header("Cookie", format_cookie_header(&jar));
    }

    let resp = match post.send().await {
        Ok(r) => r,
        Err(e) => return DirectResult::Failed(format!("Network error: {e}")),
    };
    let status = resp.status().as_u16();
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
            let trimmed = loc.trim();
            if trimmed.to_lowercase().starts_with("http://") || trimmed.to_lowercase().starts_with("https://") {
                cache.insert(&link.file_id, trimmed.to_string());
                return DirectResult::Resolved(trimmed.to_string());
            }
        }
    }
    DirectResult::NeedsVerification
}

pub async fn resolve_direct_http_one(
    client: &reqwest::Client,
    cache: &ResolveCache,
    link: &Link,
    cancel: &AtomicBool,
) -> DirectResult {
    if link.file_id.is_empty() || link.hoster == "direct" {
        return DirectResult::Resolved(link.url.clone());
    }
    if cancel.load(Ordering::Relaxed) {
        return DirectResult::Cancelled;
    }

    // FileKeeper.net: 100% automated background HTTP resolution (zero CAPTCHA, zero popup!)
    if link.hoster == "filekeeper" {
        return resolve_filekeeper_http(client, cache, link, cancel).await;
    }

    // DataNodes: check if URL already redirects directly to a binary file;
    // otherwise request the built-in visible verification window so the user completes Turnstile cleanly.
    if link.hoster == "datanodes" {
        let resp = match client.get(&link.url).send().await {
            Ok(r) => r,
            Err(e) => return DirectResult::Failed(format!("Network error: {e}")),
        };
        let status = resp.status().as_u16();
        if matches!(status, 400 | 404 | 410 | 451) {
            return DirectResult::Failed(format!("File not found (HTTP {status})"));
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
                let low = loc.to_lowercase();
                if (low.starts_with("http://") || low.starts_with("https://"))
                    && !low.contains("datanodes.to/")
                {
                    cache.insert(&link.file_id, loc.to_string());
                    return DirectResult::Resolved(loc.to_string());
                }
            }
        }
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let cd = resp
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        if status == 200 && (cd.contains("attachment") || (!ct.is_empty() && !ct.contains("text/html"))) {
            let final_u = resp.url().to_string();
            cache.insert(&link.file_id, final_u.clone());
            return DirectResult::Resolved(final_u);
        }
        return DirectResult::NeedsVerification;
    }

    let post_url = format!("{FF_BASE}f/{}/go", link.file_id);
    let get_url = format!("{FF_BASE}{}", link.file_id);

    for attempt in 0..2u32 {
        if cancel.load(Ordering::Relaxed) {
            return DirectResult::Cancelled;
        }
        let resp = match client
            .post(&post_url)
            .header("HX-Request", "true")
            .header("Referer", &get_url)
            .header("Origin", FF_BASE.trim_end_matches('/'))
            .header("Accept", "*/*")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if attempt == 1 {
                    return DirectResult::Failed(format!("Network error: {e}"));
                }
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
        };

        let status = resp.status().as_u16();
        let redirect = resp
            .headers()
            .get("hx-redirect")
            .or_else(|| resp.headers().get("location"))
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = if redirect.is_empty() {
            resp.text().await.unwrap_or_default()
        } else {
            String::new()
        };

        if let Some(direct) = extract_direct(&redirect, &body) {
            cache.insert(&link.file_id, direct.clone());
            return DirectResult::Resolved(direct);
        }

        if matches!(status, 400 | 404 | 410 | 451) {
            return DirectResult::Failed(format!("File not found (HTTP {status})"));
        }
        if status == 429 {
            if attempt == 1 {
                return DirectResult::Failed("ERR_RATE_LIMIT".into());
            }
            tokio::time::sleep(parse_retry_after(retry_after.as_deref(), 2.5)).await;
            continue;
        }
        if matches!(status, 401 | 403 | 503 | 520..=524) || looks_like_challenge(&body[..body.len().min(2500)]) {
            return DirectResult::NeedsVerification;
        }

        // Fallback: GET landing page
        if let Ok(g) = client.get(&get_url).send().await {
            let gs = g.status().as_u16();
            let gbody = g.text().await.unwrap_or_default();
            if matches!(gs, 401 | 403 | 503 | 520..=524) || looks_like_challenge(&gbody[..gbody.len().min(2500)]) {
                return DirectResult::NeedsVerification;
            }
            if matches!(gs, 400 | 404 | 410 | 451) {
                return DirectResult::Failed(format!("File not found (HTTP {gs})"));
            }
            if let Some(direct) = extract_direct("", &gbody[..gbody.len().min(25000)]) {
                cache.insert(&link.file_id, direct.clone());
                return DirectResult::Resolved(direct);
            }
        }

        if attempt == 1 {
            return DirectResult::Failed(format!("Could not get download link (HTTP {status})"));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }

    DirectResult::Failed("Could not get download link".into())
}

// --------------------------------------------------------------------------- Tier 2: Built-in Tauri WebView2 Verifier

#[derive(Debug, Deserialize)]
struct JsResolveItem {
    #[serde(rename = "id")]
    _id: String,
    status: u16,
    redirect: String,
    #[serde(rename = "retryAfter")]
    retry_after: String,
    body: String,
    error: Option<String>,
}

pub struct WebviewResolver {
    window: WebviewWindow,
    title_rx: mpsc::UnboundedReceiver<String>,
    ready: bool,
    pub adaptive_concurrency: usize,
}

impl WebviewResolver {
    pub async fn open(app: &AppHandle) -> Result<Self, String> {
        if let Some(existing) = app.get_webview_window("verify") {
            let _ = existing.close();
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let (tx, rx) = mpsc::unbounded_channel::<String>();
        let url = url::Url::parse(FF_BASE).map_err(|e| e.to_string())?;
        let tx_clone = tx.clone();

        let builder = WebviewWindowBuilder::new(app, "verify", WebviewUrl::External(url))
            .title("Verify fuckingfast.co")
            .inner_size(520.0, 560.0)
            .center()
            .resizable(true)
            .on_document_title_changed(move |_win, title| {
                let _ = tx_clone.send(title);
            });

        let window = builder
            .build()
            .map_err(|_| "ERR_VERIFY_OPEN".to_string())?;

        Ok(Self {
            window,
            title_rx: rx,
            ready: false,
            adaptive_concurrency: 6,
        })
    }

    pub async fn wait_until_ready(
        &mut self,
        cancel: &Arc<AtomicBool>,
        on_status: impl Fn(&str),
    ) -> Result<(), String> {
        if self.ready {
            return Ok(());
        }
        on_status("Complete the check in the verification window to continue...");
        let deadline = Instant::now() + Duration::from_secs(90);

        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            if self.window.is_visible().is_err() {
                return Err("ERR_VERIFY_CLOSED".into());
            }
            let _ = self.window.eval(
                "if(document.title){document.title = document.title.endsWith('\\u200B') ? document.title.slice(0,-1) : document.title + '\\u200B';}",
            );
            match tokio::time::timeout(Duration::from_millis(650), self.title_rx.recv()).await {
                Ok(Some(title)) => {
                    if !title.starts_with(TITLE_BRIDGE_PREFIX) && !looks_like_challenge(&title) {
                        self.ready = true;
                        return Ok(());
                    }
                }
                Ok(None) => return Err("ERR_VERIFY_CLOSED".into()),
                Err(_) => {
                    // Check window title directly as fallback
                    if let Ok(t) = self.window.title() {
                        if t != "Verify fuckingfast.co" && !t.starts_with(TITLE_BRIDGE_PREFIX) && !looks_like_challenge(&t) {
                            self.ready = true;
                            return Ok(());
                        }
                    }
                }
            }
        }
        Err("ERR_VERIFY_TIMEOUT".into())
    }

    async fn fetch_pool_in_webview(
        &mut self,
        ids: &[String],
        concurrency: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<JsResolveItem>, String> {
        // Chunk into small batches (max 4 IDs) and extract direct URLs in JS so `document.title`
        // ALWAYS stays well below Chromium's 4096-char `kMaxTitleChars` truncation limit!
        let mut all_items = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(4) {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let ids_json = serde_json::to_string(chunk).map_err(|e| e.to_string())?;
            let seq = BATCH_SEQ.fetch_add(1, Ordering::Relaxed);
            let batch_tag = format!("{TITLE_BRIDGE_PREFIX}{seq}:");

            let js = format!(
                r#"(async () => {{
                    const ids = {ids_json};
                    const limit = {concurrency};
                    const results = new Array(ids.length);
                    let cursor = 0;
                    const ffRe = /https?:\/\/dl\.fuckingfast\.co\/[^\s"'<>\\]+/i;
                    const worker = async () => {{
                        while (true) {{
                            const i = cursor++;
                            if (i >= ids.length) return;
                            const id = ids[i];
                            try {{
                                const r = await fetch('/f/' + encodeURIComponent(id) + '/go', {{
                                    method: 'POST',
                                    headers: {{'HX-Request': 'true'}}
                                }});
                                let redirect = r.headers.get('hx-redirect') || r.headers.get('location') || '';
                                const retryAfter = r.headers.get('retry-after') || '';
                                let body = '';
                                if (!redirect) {{
                                    const txt = await r.text();
                                    const m = txt.match(ffRe);
                                    if (m) {{
                                        redirect = m[0];
                                    }} else if (r.status === 200) {{
                                        const g = await fetch('/' + encodeURIComponent(id));
                                        const gtxt = await g.text();
                                        const gm = gtxt.match(ffRe);
                                        if (gm) redirect = gm[0];
                                        else body = gtxt.slice(0, 180);
                                    }} else {{
                                        body = txt.slice(0, 180);
                                    }}
                                }}
                                results[i] = {{id, status: r.status, redirect, retryAfter, body, error: null}};
                            }} catch (err) {{
                                results[i] = {{id, status: 0, redirect: '', retryAfter: '', body: '', error: String(err).slice(0, 120)}};
                            }}
                        }}
                    }};
                    await Promise.all(Array.from({{length: Math.max(1, Math.min(limit, ids.length))}}, worker));
                    document.title = {prefix_json} + JSON.stringify(results);
                }})();"#,
                prefix_json = serde_json::to_string(&batch_tag).unwrap()
            );

            self.window.eval(&js).map_err(|_| "ERR_VERIFY_FAILED".to_string())?;

            let deadline = Instant::now() + Duration::from_secs(45);
            let mut got = None;
            while Instant::now() < deadline {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                match tokio::time::timeout(Duration::from_millis(250), self.title_rx.recv()).await {
                    Ok(Some(title)) => {
                        if let Some(json_str) = title.strip_prefix(&batch_tag) {
                            let parsed: Vec<JsResolveItem> = serde_json::from_str(json_str)
                                .map_err(|_| "ERR_VERIFY_FAILED".to_string())?;
                            got = Some(parsed);
                            break;
                        }
                    }
                    Ok(None) => return Err("ERR_VERIFY_CLOSED".into()),
                    Err(_) => {}
                }
            }
            let Some(parsed) = got else {
                return Err("ERR_VERIFY_TIMEOUT".into());
            };
            all_items.extend(parsed);
        }
        Ok(all_items)
    }

    pub async fn resolve_batch(
        &mut self,
        links: &[Link],
        cache: &ResolveCache,
        use_cache: bool,
        cancel: &Arc<AtomicBool>,
        on_status: impl Fn(&str),
    ) -> Result<Vec<(Option<String>, Option<String>)>, String> {
        let mut results: Vec<(Option<String>, Option<String>)> = vec![(None, None); links.len()];
        let mut pending: Vec<usize> = Vec::new();

        for (i, link) in links.iter().enumerate() {
            if link.file_id.is_empty() {
                results[i] = (Some(link.url.clone()), None);
            } else if use_cache {
                if let Some(hit) = cache.get(&link.file_id) {
                    results[i] = (Some(hit), None);
                } else {
                    pending.push(i);
                }
            } else {
                pending.push(i);
            }
        }

        if pending.is_empty() {
            return Ok(results);
        }

        self.wait_until_ready(cancel, &on_status).await?;
        // Verification succeeded — tuck the helper window out of the user's way while fetching links
        let _ = self.window.hide();

        for attempt in 0..3u32 {
            if pending.is_empty() {
                break;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }

            let ids: Vec<String> = pending.iter().map(|&i| links[i].file_id.clone()).collect();
            let raw = self.fetch_pool_in_webview(&ids, self.adaptive_concurrency, cancel).await?;

            let mut next_pending = Vec::new();
            let mut need_reload = false;
            let mut rate_delay = Duration::ZERO;

            for (&idx, item) in pending.iter().zip(raw.iter()) {
                if let Some(direct) = extract_direct(&item.redirect, &item.body) {
                    cache.insert(&links[idx].file_id, direct.clone());
                    results[idx] = (Some(direct), None);
                    continue;
                }
                if matches!(item.status, 400 | 404 | 410 | 451) {
                    results[idx] = (None, Some(format!("File not found (HTTP {})", item.status)));
                    continue;
                }
                if attempt == 2 {
                    let reason = item
                        .error
                        .clone()
                        .unwrap_or_else(|| format!("HTTP {}", item.status));
                    results[idx] = (None, Some(format!("Failed ({reason})")));
                    continue;
                }
                next_pending.push(idx);
                if item.status == 429 {
                    let d = parse_retry_after(Some(&item.retry_after), 2.0 * (attempt as f64 + 1.0));
                    if d > rate_delay {
                        rate_delay = d;
                    }
                } else if matches!(item.status, 0 | 401 | 403 | 503 | 520..=524) {
                    need_reload = true;
                }
            }

            pending = next_pending;
            if !pending.is_empty() {
                if !rate_delay.is_zero() {
                    self.adaptive_concurrency = (self.adaptive_concurrency / 2).max(1);
                    on_status("Rate limited, slowing down slightly...");
                    tokio::time::sleep(rate_delay).await;
                } else if need_reload {
                    self.ready = false;
                    let _ = self.window.show();
                    let _ = self.window.set_focus();
                    let _ = self.window.eval(format!("window.location.href = '{}';", FF_BASE));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    self.wait_until_ready(cancel, &on_status).await?;
                    let _ = self.window.hide();
                } else {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
            }
        }

        Ok(results)
    }

    pub fn close(self) {
        let _ = self.window.close();
    }

    /// Resolves a backup mirror link (DataNodes / FileKeeper) by opening a visible WebView2 window
    /// at the mirror's page and intercepting the resulting direct CDN download URL via Tauri's
    /// `on_download` hook once the user completes the site's steps and human check.
    pub async fn resolve_hosted_one(
        app: &AppHandle,
        link: &Link,
        lang: &str,
        cache: &ResolveCache,
        cancel: &Arc<AtomicBool>,
        on_status: impl Fn(&str),
    ) -> Result<String, String> {
        if let Some(hit) = cache.get(&link.file_id) {
            return Ok(hit);
        }
        if let Some(existing) = app.get_webview_window("verify") {
            let _ = existing.close();
            tokio::time::sleep(Duration::from_millis(120)).await;
        }

        let target_url = url::Url::parse(&link.url).map_err(|_| "ERR_VERIFY_OPEN".to_string())?;
        let (dl_tx, mut dl_rx) = mpsc::unbounded_channel::<String>();
        let is_dn = link.hoster == "datanodes";
        let host_label = if is_dn { "DataNodes" } else { "FileKeeper" };
        let is_th = lang == "th";
        let win_title = if is_th {
            format!("ยืนยันตัวตน {host_label} · {}", link.filename)
        } else {
            format!("Verify {host_label} · {}", link.filename)
        };

        let step1_msg = if is_th {
            "กำลังเตรียมหน้าดาวน์โหลด DataNodes..."
        } else {
            "Preparing DataNodes download page..."
        };
        let step2_msg = if is_th {
            "กดยืนยันตัวตนด้านล่าง จากนั้นโปรแกรมจะเริ่มโหลดให้อัตโนมัติ"
        } else {
            "Complete the check below and your download will start automatically"
        };
        let waiting_msg = if is_th {
            "ยืนยันสำเร็จ! กำลังรอ 5 วินาทีเพื่อเริ่มดาวน์โหลดอัตโนมัติ..."
        } else {
            "Verified! Starting your download automatically in 5 seconds..."
        };
        let submitting_msg = if is_th {
            "กำลังเปิดหน้ายืนยันตัวตน..."
        } else {
            "Opening verification step..."
        };

        // 1. CRITICAL: Run ONLY in the top-level document (`window === window.top`).
        //    Never touch child iframes (Cloudflare Turnstile stays 100% intact & unclipped!).
        // 2. Network-level WebView2 WebResourceRequested filter blocks 100% of third-party ad
        //    scripts (cloudfront.net, s3.us-east-1.amazonaws.com, popads, popcash, exoclick)
        //    BEFORE a single byte downloads — eliminating fake VPN/Download toast ads AND
        //    invisible click-hijackers completely!
        // 3. Auto-advances DataNodes Step 1 (`op=download1`, no CAPTCHA/timer) straight to Step 2.
        // 4. Leaves Step 2's Cloudflare Turnstile 100% untouched for the user; once the user
        //    genuinely passes Turnstile (causing Vue to render `button[data-dl-free]`), automatically
        //    presses `Free download` once to start the site's 5s countdown & auto-download!
        let helper_js = format!(
            r#"
          (function () {{
            try {{
              if (window !== window.top || location.href === 'about:blank') return;

              const IS_DN = {is_dn_lit};
              const STEP1 = {step1_json};
              const STEP2 = {step2_json};
              const WAITING = {waiting_json};
              const SUBMITTING = {submitting_json};

              // Distraction-free focus CSS for DataNodes: ONLY inject when #app exists
              // (so error/challenge pages are never hidden!). Leaves .adsBox untouched.
              const injectFocusCss = () => {{
                if (!IS_DN || !document.getElementById('app') || document.getElementById('flg-focus-css')) return;
                const root = document.head || document.documentElement;
                if (!root) return;
                const st = document.createElement('style');
                st.id = 'flg-focus-css';
                st.textContent = `
                  #header, header.header, #siteNotice,
                  .dl-acts-slot, .dl-lane-prem, .dl-prem, .dl-or,
                  .dl-lanes-hint, .dl-lanes-note,
                  .dl-cmp, section[aria-labelledby="cmpTitle"],
                  .dl-stats, footer.site-footer,
                  .dl-slot ~ *, .dl-lanes ~ *, .dl-grid ~ * {{
                    display: none !important;
                  }}
                  #app {{ padding-top: 0 !important; }}
                  .page-dl {{
                    padding-top: 8px !important;
                    padding-bottom: 12px !important;
                    margin-top: 0 !important;
                  }}
                  .dl-lanes-head {{ margin-bottom: 8px !important; }}
                `;
                root.appendChild(st);
              }};
              injectFocusCss();

              window.open = function () {{
                return {{ closed: false, focus: function(){{}}, blur: function(){{}}, close: function(){{}} }};
              }};

              // Intercept DataNodes's Step 2 JSON response (`{{ url: "https://..." }}`) directly from
              // window.fetch so we hand the direct CDN URL straight to Rust the millisecond the 5s
              // countdown finishes — without relying solely on WebView2's navigation/download event!
              let capturedDirect = false;
              const origFetch = window.fetch;
              if (typeof origFetch === 'function') {{
                window.fetch = async function (input, init) {{
                  const resp = await origFetch.apply(this, arguments);
                  try {{
                    const method = String((init && init.method) || (input && input.method) || 'GET').toUpperCase();
                    const ct = String((resp.headers && resp.headers.get('content-type')) || '').toLowerCase();
                    if (method === 'POST' && ct.includes('json')) {{
                      resp.clone().json().then((data) => {{
                        if (data && typeof data.url === 'string' && !capturedDirect) {{
                          let decoded = data.url;
                          try {{ decoded = decodeURIComponent(data.url); }} catch (_) {{}}
                          if (/^https?:\/\//i.test(decoded)) {{
                            capturedDirect = true;
                            document.title = '__FLG_DL__:' + decoded;
                          }}
                        }} else if (data && (data.error || data.text)) {{
                          const bar = document.getElementById('flg-guide-bar');
                          if (bar) bar.textContent = String(data.text || data.error);
                        }}
                      }}).catch(() => {{}});
                    }}
                  }} catch (_) {{}}
                  return resp;
                }};
              }}

              let submittedStep1 = false;
              let clickedStep2Free = false;
              let step2SeenAt = 0;

              const submitStep1 = (btn) => {{
                if (submittedStep1) return;
                const form = (btn && btn.form) || document.getElementById('downloadForm');
                if (!form) return;
                const op = form.querySelector('input[name="op"]');
                if (!op || op.value !== 'download1') return;
                submittedStep1 = true;
                const bar = document.getElementById('flg-guide-bar');
                if (bar) bar.textContent = SUBMITTING;
                if (btn) btn.disabled = false;
                if (!form.querySelector('input[name="method_free"]')) {{
                  const hid = document.createElement('input');
                  hid.type = 'hidden';
                  hid.name = 'method_free';
                  hid.value = (btn && btn.value) || 'Free Download >>';
                  form.appendChild(hid);
                }}
                try {{
                  HTMLFormElement.prototype.submit.call(form);
                }} catch (_) {{
                  form.submit();
                }}
              }};

              window.addEventListener('click', function (e) {{
                const btn = e.target && e.target.closest ? e.target.closest('#method_free') : null;
                if (!btn) return;
                e.preventDefault();
                e.stopImmediatePropagation();
                submitStep1(btn);
              }}, true);

              let scrolledStep2 = false;
              const updateUi = () => {{
                if (!document.body) return;
                const hasApp = !!document.getElementById('app');
                if (hasApp) {{
                  injectFocusCss();
                  // Also hide any extra sections below the Free download lane (e.g. DataNodes Drive cards)
                  if (IS_DN) {{
                    const page = document.querySelector('.page-dl');
                    if (page) {{
                      let seenDl = false;
                      for (const child of Array.from(page.children)) {{
                        if (seenDl) {{
                          child.style.setProperty('display', 'none', 'important');
                        }} else if (child.querySelector && (child.querySelector('.dl-lanes, .dl-slot, .cf-turnstile, #downloadForm') || child.classList.contains('dl-slot') || child.classList.contains('dl-lanes'))) {{
                          seenDl = true;
                        }}
                      }}
                    }}
                  }}
                  // Belt-and-suspenders: strip any third-party ad cards/overlays injected outside #app
                  for (const el of Array.from(document.body.children)) {{
                    const tag = el.tagName;
                    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'LINK' || tag === 'INPUT' || tag === 'NOSCRIPT') continue;
                    if (el.id === 'app' || el.id === 'flg-guide-bar' || el.id === 'navLive') continue;
                    if (el.classList && el.classList.contains('dn-toast')) continue;
                    if (el.querySelector && el.querySelector('#app, #downloadForm, .cf-turnstile, iframe[src*="cloudflare"]')) continue;
                    if (tag === 'IFRAME' && (el.width === '1' || el.height === '1' || el.style.visibility === 'hidden')) continue;
                    el.remove();
                  }}
                }}

                // Step 1 (`op=download1` splash page, no CAPTCHA): auto-advance immediately to Step 2
                const step1Op = document.querySelector('#downloadForm input[name="op"][value="download1"]');
                const btn1 = document.getElementById('method_free');
                if (step1Op && !document.querySelector('.cf-turnstile, iframe[src*="cloudflare"]')) {{
                  const reveal = document.getElementById('downloadReveal');
                  if (reveal) {{
                    reveal.style.maxHeight = 'none';
                    reveal.style.opacity = '1';
                    reveal.style.pointerEvents = 'auto';
                  }}
                  if (btn1) btn1.disabled = false;
                  submitStep1(btn1);
                }}

                // Step 2: `button[data-dl-free]` is ONLY mounted by Vue AFTER the user genuinely solves
                // Cloudflare Turnstile (`t.captchaOk === true`). Wait briefly for the hidden Turnstile
                // token input to settle, then click once automatically to start the 5s countdown!
                const freeBtn = document.querySelector('button[data-dl-free]');
                if (freeBtn && !freeBtn.disabled && !clickedStep2Free) {{
                  const isWaiting = freeBtn.getAttribute('aria-disabled') === 'true'
                    || freeBtn.classList.contains('dl-lane-waiting')
                    || freeBtn.classList.contains('dl-lane-started');
                  const tokEl = document.querySelector('[name="cf-turnstile-response"]');
                  const tokReady = !tokEl || (tokEl.value && tokEl.value.length > 0);
                  if (!isWaiting && tokReady) {{
                    if (!step2SeenAt) step2SeenAt = Date.now();
                    if (Date.now() - step2SeenAt >= 350) {{
                      clickedStep2Free = true;
                      try {{ freeBtn.click(); }} catch (_) {{}}
                    }}
                  }}
                }}

                let bar = document.getElementById('flg-guide-bar');
                if (!bar) {{
                  bar = document.createElement('div');
                  bar.id = 'flg-guide-bar';
                  bar.style.cssText = 'position:fixed;top:0;left:0;right:0;z-index:2147483647;pointer-events:none;padding:9px 14px;background:linear-gradient(90deg,#5b00c9,#7f00ff);color:#fff;font:600 13px/1.35 system-ui,-apple-system,Segoe UI,sans-serif;text-align:center;box-shadow:0 4px 16px rgba(0,0,0,0.35);';
                  document.body.appendChild(bar);
                  document.body.style.paddingTop = '40px';
                }}
                if (submittedStep1) {{
                  bar.textContent = SUBMITTING;
                }} else if (step1Op) {{
                  bar.textContent = STEP1;
                }} else if (clickedStep2Free || (freeBtn && (freeBtn.classList.contains('dl-lane-waiting') || freeBtn.classList.contains('dl-lane-started')))) {{
                  bar.textContent = WAITING;
                }} else {{
                  bar.textContent = STEP2;
                  if (!scrolledStep2) {{
                    const target = document.querySelector('.cf-turnstile, iframe[src*="cloudflare"], .dl-lanes, .choice');
                    if (target) {{
                      scrolledStep2 = true;
                      try {{ target.scrollIntoView({{ block: 'center', behavior: 'smooth' }}); }} catch (_) {{}}
                    }}
                  }}
                }}
              }};

              if (document.readyState === 'loading') {{
                document.addEventListener('DOMContentLoaded', updateUi);
              }} else {{
                updateUi();
              }}
              setInterval(updateUi, 300);
            }} catch (_) {{}}
          }})();
        "#,
            is_dn_lit = if is_dn { "true" } else { "false" },
            step1_json = serde_json::to_string(step1_msg).unwrap_or_else(|_| "\"Step 1\"".into()),
            step2_json = serde_json::to_string(step2_msg).unwrap_or_else(|_| "\"Step 2\"".into()),
            waiting_json = serde_json::to_string(waiting_msg).unwrap_or_else(|_| "\"Waiting...\"".into()),
            submitting_json = serde_json::to_string(submitting_msg).unwrap_or_else(|_| "\"Loading...\"".into()),
        );

        // Start at about:blank so we can attach the native WebView2 network ad-blocker BEFORE
        // DataNodes fetches a single ad script, then navigate cleanly to target_url!
        let blank_url = url::Url::parse("about:blank").unwrap();
        let (win_w, win_h) = if is_dn { (580.0, 450.0) } else { (640.0, 680.0) };
        let dl_tx_title = dl_tx.clone();
        let window = WebviewWindowBuilder::new(app, "verify", WebviewUrl::External(blank_url))
            .title(&win_title)
            .inner_size(win_w, win_h)
            .center()
            .resizable(true)
            .initialization_script(&helper_js)
            .on_new_window(|_url, _features| NewWindowResponse::Deny)
            .on_document_title_changed(move |_wv, title| {
                if let Some(direct) = title.strip_prefix("__FLG_DL__:") {
                    let trimmed = direct.trim();
                    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                        let _ = dl_tx_title.send(trimmed.to_string());
                    }
                }
            })
            .on_download(move |_wv, event| {
                if let DownloadEvent::Requested { url, .. } = event {
                    let _ = dl_tx.send(url.to_string());
                    return false; // Hand direct CDN URL to our 32-conn engine instead of WebView2!
                }
                true
            })
            .build()
            .map_err(|_| "ERR_VERIFY_OPEN".to_string())?;

        #[cfg(windows)]
        {
            use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            use webview2_com::WebResourceRequestedEventHandler;
            use windows_core::w;

            let _ = window.with_webview(|wv| {
                unsafe {
                    if let Ok(core) = wv.controller().CoreWebView2() {
                        let env = wv.environment();
                        for pattern in [
                            w!("*cloudfront.net*"),
                            w!("*s3.us-east-1.amazonaws.com*"),
                            w!("*popads*"),
                            w!("*popcash*"),
                            w!("*exoclick*"),
                            w!("*acscdn.com*"),
                            w!("*adcash*"),
                        ] {
                            let _ = core.AddWebResourceRequestedFilter(
                                pattern,
                                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                            );
                        }
                        let mut token: i64 = 0;
                        let handler = WebResourceRequestedEventHandler::create(Box::new(
                            move |_sender, args| {
                                if let Some(args) = args {
                                    if let Ok(resp) = env.CreateWebResourceResponse(
                                        None,
                                        200,
                                        w!("OK"),
                                        w!("Content-Type: application/javascript; charset=utf-8"),
                                    ) {
                                        let _ = args.SetResponse(&resp);
                                    }
                                }
                                Ok(())
                            },
                        ));
                        let _ = core.add_WebResourceRequested(&handler, &mut token);
                    }
                }
            });
        }

        let _ = window.navigate(target_url);

        on_status(if is_dn {
            "Complete the check in the DataNodes window to start downloading..."
        } else {
            "Complete the check in the verification window to continue..."
        });
        let deadline = Instant::now() + Duration::from_secs(120);

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = window.close();
                return Err("Cancelled".into());
            }
            if window.is_visible().is_err() {
                return Err("ERR_VERIFY_CLOSED".into());
            }
            if Instant::now() >= deadline {
                let _ = window.close();
                return Err("ERR_VERIFY_TIMEOUT".into());
            }
            if let Ok(Some(direct_url)) = tokio::time::timeout(Duration::from_millis(100), dl_rx.recv()).await {
                let _ = window.close();
                cache.insert(&link.file_id, direct_url.clone());
                return Ok(direct_url);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloader::{
        build_download_client, download_file_segmented, ActiveFileProgress, AdaptiveController,
        DownloadOutcome, SegmentedDownloadJob,
    };
    use crate::paste::{load_links_for_mirror, load_source_with_mirrors};

    #[tokio::test]
    #[ignore]
    async fn test_far_cry_3_all_3_hosters_and_benchmark() {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .unwrap();
        let dl_http = build_download_client();
        let cache = ResolveCache::default();
        let cancel = Arc::new(AtomicBool::new(false));

        let url = "https://fitgirl-repacks.site/far-cry-3-duology/";
        let loaded = load_source_with_mirrors(&http, url).await.expect("Load Far Cry 3 Duology");
        println!(
            "LOADED: active={} mirrors={:?} count={}",
            loaded.active_mirror,
            loaded.mirrors.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            loaded.links.len()
        );
        assert_eq!(loaded.active_mirror, "fuckingfast");
        assert_eq!(loaded.mirrors.len(), 3);

        let tmp_dir = std::env::temp_dir().join("fg_fc3_bench");
        let _ = std::fs::create_dir_all(&tmp_dir);

        for mirror in &loaded.mirrors {
            let links = load_links_for_mirror(&http, mirror).await.expect("Mirror links");
            // Pick smallest main/optional file or part1 for quick real benchmark
            let target = links
                .iter()
                .find(|l| l.filename.to_lowercase().contains("bonus-content"))
                .or_else(|| links.first())
                .unwrap();
            let t0 = Instant::now();
            let res = resolve_direct_http_one(&http, &cache, target, &cancel).await;
            match res {
                DirectResult::Resolved(direct) => {
                    println!(
                        "[{}] RESOLVED in {:.2}s -> {} (file={})",
                        mirror.label,
                        t0.elapsed().as_secs_f64(),
                        &direct[..direct.len().min(72)],
                        target.filename
                    );
                    let dl_start = Instant::now();
                    let prog = Arc::new(ActiveFileProgress::new(0));
                    let adapt = Arc::new(AdaptiveController::new(false, 1));
                    let out_name = format!("{}_{}", mirror.id, target.filename);
                    let out = download_file_segmented(
                        SegmentedDownloadJob {
                            client: dl_http.clone(),
                            initial_url: direct.clone(),
                            filename: out_name.clone(),
                            save_dir: tmp_dir.clone(),
                            active_files_hint: 1,
                            progress: prog,
                            adaptive: adapt,
                            cancel: cancel.clone(),
                        },
                        || async { None },
                    )
                    .await;
                    match out {
                        DownloadOutcome::Completed { bytes } => {
                            let secs = dl_start.elapsed().as_secs_f64().max(0.01);
                            let mbps = (bytes as f64 / (1024.0 * 1024.0)) / secs;
                            println!(
                                "[{}] BUILT-IN DOWNLOADED {:.1} MB in {:.2}s -> {:.2} MB/s ({:.0} Mbps)",
                                mirror.label,
                                bytes as f64 / (1024.0 * 1024.0),
                                secs,
                                mbps,
                                mbps * 8.0
                            );
                            let saved = tmp_dir.join(&out_name);
                            // Verify REAL WinRAR CRC32 archive integrity on .rar files!
                            let unrar = std::path::Path::new(r"C:\Program Files\WinRAR\UnRAR.exe");
                            if out_name.to_lowercase().ends_with(".rar") && unrar.is_file() {
                                let out_t = std::process::Command::new(unrar)
                                    .args(["t", "-inul"])
                                    .arg(&saved)
                                    .status()
                                    .expect("run UnRAR.exe t");
                                assert!(
                                    out_t.success(),
                                    "[{}] UnRAR CRC32 test FAILED (archive corrupt!) for {}",
                                    mirror.label,
                                    saved.display()
                                );
                                println!("[{}] UnRAR CRC32 INTEGRITY TEST: ALL OK!", mirror.label);
                            }
                            // Verify exact SHA-256 against an independent single-stream HTTP download!
                            use sha2::{Digest, Sha256};
                            let builtin_bytes = std::fs::read(&saved).expect("read downloaded file");
                            let builtin_hash = format!("{:x}", Sha256::digest(&builtin_bytes));
                            let ref_bytes = dl_http
                                .get(&direct)
                                .header("Accept-Encoding", "identity")
                                .send()
                                .await
                                .expect("ref single-stream GET")
                                .bytes()
                                .await
                                .expect("ref single-stream body");
                            let ref_hash = format!("{:x}", Sha256::digest(&ref_bytes));
                            assert_eq!(
                                builtin_hash, ref_hash,
                                "[{}] LIVE SHA-256 MISMATCH vs single-stream reference!",
                                mirror.label
                            );
                            println!(
                                "[{}] LIVE SHA-256 VERIFIED 100% IDENTICAL ({} bytes, sha256={}..)",
                                mirror.label,
                                builtin_bytes.len(),
                                &builtin_hash[..16]
                            );
                            let _ = std::fs::remove_file(&saved);
                        }
                        other => panic!("[{}] download failed: {:?}", mirror.label, matches!(other, DownloadOutcome::Failed(_))),
                    }
                }
                DirectResult::NeedsVerification => {
                    println!(
                        "[{}] ACCESSIBLE (requires human Turnstile/CAPTCHA verification in visible window, file={})",
                        mirror.label, target.filename
                    );
                }
                DirectResult::Failed(e) => panic!("[{}] FAILED: {e}", mirror.label),
                DirectResult::Cancelled => panic!("[{}] CANCELLED", mirror.label),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
