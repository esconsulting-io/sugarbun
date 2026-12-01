//! The parent's side of guest `fetch`. The worker never connects. Every
//! request, and every redirect hop, is checked here before a socket opens:
//!
//! 1. `https` only.
//! 2. Exact host and port match against `--allow-net` (a bare host is port
//!    443). An IP literal passes only when that exact address is listed.
//! 3. Loopback, private, link-local, CGNAT, and metadata addresses are
//!    refused unless the lab opt-in is set, both for IP literals and for
//!    every address a name resolves to. The connection only goes to an
//!    address that passed, so a DNS answer cannot swap in a private one later.
//! 4. Five redirects at most. Request and response bodies capped (1 MiB by
//!    default, `--max-body-mb`).
//! 5. The request dies at the run's deadline, or when the guest aborts it.
//!
//! Trust roots are the built-in Mozilla set plus any `--ca-cert` files. No
//! cookies are stored. Proxy environment variables are ignored.

use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::permissions::{Grants, is_forbidden_ip};

pub const MAX_REDIRECTS: usize = 5;
pub const ALLOWED_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];

/// DNS resolution and TCP connect each get this long; a TLS handshake uses
/// the connect budget. Small enough that a blackholed host cannot keep a
/// parent thread alive to the run deadline.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Request headers the guest may not set. The parent owns the connection.
const STRIPPED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "proxy-authorization",
    "proxy-connection",
    "expect",
];

#[derive(Debug)]
pub struct FetchResponse {
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
struct GuardResolver {
    inner: DefaultResolver,
    allow_private: bool,
    /// Names that may resolve to private addresses (see `Grants::private_hosts`).
    private_hosts: Arc<Vec<String>>,
    cancelled: Arc<AtomicBool>,
}

/// Process-wide admission, shared by all warm and one-shot calls. The system
/// resolver cannot be interrupted safely. At most eight outstanding lookups
/// may therefore outlive their caller; a saturated service fails closed without
/// queueing more work. Capacity is returned only when getaddrinfo really exits.
const MAX_DNS_LOOKUPS: usize = 8;
static DNS_LOOKUPS: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static DNS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct DnsPermit;
impl Drop for DnsPermit {
    fn drop(&mut self) {
        DNS_LOOKUPS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn resolve_bounded<T: Send + 'static>(
    cancelled: &AtomicBool,
    timeout: Duration,
    resolve: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    if cancelled.load(Ordering::SeqCst) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "DNS lookup cancelled",
        ));
    }
    DNS_LOOKUPS
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            (n < MAX_DNS_LOOKUPS).then_some(n + 1)
        })
        .map_err(|_| {
            io::Error::new(io::ErrorKind::WouldBlock, "DNS resolver capacity exhausted")
        })?;
    let permit = DnsPermit;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("sugarbun-dns".into())
        .spawn(move || {
            let _permit = permit;
            let _ = tx.send(resolve());
        })?;
    let deadline = Instant::now() + timeout.min(CONNECT_TIMEOUT);
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "DNS lookup cancelled",
            ));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "DNS lookup deadline passed",
            ));
        }
        match rx.recv_timeout(left.min(Duration::from_millis(10))) {
            Ok(r) => return r,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("DNS resolver stopped"));
            }
        }
    }
}

fn lookup(
    host: &str,
    port: u16,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> io::Result<Vec<SocketAddr>> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let name = bare.to_string();
    resolve_bounded(cancelled, timeout, move || {
        (name.as_str(), port)
            .to_socket_addrs()
            .map(|a| a.take(16).collect())
    })
}

impl Resolver for GuardResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(443);
        let addrs = lookup(host, port, &self.cancelled, *timeout.after).map_err(ureq::Error::Io)?;
        let is_ip = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok();
        let private_ok = self.allow_private
            || (!is_ip && crate::permissions::private_name_listed(&self.private_hosts, host));
        let mut kept = self.inner.empty();
        let mut refused = None;
        for a in addrs.iter().take(16) {
            if private_ok {
                kept.push(*a);
                continue;
            }
            if is_forbidden_ip(a.ip()) {
                refused = Some(a.ip());
            } else {
                kept.push(*a);
            }
        }
        if kept.is_empty() && refused.is_none() {
            return Err(ureq::Error::HostNotFound);
        }
        if kept.is_empty() {
            let ip = refused.map(|i| i.to_string()).unwrap_or_default();
            return Err(ureq::Error::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "SUGARBUN_BLOCKED: {} resolves to {ip}, a loopback, private, link-local, or metadata address",
                    uri.host().unwrap_or("")
                ),
            )));
        }
        Ok(kept)
    }
}

