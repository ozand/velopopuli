//! One provider at a time for a given query. Keep throttling shared across rides.
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};

use super::{now_ms, Store, FORMAT, WAY_TAGS};

const DEFAULTS: &str = "https://overpass.private.coffee/api/interpreter,https://maps.vk.com/osm/tools/overpass/api/interpreter";
static RETRY_AT: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);

const SOURCE_KEY: &str = "overpass-source";

// Overpass POSTs disclose sampled locations. A 307 from a private proxy must
// never replay the body to a third party. Other services keep their own policy.
pub(super) fn http() -> Result<&'static Client, String> {
    static HTTP: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
        Client::builder()
            .user_agent(concat!("VeloPopuli/", env!("CARGO_PKG_VERSION"), " (open-source indoor cycling app)"))
            .connect_timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
    });
    HTTP.as_ref().map_err(|_| "Could not initialise the Overpass client.".to_owned())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    direct: bool,
    proxy_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    source: Source,
    managed: bool,
    has_default: bool,
}

fn default_proxy() -> Option<String> {
    std::env::var_os("VP_OVERPASS_PROXY_URL").map(|s| s.to_str().unwrap_or_default().to_owned()).or_else(|| option_env!("VP_OVERPASS_PROXY_URL").map(str::to_owned))
}

impl Source {
    fn load(store: &Store, has_default: bool) -> Result<Self, String> {
        Ok(store.read(SOURCE_KEY)?.unwrap_or(Self { direct: !has_default, proxy_url: String::new() }))
    }

    fn providers(&self, default: Option<&str>) -> Result<Providers, String> {
        if self.direct {
            return Ok(Providers::new(DEFAULTS));
        }
        let url = if self.proxy_url.is_empty() { default.unwrap_or_default() } else { &self.proxy_url };
        let invalid = "Enter one HTTPS interpreter URL or a local HTTP URL, without credentials, query parameters or a fragment.";
        if url.contains([',', '?']) || url.chars().any(char::is_whitespace) {
            return Err(invalid.into());
        }
        let providers = Providers::new(url);
        if providers.0.len() != 1 {
            return Err(invalid.into());
        }
        Ok(providers)
    }
}

pub fn source_view(store: &Store) -> Result<SourceView, String> {
    let has_default = default_proxy().is_some();
    let managed = std::env::var_os("VP_OVERPASS_ENDPOINTS").is_some();
    Ok(SourceView { source: Source::load(store, has_default)?, managed, has_default })
}

pub fn save_source(store: &Store, mut source: Source) -> Result<(), String> {
    if std::env::var_os("VP_OVERPASS_ENDPOINTS").is_some() {
        return Err("The Overpass source is managed by VP_OVERPASS_ENDPOINTS.".into());
    }
    // The URL field is hidden in direct mode. Keep only the previously
    // validated URL, never an unfinished edit that could include credentials.
    source.proxy_url = if source.direct { store.get::<Source>(SOURCE_KEY).map(|s| s.proxy_url).unwrap_or_default() } else { source.proxy_url.trim().to_owned() };
    source.providers(default_proxy().as_deref())?;
    store.set(SOURCE_KEY, &source)
}

pub(super) struct Providers(Vec<String>);

impl Providers {
    pub(super) fn configured(store: &Store) -> Result<Self, String> {
        let admin = std::env::var_os("VP_OVERPASS_ENDPOINTS");
        Self::select(store, admin.as_deref().map(|s| s.to_str().unwrap_or_default()), default_proxy().as_deref())
    }

    fn select(store: &Store, admin: Option<&str>, default: Option<&str>) -> Result<Self, String> {
        if let Some(list) = admin {
            return Ok(Self::new(list));
        }
        Source::load(store, default.is_some())?.providers(default)
    }

