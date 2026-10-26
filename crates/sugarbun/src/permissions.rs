//! Grants, limits, and the checks behind them.
//!
//! Everything starts at deny. A grant names an exact host, an exact
//! environment variable, or a path prefix.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Error;

/// What the guest may touch. Empty means nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    /// Exact hostnames for `fetch`. Lowercase, no scheme, no port, no wildcard.
    pub net_hosts: Vec<String>,
    /// Exact environment variable names for `sugarbun.env.get`.
    pub env_names: Vec<String>,
    /// Path prefixes for `sugarbun.readText` / `sugarbun.readBytes`.
    pub read_prefixes: Vec<PathBuf>,
    /// Lab opt-in: let the parent connect to loopback, private, link-local,
    /// and metadata addresses. Off by default.
    pub allow_private_net: bool,
}

/// Caps on the worker.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub memory_mb: u64,
    pub cpus: u32,
    pub timeout: Duration,
}

impl Default for Limits {
    /// 128 MiB, one CPU, 30 seconds.
    fn default() -> Self {
        Limits {
            memory_mb: 128,
            cpus: 1,
            timeout: Duration::from_secs(30),
        }
    }
}

impl Grants {
    /// Validate and normalize one `--allow-net` entry.
    pub fn add_net_host(&mut self, raw: &str) -> Result<(), Error> {
        let host = raw.trim();
        if host.is_empty() {
            return Err(Error::Usage("--allow-net needs a hostname".into()));
        }
        if host.contains("://") || host.contains('/') || host.contains('*') || host.contains(':') {
            return Err(Error::Usage(format!(
                "--allow-net takes exact hostnames only (no scheme, port, path, or wildcard): {raw:?}"
            )));
        }
        if host.parse::<IpAddr>().is_ok()
            || host.trim_matches(['[', ']']).parse::<Ipv6Addr>().is_ok()
        {
            return Err(Error::Usage(format!(
                "--allow-net takes hostnames, not IP addresses: {raw:?}"
            )));
        }
        let parsed = url::Host::parse(host)
            .map_err(|e| Error::Usage(format!("--allow-net: invalid hostname {raw:?}: {e}")))?;
        let url::Host::Domain(d) = parsed else {
            return Err(Error::Usage(format!(
                "--allow-net takes hostnames, not IP addresses: {raw:?}"
            )));
        };
        if !self.net_hosts.contains(&d) {
            self.net_hosts.push(d);
        }
        Ok(())
    }

    pub fn add_env_name(&mut self, raw: &str) -> Result<(), Error> {
        let name = raw.trim();
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err(Error::Usage(format!(
                "--allow-env: invalid variable name {raw:?}"
            )));
        }
        if !self.env_names.iter().any(|n| n == name) {
            self.env_names.push(name.to_string());
        }
        Ok(())
    }

    pub fn add_read_prefix(&mut self, raw: &str) -> Result<(), Error> {
        if raw.trim().is_empty() {
            return Err(Error::Usage("--allow-read needs a path".into()));
        }
        self.read_prefixes.push(PathBuf::from(raw));
        Ok(())
    }

    /// Exact, case-insensitive hostname match.
    pub fn host_allowed(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.net_hosts
            .iter()
            .any(|h| h.trim_end_matches('.') == host)
    }

    /// Canonical absolute read prefixes. A prefix that does not exist is an error.
    pub fn canonical_read_prefixes(&self) -> Result<Vec<PathBuf>, Error> {
        self.read_prefixes
            .iter()
            .map(|p| {
                std::fs::canonicalize(p)
                    .map_err(|e| Error::Usage(format!("--allow-read={}: {e}", p.display())))
            })
            .collect()
    }
}

/// Resolve `path` (relative to the current directory) through every symlink
/// and require the result to sit under one of `prefixes`.
pub fn check_read(path: &str, prefixes: &[PathBuf]) -> Result<PathBuf, ReadDenied> {
    if path.is_empty() || path.contains('\0') {
        return Err(ReadDenied::NotFound(path.to_string()));
    }
    if prefixes.is_empty() {
        return Err(ReadDenied::Denied(path.to_string()));
    }
    let canon = match std::fs::canonicalize(Path::new(path)) {
        Ok(c) => c,
        Err(_) => {
            // Do not reveal whether a path outside the grant exists.
            let lexical = absolute_lexical(Path::new(path));
            if prefixes.iter().any(|p| lexical.starts_with(p)) {
                return Err(ReadDenied::NotFound(path.to_string()));
            }
            return Err(ReadDenied::Denied(path.to_string()));
        }
    };
    if prefixes.iter().any(|p| canon.starts_with(p)) {
        Ok(canon)
    } else {
        Err(ReadDenied::Denied(path.to_string()))
    }
}

fn absolute_lexical(p: &Path) -> PathBuf {
    let base = if p.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_default()
    };
    let mut out = PathBuf::new();
    for c in base.join(p).components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadDenied {
    Denied(String),
    NotFound(String),
}

/// Addresses the parent refuses to connect to unless the lab opt-in is set:
/// loopback, unspecified, private, CGNAT, link-local (including the cloud
/// metadata address 169.254.169.254), multicast, broadcast, documentation,
/// benchmarking, reserved, unique-local IPv6, and IPv4 embedded in IPv6.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => is_forbidden_v6(v6),
    }
}