/// The parent's HTTP policy for one run. Each request gets its own agent,
/// so aborting one request (`Agent::shutdown`) never touches another.
#[derive(Clone)]
pub struct Client {
    config: ureq::config::Config,
    allow_private: bool,
    private_hosts: Arc<Vec<String>>,
}

impl Client {
    pub fn new(grants: &Grants) -> Result<Client, String> {
        let mut tls = ureq::tls::TlsConfig::builder();
        if !grants.ca_certs.is_empty() {
            let mut certs: Vec<ureq::tls::Certificate<'static>> =
                webpki_root_certs::TLS_SERVER_ROOT_CERTS
                    .iter()
                    .map(|c| ureq::tls::Certificate::from_der(c.as_ref()))
                    .collect();
            for path in &grants.ca_certs {
                let pem = std::fs::read(path)
                    .map_err(|e| format!("--ca-cert {}: {e}", path.display()))?;
                let before = certs.len();
                for item in ureq::tls::parse_pem(&pem) {
                    if let Ok(ureq::tls::PemItem::Certificate(c)) = item {
                        certs.push(c);
                    }
                }
                if certs.len() == before {
                    return Err(format!(
                        "--ca-cert {}: no PEM certificates in the file",
                        path.display()
                    ));
                }
            }
            tls = tls.root_certs(ureq::tls::RootCerts::Specific(std::sync::Arc::new(certs)));
        }
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(None)
            .max_idle_connections(0)
            // Hard timeouts, well under any run deadline, so a blackholed
            // host cannot pin a parent thread until the run's deadline. The
            // connect budget covers the TCP connect and the TLS handshake;
            // DNS has its own (see `GuardResolver`). Waiting for a slow
            // answer after that is bounded by the run deadline, and an abort
            // or the worker exiting interrupts it.
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .user_agent(format!("sugarbun/{}", crate::VERSION))
            .tls_config(tls.build())
            .build();
        Ok(Client {
            config,
            allow_private: grants.allow_private_net,
            private_hosts: Arc::new(grants.private_hosts.clone()),
        })
    }

    /// A fresh agent and its DNS cancellation signal. Set the signal before shutdown.
    pub fn agent(&self) -> (ureq::Agent, Arc<AtomicBool>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let agent = ureq::Agent::with_parts(
            self.config.clone(),
            DefaultConnector::default(),
            GuardResolver {
                inner: DefaultResolver::default(),
                allow_private: self.allow_private,
                private_hosts: self.private_hosts.clone(),
                cancelled: cancelled.clone(),
            },
        );
        (agent, cancelled)
    }
}

/// The URL checks, without the network. Returns the parsed URL.
pub fn check_url(grants: &Grants, raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw).map_err(|e| format!("invalid URL {raw:?}: {e}"))?;
    if u.scheme() != "https" {
        return Err(format!("{raw} denied: only https URLs are allowed"));
    }
    let host = u.host().ok_or_else(|| format!("{raw} denied: no host"))?;
    let port = u.port_or_known_default().unwrap_or(443);
    if !grants.net_allowed(&host, port) {
        return Err(format!("{raw} denied: {host}:{port} is not a granted host"));
    }
    let ip = match host {
        url::Host::Ipv4(a) => Some(std::net::IpAddr::V4(a)),
        url::Host::Ipv6(a) => Some(std::net::IpAddr::V6(a)),
        url::Host::Domain(_) => None,
    };
    if let Some(ip) = ip
        && !grants.allow_private_net
        && is_forbidden_ip(ip)
    {
        return Err(format!(
            "{raw} denied: {ip} is a loopback, private, link-local, or metadata address and private networks are not granted"
        ));
    }
    Ok(u)
}