    fn new(list: &str) -> Self {
        let mut endpoints = Vec::new();
        for url in list.split(',').filter_map(|s| Url::parse(s.trim()).ok()) {
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            if !(url.scheme() == "https" || (url.scheme() == "http" && local)) || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
                continue;
            }
            if !endpoints.iter().any(|e| e == url.as_str()) {
                endpoints.push(url.to_string());
            }
        }
        Self(endpoints)
    }

    pub(super) async fn request<T>(&mut self, http: &Client, query: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<(T, String), String> {
        // Ride queries grant the server 25 seconds. Allow transfer time
        // without consuming the entire 45-second failover budget.
        self.request_with_limit(http, query, Duration::from_secs(28), parse).await
    }

    async fn request_with_limit<T>(&mut self, http: &Client, query: &str, limit: Duration, parse: impl Fn(&str) -> Result<T, String>) -> Result<(T, String), String> {
        if self.0.is_empty() {
            return Err("No valid Overpass endpoint configured.".into());
        }
        let mut error = "The OpenStreetMap servers are busy. Try again later.".to_owned();
        for (i, endpoint) in self.0.iter().enumerate() {
            // A dispatcher socket error means the query never ran. Another backend
            // of the same service may be healthy. Never repeat a busy or slow query.
            let mut retried = false;
            loop {
                let log = |result: &str| crate::diag::event("map", format!("Overpass provider {}: {result}", i + 1));
                if RETRY_AT.lock().unwrap().get(endpoint).is_some_and(|&until| now_ms() < until) {
                    log("cooldown");
                    break;
                }
                let request = http.post(endpoint).form(&[("data", query)]);
                let request = if i + 1 < self.0.len() { request.timeout(limit) } else { request };
                let response = match request.send().await {
                    Ok(response) => response,
                    Err(e) => {
                        log(if e.is_timeout() {
                            "timeout"
                        } else if e.is_connect() {
                            "connection failed"
                        } else {
                            "transport error"
                        });
                        break;
                    }
                };
                let status = response.status();
                if status != StatusCode::OK {
                    log(&format!("HTTP {}", status.as_u16()));
                    if matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::GATEWAY_TIMEOUT | StatusCode::SERVICE_UNAVAILABLE) {
                        let after = response.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok());
                        RETRY_AT.lock().unwrap().insert(endpoint.clone(), retry_at(after, now_ms()));
                    } else if status == StatusCode::BAD_REQUEST {
                        return Err(format!("OpenStreetMap rejected the request ({status})."));
                    }
                    break;
                }
                let Ok(body) = response.text().await else {
                    log("incomplete body");
                    break;
                };
                if body.trim_start().starts_with('<') && body.contains("runtime error: open64: 2") && body.contains("Unix_Socket") {
                    log("dispatcher unavailable");
                    if retried {
                        break;
                    }
                    retried = true;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                match parse(&body) {
                    Ok(data) => {
                        // Stick to the first successful provider for subsequent stretches.
                        log("success");
                        self.0.rotate_left(i);
                        return Ok((data, body));
                    }
                    Err(reason) => {
                        log(if body.trim_start().starts_with('<') {
                            "unexpected HTML"
                        } else if body.contains("\"remark\"") {
                            "runtime error"
                        } else {
                            "invalid response"
                        });
                        error = reason;
                        break;
                    }
                }
            }
        }
        Err(error)
    }
}

fn retry_at(value: Option<&str>, now: u64) -> u64 {
    let value = value.unwrap_or_default().trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return now.saturating_add(seconds.saturating_mul(1000));
    }
    if let Ok(date) = chrono::DateTime::parse_from_rfc2822(value) {
        return date.timestamp_millis().max(0) as u64;
    }
    now.saturating_add(60_000)
}

/// Waymarked routes use the same policy as ride preparation.
pub async fn overpass_first<T>(store: &Store, query: &str, wait: Duration, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    let mut providers = Providers::configured(store)?;
    let request = providers.request_with_limit(http()?, query, Duration::from_secs(12), |body| {
        // Waymarked route parsers do not check for Overpass runtime errors.
        #[derive(Deserialize)]
        struct Status {
            remark: Option<String>,
        }
        let reply: Status = serde_json::from_str(body).map_err(|_| "Invalid OpenStreetMap reply.")?;
        if reply.remark.is_some_and(|s| !s.trim().is_empty()) {
            return Err("OpenStreetMap could not complete the query.".into());
        }
        parse(body)
    });
    let (data, _) = tokio::time::timeout(wait, request).await.map_err(|_| "No OpenStreetMap server answered in time. Try again in a minute.")??;
    Ok(data)
}

