//! The parent's side of guest `fetch`. The worker never connects. Every
//! request, and every redirect hop, is checked here before a socket opens:
//!
//! 1. `https` only.
//! 2. Exact hostname match against `--allow-net`. IP-literal URLs are refused.
//! 3. Resolve, then drop loopback, private, link-local, and metadata
//!    addresses unless the lab opt-in is set. The connection only goes to an
//!    address that passed, so a DNS answer cannot swap in a private one later.
//! 4. Five redirects at most. Request and response bodies capped at 1 MiB.
//! 5. The request dies at the run's deadline.
//!
//! No cookies are stored. Proxy environment variables are ignored.

use std::io;
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::permissions::{Grants, is_forbidden_ip};
use crate::protocol::MAX_BODY;

pub const MAX_REDIRECTS: usize = 5;
pub const ALLOWED_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];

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
}

impl Resolver for GuardResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        if self.allow_private {
            return Ok(addrs);
        }
        let mut kept = self.inner.empty();
        let mut refused = None;
        for a in addrs.iter() {
            if is_forbidden_ip(a.ip()) {
                refused = Some(a.ip());
            } else {
                kept.push(*a);
            }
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

/// One agent per run. Holds the address policy.
pub fn agent(grants: &Grants) -> Result<ureq::Agent, String> {
    let mut tls = ureq::tls::TlsConfig::builder();
    // SSL_CERT_FILE (a PEM bundle) replaces the built-in Mozilla roots, the
    // same convention OpenSSL uses. The parent is the trusted host.
    if let Some(path) = std::env::var_os("SSL_CERT_FILE") {
        let pem = std::fs::read(&path)
            .map_err(|e| format!("SSL_CERT_FILE {}: {e}", path.to_string_lossy()))?;
        let mut certs = Vec::new();
        for item in ureq::tls::parse_pem(&pem) {
            if let Ok(ureq::tls::PemItem::Certificate(c)) = item {
                certs.push(c);
            }
        }
        if certs.is_empty() {
            return Err(format!(
                "SSL_CERT_FILE {} holds no certificates",
                path.to_string_lossy()
            ));
        }
        tls = tls.root_certs(ureq::tls::RootCerts::Specific(std::sync::Arc::new(certs)));
    }
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .proxy(None)
        .user_agent(format!("sugarbun/{}", crate::VERSION))
        .tls_config(tls.build())
        .build();
    Ok(ureq::Agent::with_parts(
        config,
        DefaultConnector::default(),
        GuardResolver {
            inner: DefaultResolver::default(),
            allow_private: grants.allow_private_net,
        },
    ))
}

/// The URL checks, without the network. Returns the parsed URL.
pub fn check_url(grants: &Grants, raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw).map_err(|e| format!("invalid URL {raw:?}: {e}"))?;
    if u.scheme() != "https" {
        return Err(format!("{raw} denied: only https URLs are allowed"));
    }
    match u.host() {
        Some(url::Host::Domain(d)) => {
            if !grants.host_allowed(d) {
                return Err(format!("{raw} denied: host {d:?} is not in --allow-net"));
            }
        }
        Some(_) => {
            return Err(format!(
                "{raw} denied: IP-literal URLs are not allowed; --allow-net takes hostnames"
            ));
        }
        None => return Err(format!("{raw} denied: no host")),
    }
    Ok(u)
}

pub fn perform(
    agent: &ureq::Agent,
    grants: &Grants,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    deadline: Instant,
) -> Result<FetchResponse, String> {
    let mut method = method.to_ascii_uppercase();
    if !ALLOWED_METHODS.contains(&method.as_str()) {
        return Err(format!(
            "method {method} is not allowed (GET, POST, PUT, PATCH, DELETE)"
        ));
    }
    if body.len() > MAX_BODY {
        return Err(format!(
            "request body is {} bytes; the cap is {MAX_BODY}",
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
        let mut resp = agent.run(req).map_err(describe)?;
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
            if next.host_str() != current.host_str() {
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
            .limit(MAX_BODY as u64)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::BodyExceedsLimit(_) => {
                    format!("response body is over the {MAX_BODY}-byte cap")
                }
                other => describe(other),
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

fn describe(e: ureq::Error) -> String {
    let s = e.to_string();
    if let Some(i) = s.find("SUGARBUN_BLOCKED: ") {
        return format!("denied: {}", &s[i + "SUGARBUN_BLOCKED: ".len()..]);
    }
    match e {
        ureq::Error::Timeout(_) => "the run's deadline passed".into(),
        ureq::Error::BodyExceedsLimit(_) => format!("body is over the {MAX_BODY}-byte cap"),
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants(hosts: &[&str]) -> Grants {
        let mut g = Grants::default();
        for h in hosts {
            g.add_net_host(h).unwrap();
        }
        g
    }

    #[test]
    fn url_policy() {
        let g = grants(&["api.example.com"]);
        assert!(check_url(&g, "https://api.example.com/v1/items").is_ok());
        assert!(check_url(&g, "https://API.example.com:8443/x").is_ok());
        assert!(
            check_url(&g, "http://api.example.com/")
                .unwrap_err()
                .contains("only https")
        );
        assert!(
            check_url(&g, "https://other.example.com/")
                .unwrap_err()
                .contains("not in --allow-net")
        );
        assert!(
            check_url(&g, "https://127.0.0.1/")
                .unwrap_err()
                .contains("IP-literal")
        );
        assert!(
            check_url(&g, "https://[::1]/")
                .unwrap_err()
                .contains("IP-literal")
        );
        assert!(check_url(&g, "file:///etc/passwd").is_err());
        assert!(
            check_url(&Grants::default(), "https://api.example.com/")
                .unwrap_err()
                .contains("not in --allow-net")
        );
    }

    #[test]
    fn methods_and_body_cap_refused_before_network() {
        let g = grants(&["api.example.com"]);
        let a = agent(&g).unwrap();
        let far = Instant::now() + Duration::from_secs(5);
        let e = perform(
            &a,
            &g,
            "CONNECT",
            "https://api.example.com/",
            &[],
            vec![],
            far,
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
        )
        .unwrap_err();
        assert!(e.contains("cap"), "{e}");
        let e = perform(
            &a,
            &g,
            "GET",
            "https://api.example.com/",
            &[],
            vec![],
            Instant::now(),
        )
        .unwrap_err();
        assert!(e.contains("deadline"), "{e}");
    }

    #[test]
    fn localhost_is_blocked_without_lab_flag() {
        let g = grants(&["localhost"]);
        let a = agent(&g).unwrap();
        let e = perform(
            &a,
            &g,
            "GET",
            "https://localhost:1/",
            &[],
            vec![],
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(e.contains("denied") && e.contains("loopback"), "{e}");
    }
}