#[allow(clippy::too_many_arguments)]
pub fn perform(
    agent: &ureq::Agent,
    grants: &Grants,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    deadline: Instant,
    max_body: usize,
) -> Result<FetchResponse, String> {
    let mut method = method.to_ascii_uppercase();
    if !ALLOWED_METHODS.contains(&method.as_str()) {
        return Err(format!(
            "method {method} is not allowed (GET, POST, PUT, PATCH, DELETE)"
        ));
    }
    if body.len() > max_body {
        return Err(format!(
            "request body is {} bytes; the cap is {max_body} (--max-body-mb)",
            body.len()
        ));
    }
    let mut headers: Vec<(String, String)> = headers
        .iter()
        .filter(|(k, _)| !STRIPPED_HEADERS.contains(&k.to_ascii_lowercase().as_str()))
        .cloned()
        .collect();
    let mut body = body;
    let mut current = check_url(grants, url)?;
    let mut redirects = 0usize;

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("the run's deadline passed".into());
        }
        let mut b = ureq::http::Request::builder()
            .method(method.as_str())
            .uri(current.as_str());
        for (k, v) in &headers {
            b = b.header(k.as_str(), v.as_str());
        }
        let req = b
            .body(body.clone())
            .map_err(|e| format!("bad request: {e}"))?;
        let req = agent
            .configure_request(req)
            .timeout_global(Some(
                deadline
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1)),
            ))
            .build();
        let mut resp = agent.run(req).map_err(|e| describe(e, max_body))?;
        let status = resp.status().as_u16();

        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = resp.headers().get("location").and_then(|l| l.to_str().ok())
        {
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return Err(format!("more than {MAX_REDIRECTS} redirects"));
            }
            let next = current
                .join(loc)
                .map_err(|e| format!("bad redirect location {loc:?}: {e}"))?;
            let next = check_url(grants, next.as_str()).map_err(|e| format!("redirect to {e}"))?;
            if status == 303 || ((status == 301 || status == 302) && method == "POST") {
                method = "GET".into();
                body.clear();
                headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
            }
            if next.origin() != current.origin() {
                headers.retain(|(k, _)| {
                    !k.eq_ignore_ascii_case("authorization") && !k.eq_ignore_ascii_case("cookie")
                });
            }
            current = next;
            continue;
        }

        let status_text = resp.status().canonical_reason().unwrap_or("").to_string();
        let out_headers = resp
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let data = resp
            .body_mut()
            .with_config()
            .limit(max_body as u64)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::BodyExceedsLimit(_) => {
                    format!("response body is over the {max_body}-byte cap (--max-body-mb)")
                }
                other => describe(other, max_body),
            })?;
        return Ok(FetchResponse {
            status,
            status_text,
            url: current.to_string(),
            redirected: redirects > 0,
            headers: out_headers,
            body: data,
        });
    }
}