fn is_forbidden_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10, includes Alibaba metadata
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15
        || o[0] >= 240 // 240.0.0.0/4 reserved
}

fn is_forbidden_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_v4(v4);
    }
    // 64:ff9b::/96 NAT64 and ::/96 IPv4-compatible carry an IPv4 address.
    if (s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0])
        || (s[0..6] == [0, 0, 0, 0, 0, 0] && !(s[6] == 0 && s[7] <= 1))
    {
        let v4 = Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
        return is_forbidden_v4(v4);
    }
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local, includes fd00:ec2::254
        || (s[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
        || (s[0] & 0xffc0) == 0xfec0 // fec0::/10 site-local (deprecated)
        || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        || (s[0] == 0x0100 && s[1..4] == [0, 0, 0]) // 100::/64 discard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_hosts_are_exact_hostnames() {
        let mut g = Grants::default();
        g.add_net_host("API.Example.com").unwrap();
        assert!(g.host_allowed("api.example.com"));
        assert!(g.host_allowed("API.EXAMPLE.COM"));
        assert!(g.host_allowed("api.example.com."));
        assert!(!g.host_allowed("other.example.com"));
        assert!(!g.host_allowed("example.com"));
        assert!(!g.host_allowed("evil-api.example.com"));
        assert!(!g.host_allowed("api.example.com.evil.net"));
        for bad in [
            "",
            "https://api.example.com",
            "*.example.com",
            "api.example.com:443",
            "1.2.3.4",
            "[::1]",
            "a/b",
        ] {
            assert!(
                g.clone().add_net_host(bad).is_err(),
                "{bad:?} should be refused"
            );
        }
    }

    #[test]
    fn empty_grants_deny_everything() {
        let g = Grants::default();
        assert!(!g.host_allowed("localhost"));
        assert!(g.env_names.is_empty());
        assert_eq!(
            check_read("/etc/hostname", &[]),
            Err(ReadDenied::Denied("/etc/hostname".into()))
        );
    }

    #[test]
    fn env_names_validated() {
        let mut g = Grants::default();
        g.add_env_name("API_TOKEN").unwrap();
        g.add_env_name("API_TOKEN").unwrap();
        assert_eq!(g.env_names, vec!["API_TOKEN"]);
        assert!(g.add_env_name("").is_err());
        assert!(g.add_env_name("A=B").is_err());
    }

    #[test]
    fn read_checks_canonicalize_and_refuse_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let notes = root.join("notes");
        std::fs::create_dir(&notes).unwrap();
        std::fs::write(notes.join("hello.txt"), "hi").unwrap();
        std::fs::write(root.join("secret.txt"), "s").unwrap();
        std::os::unix::fs::symlink(root.join("secret.txt"), notes.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&root, notes.join("up")).unwrap();
        let prefixes = vec![notes.clone()];

        assert_eq!(
            check_read(notes.join("hello.txt").to_str().unwrap(), &prefixes).unwrap(),
            notes.join("hello.txt")
        );
        let dotdot = format!("{}/../secret.txt", notes.display());
        assert!(matches!(
            check_read(&dotdot, &prefixes),
            Err(ReadDenied::Denied(_))
        ));
        assert!(matches!(
            check_read(notes.join("link.txt").to_str().unwrap(), &prefixes),
            Err(ReadDenied::Denied(_))
        ));
        assert!(matches!(
            check_read(notes.join("up/secret.txt").to_str().unwrap(), &prefixes),
            Err(ReadDenied::Denied(_))
        ));
        assert!(matches!(
            check_read(root.join("secret.txt").to_str().unwrap(), &prefixes),
            Err(ReadDenied::Denied(_))
        ));
        assert!(matches!(
            check_read(notes.join("missing.txt").to_str().unwrap(), &prefixes),
            Err(ReadDenied::NotFound(_))
        ));
        // A missing path outside the prefix does not say "not found".
        assert!(matches!(
            check_read(root.join("missing.txt").to_str().unwrap(), &prefixes),
            Err(ReadDenied::Denied(_))
        ));
        // A sibling whose name starts with the prefix is not under it.
        std::fs::create_dir(root.join("notes2")).unwrap();
        std::fs::write(root.join("notes2/x"), "x").unwrap();
        assert!(matches!(
            check_read(root.join("notes2/x").to_str().unwrap(), &prefixes),
            Err(ReadDenied::Denied(_))
        ));
    }

    #[test]
    fn forbidden_addresses() {
        for a in [
            "127.0.0.1",
            "127.8.9.10",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.100.100.200",
            "224.0.0.1",
            "255.255.255.255",
            "198.18.0.1",
            "192.0.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00:ec2::254",
            "fc00::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "::127.0.0.1",
            "2001:db8::1",
        ] {
            assert!(
                is_forbidden_ip(a.parse().unwrap()),
                "{a} should be forbidden"
            );
        }
        for a in [
            "93.184.215.14",
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(
                !is_forbidden_ip(a.parse().unwrap()),
                "{a} should be allowed"
            );
        }
    }
}
