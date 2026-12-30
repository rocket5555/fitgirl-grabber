use crate::paste::{Link, FF_BASE};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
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
}

pub enum DirectResult {
    Resolved(String),
    Failed(String),
    NeedsVerification,
    Cancelled,
}

pub async fn resolve_direct_http_one(
    client: &reqwest::Client,
    cache: &ResolveCache,
    link: &Link,
    cancel: &AtomicBool,
) -> DirectResult {
    if link.file_id.is_empty() {
        return DirectResult::Resolved(link.url.clone());
    }
    if cancel.load(Ordering::Relaxed) {
        return DirectResult::Cancelled;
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
        let ids_json = serde_json::to_string(ids).map_err(|e| e.to_string())?;
        let seq = BATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let batch_tag = format!("{TITLE_BRIDGE_PREFIX}{seq}:");

        let js = format!(
            r#"(async () => {{
                const ids = {ids_json};
                const limit = {concurrency};
                const results = new Array(ids.length);
                let cursor = 0;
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
                            const redirect = r.headers.get('hx-redirect') || r.headers.get('location') || '';
                            const retryAfter = r.headers.get('retry-after') || '';
                            let body = '';
                            if (!redirect && r.status === 200) {{
                                const g = await fetch('/' + encodeURIComponent(id));
                                body = (await g.text()).slice(0, 15000);
                            }}
                            results[i] = {{id, status: r.status, redirect, retryAfter, body, error: null}};
                        }} catch (err) {{
                            results[i] = {{id, status: 0, redirect: '', retryAfter: '', body: '', error: String(err)}};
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
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match tokio::time::timeout(Duration::from_millis(500), self.title_rx.recv()).await {
                Ok(Some(title)) => {
                    if let Some(json_str) = title.strip_prefix(&batch_tag) {
                        let parsed: Vec<JsResolveItem> = serde_json::from_str(json_str)
                            .map_err(|_| "ERR_VERIFY_FAILED".to_string())?;
                        return Ok(parsed);
                    }
                }
                Ok(None) => return Err("ERR_VERIFY_CLOSED".into()),
                Err(_) => {}
            }
        }
        Err("ERR_VERIFY_TIMEOUT".into())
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
                    let _ = self.window.eval(format!("window.location.href = '{}';", FF_BASE));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    self.wait_until_ready(cancel, &on_status).await?;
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
}