// Direct-mapped slots avoid a mutable index. A collision replaces an entry and can
// only cause a miss because readers check the entire query and both schema versions.
const SLOTS: u64 = 32;
const MAX_ENTRY: usize = 8 * 1024 * 1024;
const REUSE_MS: u64 = 7 * 86_400_000;
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct Shared {
    versions: (u32, u32),
    fetched_at: u64,
    query: String,
    body: String,
}

fn slot(query: &str) -> String {
    let mut hash = DefaultHasher::new();
    query.hash(&mut hash);
    format!("overpass-{}", hash.finish() % SLOTS)
}

/// Slots can be shared by multiple routes, so purge all of them on route
/// deletion instead of retaining a second copy of the deleted corridor.
pub fn clear_shared(store: &Store) -> Result<(), String> {
    let _guard = WRITE.lock().unwrap();
    for index in 0..SLOTS {
        store.del(&format!("overpass-{index}"))?;
    }
    Ok(())
}

pub(super) fn cached<T>(store: &Store, query: &str, parse: fn(&str) -> Result<T, String>) -> Option<T> {
    let entry = store.get::<Shared>(&slot(query))?;
    if entry.versions != (FORMAT, WAY_TAGS) || entry.query != query || now_ms().checked_sub(entry.fetched_at)? >= REUSE_MS {
        return None;
    }
    parse(&entry.body).ok()
}

