use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::Deserialize;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CACHE_TTL: Duration = Duration::from_secs(300);

type DohCacheMap = Mutex<HashMap<String, (Vec<IpAddr>, Instant)>>;

#[derive(Debug, Deserialize)]
struct DohResponse {
    #[serde(rename = "Answer", default)]
    answer: Vec<DohAnswer>,
}

#[derive(Debug, Deserialize)]
struct DohAnswer {
    #[serde(rename = "type", default)]
    rr_type: u16,
    #[serde(default)]
    data: String,
}

/// Built-in DNS-over-HTTPS (DoH) resolver using Cloudflare `1.1.1.1` (with Google `8.8.8.8` fallback)
/// over direct IP endpoints so ISP DNS blocks (e.g. AIS / True / 3BB in Thailand) cannot intercept lookups.
/// Localhost and raw IP addresses bypass DoH with zero overhead.
pub struct DohDnsResolver {
    enabled: Arc<AtomicBool>,
    doh_client: reqwest::Client,
}

impl DohDnsResolver {
    pub fn new(enabled: Arc<AtomicBool>) -> Self {
        let doh_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(4))
            .user_agent("FitgirlGrabber/1.1")
            .build()
            .expect("DoH HTTP client build");
        Self {
            enabled,
            doh_client,
        }
    }

    fn is_local_or_ip(host: &str) -> bool {
        let h = host.trim().to_lowercase();
        h == "localhost"
            || h.ends_with(".local")
            || h.ends_with(".localhost")
            || h.parse::<IpAddr>().is_ok()
    }

    fn is_sinkhole_ip(ip: &IpAddr) -> bool {
        ip.is_unspecified() || ip.is_loopback()
    }

    async fn query_doh_endpoint(client: &reqwest::Client, endpoint: &str, host: &str) -> Option<Vec<IpAddr>> {
        let url = format!("{endpoint}?name={host}&type=A");
        let resp = client
            .get(&url)
            .header("Accept", "application/dns-json")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let parsed: DohResponse = resp.json().await.ok()?;
        let ips: Vec<IpAddr> = parsed
            .answer
            .into_iter()
            .filter(|a| a.rr_type == 1)
            .filter_map(|a| a.data.trim().parse::<IpAddr>().ok())
            .filter(|ip| !Self::is_sinkhole_ip(ip))
            .collect();
        if ips.is_empty() { None } else { Some(ips) }
    }

    #[cfg(test)]
    pub async fn resolve_via_doh(&self, host: &str) -> Option<Vec<IpAddr>> {
        query_doh_cached(&self.doh_client, host).await
    }

    async fn resolve_system(host: &str) -> Result<Vec<IpAddr>, Box<dyn std::error::Error + Send + Sync>> {
        let addrs = tokio::net::lookup_host((host, 0)).await?;
        let ips: Vec<IpAddr> = addrs.map(|s| s.ip()).collect();
        if ips.is_empty() {
            return Err(format!("DNS returned no addresses for {host}").into());
        }
        Ok(ips)
    }
}

impl Resolve for DohDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let enabled = self.enabled.load(Ordering::Relaxed);
        let doh_client = self.doh_client.clone();

        Box::pin(async move {
            if Self::is_local_or_ip(&host) {
                let ips = Self::resolve_system(&host).await?;
                let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
                return Ok(addrs);
            }

            if enabled {
                if let Some(ips) = query_doh_cached(&doh_client, &host).await {
                    let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
                    return Ok(addrs);
                }
            }

            // System DNS fallback; if system returns a sinkhole IP (ISP block), retry via DoH automatically!
            match Self::resolve_system(&host).await {
                Ok(ips) => {
                    if ips.iter().all(Self::is_sinkhole_ip) {
                        if let Some(doh_ips) = query_doh_cached(&doh_client, &host).await {
                            let addrs: Addrs = Box::new(doh_ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
                            return Ok(addrs);
                        }
                    }
                    let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
                    Ok(addrs)
                }
                Err(e) => {
                    if let Some(doh_ips) = query_doh_cached(&doh_client, &host).await {
                        let addrs: Addrs = Box::new(doh_ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
                        return Ok(addrs);
                    }
                    Err(e)
                }
            }
        })
    }
}

async fn query_doh_cached(client: &reqwest::Client, host: &str) -> Option<Vec<IpAddr>> {
    static GLOBAL_CACHE: std::sync::OnceLock<DohCacheMap> = std::sync::OnceLock::new();
    let cache = GLOBAL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = host.to_lowercase();

    if let Ok(map) = cache.lock() {
        if let Some((ips, ts)) = map.get(&key) {
            if ts.elapsed() < CACHE_TTL {
                return Some(ips.clone());
            }
        }
    }

    let ips = match DohDnsResolver::query_doh_endpoint(client, "https://1.1.1.1/dns-query", &key).await {
        Some(v) => v,
        None => DohDnsResolver::query_doh_endpoint(client, "https://8.8.8.8/resolve", &key).await?,
    };

    if let Ok(mut map) = cache.lock() {
        if map.len() > 256 {
            map.retain(|_, (_, ts)| ts.elapsed() < CACHE_TTL);
        }
        map.insert(key, (ips.clone(), Instant::now()));
    }
    Some(ips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_doh_resolves_fitgirl_and_caches() {
        let enabled = Arc::new(AtomicBool::new(true));
        let resolver = DohDnsResolver::new(enabled);
        let ips = resolver
            .resolve_via_doh("fitgirl-repacks.site")
            .await
            .expect("DoH should resolve fitgirl-repacks.site via 1.1.1.1 / 8.8.8.8");
        assert!(!ips.is_empty());
        assert!(ips.iter().all(|ip| !DohDnsResolver::is_sinkhole_ip(ip)));

        // Second lookup hits in-memory cache immediately
        let ips2 = resolver.resolve_via_doh("fitgirl-repacks.site").await.unwrap();
        assert_eq!(ips, ips2);
    }
}
