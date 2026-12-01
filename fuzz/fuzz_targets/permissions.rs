#![no_main]
use libfuzzer_sys::fuzz_target;
use sugarbun::permissions::{Grants, is_forbidden_ip};
fuzz_target!(|data: &str| {
    if data.len() > 65536 {
        return;
    }
    let mut grants = Grants::default();
    let _ = grants.add_net_host(data);
    let _ = grants.add_private_host(data);
    let _ = grants.add_env_name(data);
    if let Ok(url) = url::Url::parse(data) {
        let _ = url.origin();
        if let Some(host) = url.host() {
            assert!(
                !Grants::default().net_allowed(&host, url.port_or_known_default().unwrap_or(443))
            );
            let port = url.port_or_known_default().unwrap_or(443);
            let mut exact = Grants::default();
            // Fetch accepts HTTPS only. Non-special URL schemes have opaque
            // host rules, unlike the IDNA/DNS normalization of net grants.
            if url.scheme() == "https" && exact.add_net_host(&format!("{host}:{port}")).is_ok() {
                assert!(exact.net_allowed(&host, port));
                assert!(!exact.net_allowed(&host, port.wrapping_add(1)));
            }
        }
    }
    if let Ok(ip) = data.parse() {
        let _ = is_forbidden_ip(ip);
    }
});