// Only called after a successful HTTP 200 response passes the full detail parser.
pub(super) fn remember(store: &Store, query: String, body: String) {
    if query.len() + body.len() > MAX_ENTRY {
        return;
    }
    let key = slot(&query);
    let entry = Shared { versions: (FORMAT, WAY_TAGS), fetched_at: now_ms(), query, body };
    // Store uses one temporary path per process and key. Concurrent map layers can collide.
    let _guard = WRITE.lock().unwrap();
    let _ = store.set(&key, &entry);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapdata::parse_overpass;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn source_selection_survives_restart() {
        let path = std::env::temp_dir().join(format!("vp-source-{}", uuid::Uuid::new_v4()));
        let store = Store::new(path.clone());
        let proxy = "https://cache.example/api/interpreter";
        let direct = Providers::new(DEFAULTS).0;
        assert_eq!(Providers::select(&store, None, None).unwrap().0, direct);
        assert_eq!(Providers::select(&store, None, Some(proxy)).unwrap().0, [proxy]);
        let mut source = Source { direct: true, proxy_url: "http://127.0.0.1:8000/api/interpreter".into() };
        store.set(SOURCE_KEY, &source).unwrap();
        let reopened = Store::new(path.clone());
        assert_eq!(Providers::select(&reopened, None, Some(proxy)).unwrap().0, direct);
        source.direct = false;
        store.set(SOURCE_KEY, &source).unwrap();
        assert_eq!(Providers::select(&reopened, None, Some(proxy)).unwrap().0, [source.proxy_url]);
        assert_eq!(Providers::select(&reopened, Some("https://admin.example/api"), Some(proxy)).unwrap().0, ["https://admin.example/api"]);
        assert!(Providers::select(&reopened, Some(""), Some(proxy)).unwrap().0.is_empty());
        store.set(SOURCE_KEY, &Source { direct: false, proxy_url: String::new() }).unwrap();
        assert!(Providers::select(&reopened, None, None).is_err());
        store.set(SOURCE_KEY, &"corrupt").unwrap();
        assert!(Providers::select(&reopened, None, None).is_err());
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn proxy_rejects_unsafe_endpoints() {
        for url in ["", "http://example.org/api", "https://u:p@server/api", "https://host/path#here", "https://host/?key=value", "https://host,https://other", "broken"] {
            let source = Source { direct: false, proxy_url: url.into() };
            assert!(source.providers(None).is_err());
        }
        let source = Source { direct: false, proxy_url: String::new() };
        assert!(source.providers(Some("http://[::1]:8000/api/interpreter")).is_ok());
        assert!(source.providers(Some("http://example.org/api")).is_err());
    }

    #[tokio::test]
    async fn proxy_refuses_redirects() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut providers = Providers::new(&format!("http://{}", proxy.local_addr().unwrap()));
        let status = format!("307 Temporary Redirect\r\nLocation: http://{}/api", other.local_addr().unwrap());
        let client = http().unwrap();
        let (response, _) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(providers.request(client, "query", parse_overpass), reply(&proxy, &status, "")) }).await.unwrap();
        assert!(response.is_err());
        assert!(tokio::time::timeout(Duration::from_millis(50), other.accept()).await.is_err());
    }

    #[tokio::test]
    async fn proxy_serves_ride_and_waymarked_queries() {
        // Never send this test to an operator override or bypass a requested offline run.
        if std::env::var_os("VP_OVERPASS_ENDPOINTS").is_some() || std::env::var_os("VP_SKIP_OVERPASS").is_some() {
            return;
        }
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = std::env::temp_dir().join(format!("vp-proxy-{}", uuid::Uuid::new_v4()));
        let store = Store::new(path.clone());
        save_source(&store, Source { direct: false, proxy_url: format!("http://{}/api/interpreter", proxy.local_addr().unwrap()) }).unwrap();
        let saved_url = source_view(&store).unwrap().source.proxy_url;
        save_source(&store, Source { direct: true, proxy_url: "https://bad:secret@example.com".into() }).unwrap();
        let mut saved = source_view(&store).unwrap().source;
        assert!(saved.direct);
        assert_eq!(saved.proxy_url, saved_url);
        saved.direct = false;
        save_source(&store, saved).unwrap();
        let serve = async {
            reply(&proxy, "200 OK", r#"{"elements":[]}"#).await;
            reply(&proxy, "200 OK", r#"{"elements":[{"type":"relation","id":9,"tags":{"name":"Canal"}}]}"#).await;
        };
        let request = async {
            let batch = super::super::fetch_stretches("buildings", &store, (3, 3), &[], |_, _| "query".into(), parse_overpass).await;
            assert!(batch.pending.is_empty());
            let routes = crate::geo::waymarked_routes(&store, velopopuli_core::waymarked::Kind::Road, [44.12, 8.22, 44.28, 8.42]).await.unwrap();
            assert_eq!(routes[0].id, 9);
        };
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(request, serve) }).await.unwrap();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn dispatcher_failure_can_recover_and_failover_keeps_previous_provider() {
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut providers = Providers::new(&format!("http://{},http://{}", a.local_addr().unwrap(), b.local_addr().unwrap()));
        let client = Client::builder().no_proxy().build().unwrap();
        let ok = r#"{"elements":[]}"#;
        let unavailable = "<html>runtime error: open64: 2 No such file or directory Unix_Socket::7</html>";
        let serve = async {
            reply(&a, "200 OK", unavailable).await;
            reply(&a, "200 OK", ok).await;
            reply(&a, "200 OK", "<html>bad gateway</html>").await;
            reply(&b, "200 OK", ok).await;
            reply(&b, "503 Busy", "").await;
            reply(&a, "200 OK", ok).await;
        };
        let load = async {
            for _ in 0..3 {
                assert_eq!(providers.request(&client, "query", parse_overpass).await.unwrap().1, ok);
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(load, serve) }).await.unwrap();
    }

    #[test]
    fn override_is_exclusive_and_deduplicated() {
        let p = Providers::new("http://server.invalid,https://one.invalid/api,https://ONE.invalid/api,https://user:pw@other.invalid/,http://localhost:3410");
        assert_eq!(p.0, ["https://one.invalid/api", "http://localhost:3410/"]);
        assert!(Providers::new("invalid").0.is_empty());
        assert_eq!(retry_at(Some("19"), 100), 19_100);
        assert_eq!(retry_at(Some("Thu, 01 Jan 1970 00:01:00 GMT"), 100), 60_000);
        assert_eq!(retry_at(None, 100), 60_100);
    }

    async fn reply(listener: &TcpListener, status: &str, body: &str) {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        let mut n = 0;
        while !buf[..n].windows(4).any(|p| p == b"\r\n\r\n") {
            let count = stream.read(&mut buf[n..]).await.unwrap();
            assert!(count > 0);
            n += count;
        }
        let (headers, data) = std::str::from_utf8(&buf[..n]).unwrap().split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("POST "));
        let len: usize = headers.to_ascii_lowercase().lines().find_map(|s| s.strip_prefix("content-length: ")).unwrap().parse().unwrap();
        stream.read_exact(&mut vec![0; len - data.len()]).await.unwrap();
        let msg = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\nRetry-After: 240\r\n\r\n{body}", body.len());
        stream.write_all(msg.as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn validates_before_failover_and_honours_provider_cooldowns() {
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let servers = format!("http://{},http://{}", a.local_addr().unwrap(), b.local_addr().unwrap());
        let client = Client::builder().no_proxy().build().unwrap();
        let mut providers = Providers::new(&servers);
        let ok = r#"{"elements":[]}"#;
        let (response, _) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(providers.request(&client, "query", parse_overpass), reply(&a, "200 OK", ok)) }).await.unwrap();
        assert!(response.is_ok());
        assert!(tokio::time::timeout(Duration::from_millis(50), b.accept()).await.is_err());
        for status in ["403 Forbidden", "404 Not Found", "429 Too Many Requests", "504 Gateway Timeout"] {
            let first = providers.0[0].clone();
            let serve = async {
                reply(&a, status, "").await;
                reply(&b, "200 OK", ok).await;
            };
            let (response, _) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(providers.request(&client, "query", parse_overpass), serve) }).await.unwrap();
            assert!(response.unwrap().0.is_empty());
            assert_ne!(providers.0[0], first);
            if status.starts_with("403") || status.starts_with("404") {
                providers = Providers::new(&servers);
                continue;
            }
            assert!(RETRY_AT.lock().unwrap()[&first] > now_ms() + 200_000);
            providers = Providers::new(&servers);
            let retry = async { reply(&b, "200 OK", ok).await };
            let (response, _) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(providers.request(&client, "next", parse_overpass), retry) }).await.unwrap();
            assert!(response.is_ok());
            RETRY_AT.lock().unwrap().remove(&first);
            providers = Providers::new(&servers);
        }
        let serve = async {
            reply(&a, "200 OK", r#"{"remark":"timeout","elements":[]}"#).await;
            reply(&b, "200 OK", ok).await;
        };
        let (response, _) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(providers.request(&client, "query", parse_overpass), serve) }).await.unwrap();
        assert_eq!(response.unwrap().1, ok);
    }

    #[test]
    fn shared_stretches_require_exact_fresh_complete_answers() {
        let dir = std::env::temp_dir().join(format!("vp-overpass-{}", uuid::Uuid::new_v4()));
        let store = Store::new(dir.clone());
        let query = "same stretch";
        let key = slot(query);
        remember(&store, query.to_owned(), r#"{"elements":[]}"#.to_owned());
        let other_ride = Store::new(dir.clone());
        assert!(cached(&other_ride, query, parse_overpass).unwrap().is_empty());
        clear_shared(&store).unwrap();
        assert!(other_ride.get::<Shared>(&key).is_none());
        remember(&store, query.to_owned(), r#"{"elements":[]}"#.to_owned());
        let mut entry = store.get::<Shared>(&key).unwrap();
        let rejects = |entry: &Shared| {
            store.set(&key, entry).unwrap();
            assert!(cached(&other_ride, query, parse_overpass).is_none());
        };
        entry.query = "only part of the stretch".to_owned();
        rejects(&entry);
        entry.query = query.to_owned();
        entry.versions.1 -= 1;
        rejects(&entry);
        entry.versions.1 = WAY_TAGS;
        entry.fetched_at = now_ms() - REUSE_MS;
        rejects(&entry);
        entry.fetched_at = now_ms();
        entry.body = r#"{"elements":[],"remark":"incomplete"}"#.into();
        rejects(&entry);
        entry.body = r#"{"elements":["#.into();
        rejects(&entry);
        store.del(&key).unwrap();
        remember(&store, query.to_owned(), "x".repeat(MAX_ENTRY));
        assert!(store.get::<Shared>(&key).is_none());
        std::fs::remove_dir(dir.join("data")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