fn describe(e: ureq::Error, max_body: usize) -> String {
    let s = e.to_string();
    if let Some(i) = s.find("SUGARBUN_BLOCKED: ") {
        return format!("denied: {}", &s[i + "SUGARBUN_BLOCKED: ".len()..]);
    }
    match e {
        ureq::Error::Timeout(ureq::Timeout::Connect | ureq::Timeout::Resolve) => format!(
            "connect timed out after {}s (TCP connect and TLS handshake)",
            CONNECT_TIMEOUT.as_secs()
        ),
        ureq::Error::Timeout(_) => "the run's deadline passed".into(),
        ureq::Error::BodyExceedsLimit(_) => {
            format!("body is over the {max_body}-byte cap (--max-body-mb)")
        }
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MAX_BODY;

    fn grants(hosts: &[&str]) -> Grants {
        let mut g = Grants::default();
        for h in hosts {
            g.add_net_host(h).unwrap();
        }
        g
    }

    #[test]
    fn url_policy() {
        let g = grants(&[
            "api.example.com",
            "alt.example.com:8443",
            "93.184.215.14",
            "10.0.0.5:8080",
        ]);
        assert!(check_url(&g, "https://api.example.com/v1/items").is_ok());
        assert!(check_url(&g, "https://API.example.com:443/x").is_ok());
        assert!(
            check_url(&g, "https://api.example.com:8443/x")
                .unwrap_err()
                .contains("api.example.com:8443 is not a granted host")
        );
        assert!(check_url(&g, "https://alt.example.com:8443/x").is_ok());
        assert!(
            check_url(&g, "https://alt.example.com/x")
                .unwrap_err()
                .contains("alt.example.com:443")
        );
        assert!(
            check_url(&g, "http://api.example.com/")
                .unwrap_err()
                .contains("only https")
        );
        assert!(
            check_url(&g, "https://other.example.com/")
                .unwrap_err()
                .contains("is not a granted host")
        );
        assert!(check_url(&g, "https://93.184.215.14/").is_ok());
        assert!(
            check_url(&g, "https://93.184.215.15/")
                .unwrap_err()
                .contains("is not a granted host")
        );
        let e = check_url(&g, "https://10.0.0.5:8080/").unwrap_err();
        assert!(
            e.contains("private") && e.contains("private networks are not granted"),
            "{e}"
        );
        let mut lab = g.clone();
        lab.allow_private_net = true;
        assert!(check_url(&lab, "https://10.0.0.5:8080/").is_ok());
        assert!(
            check_url(&g, "https://127.0.0.1/")
                .unwrap_err()
                .contains("is not a granted host")
        );
        assert!(check_url(&g, "file:///etc/passwd").is_err());
        assert!(
            check_url(&Grants::default(), "https://api.example.com/")
                .unwrap_err()
                .contains("is not a granted host")
        );
    }

    #[test]
    fn methods_and_body_cap_refused_before_network() {
        let g = grants(&["api.example.com"]);
        let a = Client::new(&g).unwrap().agent().0;
        let far = Instant::now() + Duration::from_secs(5);
        let e = perform(
            &a,
            &g,
            "CONNECT",
            "https://api.example.com/",
            &[],
            vec![],
            far,
            MAX_BODY,
        )
        .unwrap_err();
        assert!(e.contains("not allowed"), "{e}");
        let e = perform(
            &a,
            &g,
            "POST",
            "https://api.example.com/",
            &[],
            vec![0; MAX_BODY + 1],
            far,
            MAX_BODY,
        )
        .unwrap_err();
        assert!(e.contains("cap"), "{e}");
        let e = perform(
            &a,
            &g,
            "POST",
            "https://api.example.com/",
            &[],
            vec![0; 11],
            far,
            10,
        )
        .unwrap_err();
        assert!(e.contains("the cap is 10"), "{e}");
        let e = perform(
            &a,
            &g,
            "GET",
            "https://api.example.com/",
            &[],
            vec![],
            Instant::now(),
            MAX_BODY,
        )
        .unwrap_err();
        assert!(e.contains("deadline"), "{e}");
    }

    #[test]
    fn localhost_is_blocked_without_lab_flag() {
        let _guard = DNS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let g = grants(&["localhost:1"]);
        let a = Client::new(&g).unwrap().agent().0;
        let e = perform(
            &a,
            &g,
            "GET",
            "https://localhost:1/",
            &[],
            vec![],
            Instant::now() + Duration::from_secs(5),
            MAX_BODY,
        )
        .unwrap_err();
        assert!(e.contains("denied") && e.contains("loopback"), "{e}");
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;

    #[test]
    fn resolver_saturates_without_queueing_and_recovers_after_cancellation() {
        let _guard = DNS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut releases = Vec::new();
        for _ in 0..8 {
            let (tx, rx) = mpsc::channel();
            releases.push(tx);
            let start = Instant::now();
            let result = resolve_bounded(
                &AtomicBool::new(false),
                Duration::from_millis(5),
                move || {
                    rx.recv().unwrap();
                    Ok(())
                },
            );
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert!(start.elapsed() < Duration::from_millis(500));
        }
        assert_eq!(DNS_LOOKUPS.load(Ordering::SeqCst), 8);
        for _ in 0..100 {
            let result =
                resolve_bounded::<()>(&AtomicBool::new(false), Duration::from_millis(5), || {
                    panic!("saturated resolver must not start work")
                });
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        }
        for tx in releases {
            let _ = tx.send(());
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while DNS_LOOKUPS.load(Ordering::SeqCst) != 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(DNS_LOOKUPS.load(Ordering::SeqCst), 0);
        assert_eq!(
            resolve_bounded(&AtomicBool::new(false), Duration::from_secs(1), || Ok(42)).unwrap(),
            42
        );
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            resolve_bounded::<()>(&cancelled, Duration::from_secs(1), || panic!(
                "cancelled work starts"
            ))
            .unwrap_err()
            .kind(),
            io::ErrorKind::Interrupted
        );
    }
}
