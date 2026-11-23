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
    /// Exact hosts and ports for `fetch`. No scheme, no path, no wildcard.
    pub net: Vec<NetGrant>,
    /// Exact environment variable names for `sugarbun.env.get`.
    pub env_names: Vec<String>,
    /// Path prefixes the guest may read and list, recursively
    /// (`sugarbun.readTextFile`, `readFile`, `readDir`, `stat`, ...).
    pub read_prefixes: Vec<PathBuf>,
    /// Path prefixes the guest may create, write, and remove under,
    /// recursively (`sugarbun.writeTextFile`, `writeFile`, `mkdir`,
    /// `remove`). Separate from reading, as in Deno.
    pub write_prefixes: Vec<PathBuf>,
    /// Lab opt-in: let the parent connect to loopback, private, link-local,
    /// and metadata addresses. Off by default.
    pub allow_private_net: bool,
    /// Hostnames that may resolve to loopback, private, link-local, and
    /// metadata addresses, when `allow_private_net` is off. Each still needs
    /// its own `net` grant; every other granted host stays public-only, on
    /// every redirect hop. IP literals are not names: they need
    /// `allow_private_net`.
    pub private_hosts: Vec<String>,
    /// PEM files of CA certificates the parent trusts for `fetch`, in
    /// addition to the built-in Mozilla roots. Not a guest grant.
    pub ca_certs: Vec<PathBuf>,
}

/// One call's changes to the grants a warm worker was loaded with. A field
/// that is `None` keeps the load-time grant; `Some` replaces it, so
/// `Some(vec![])` for `net` means no network for this call even when the
/// load-time grant had hosts. The load-time grant itself starts at nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantOverrides {
    pub net: Option<Vec<NetGrant>>,
    pub env_names: Option<Vec<String>>,
    pub read_prefixes: Option<Vec<PathBuf>>,
    pub write_prefixes: Option<Vec<PathBuf>>,
    pub allow_private_net: Option<bool>,
    pub private_hosts: Option<Vec<String>>,
    pub ca_certs: Option<Vec<PathBuf>>,
}

impl GrantOverrides {
    /// Replace every field: the call's grants are exactly `g`.
    pub fn all(g: &Grants) -> Self {
        GrantOverrides {
            net: Some(g.net.clone()),
            env_names: Some(g.env_names.clone()),
            read_prefixes: Some(g.read_prefixes.clone()),
            write_prefixes: Some(g.write_prefixes.clone()),
            allow_private_net: Some(g.allow_private_net),
            private_hosts: Some(g.private_hosts.clone()),
            ca_certs: Some(g.ca_certs.clone()),
        }
    }

    pub fn apply(&self, base: &Grants) -> Grants {
        Grants {
            net: self.net.clone().unwrap_or_else(|| base.net.clone()),
            env_names: self
                .env_names
                .clone()
                .unwrap_or_else(|| base.env_names.clone()),
            read_prefixes: self
                .read_prefixes
                .clone()
                .unwrap_or_else(|| base.read_prefixes.clone()),
            write_prefixes: self
                .write_prefixes
                .clone()
                .unwrap_or_else(|| base.write_prefixes.clone()),
            allow_private_net: self.allow_private_net.unwrap_or(base.allow_private_net),
            private_hosts: self
                .private_hosts
                .clone()
                .unwrap_or_else(|| base.private_hosts.clone()),
            ca_certs: self
                .ca_certs
                .clone()
                .unwrap_or_else(|| base.ca_certs.clone()),
        }
    }
}

/// One `--allow-net` entry: a hostname or an IP literal, and one port.
/// A bare host means port 443.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetGrant {
    pub host: url::Host<String>,
    pub port: u16,
}

impl std::fmt::Display for NetGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// Caps on the worker.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub memory_mb: u64,
    pub cpus: u32,
    pub timeout: Duration,
    /// Cap on each `fetch` request body and each response body, in MiB.
    pub max_body_mb: u64,
}

/// The largest `--max-body-mb`. A body travels in one frame with a u32 length.
pub const MAX_BODY_MB_LIMIT: u64 = 1024;

impl Default for Limits {
    /// 128 MiB, one CPU, 30 seconds, 1 MiB bodies.
    fn default() -> Self {
        Limits {
            memory_mb: 128,
            cpus: 1,
            timeout: Duration::from_secs(30),
            max_body_mb: 1,
        }
    }
}

impl Limits {
    pub fn max_body_bytes(&self) -> usize {
        (self.max_body_mb.min(MAX_BODY_MB_LIMIT) as usize) * 1024 * 1024
    }
}

impl Grants {
    /// Validate and normalize one `--allow-net` entry: `host`, `host:port`,
    /// `1.2.3.4`, `1.2.3.4:port`, `[::1]`, or `[::1]:port`.
    pub fn add_net_host(&mut self, raw: &str) -> Result<(), Error> {
        let g = parse_net_grant(raw)?;
        if !self.net.contains(&g) {
            self.net.push(g);
        }
        Ok(())
    }

    /// One `--allow-private-host` name: a DNS name, never an IP literal or a port.
    pub fn add_private_host(&mut self, raw: &str) -> Result<(), Error> {
        let bad = |why: &str| Error::Usage(format!("--allow-private-host {raw:?}: {why}"));
        let s = raw.trim();
        if s.is_empty() || s.contains(':') || s.contains('/') || s.contains('*') || s.contains('@')
        {
            return Err(bad("a hostname only (no scheme, port, path, or wildcard)"));
        }
        match url::Host::parse(s).map_err(|e| bad(&format!("invalid host: {e}")))? {
            url::Host::Domain(d) => {
                let name = d.trim_end_matches('.').to_string();
                if !self.private_hosts.contains(&name) {
                    self.private_hosts.push(name);
                }
                Ok(())
            }
            _ => Err(bad("IP literals need --allow-private-net")),
        }
    }

    pub fn add_ca_cert(&mut self, raw: &str) -> Result<(), Error> {
        if raw.trim().is_empty() {
            return Err(Error::Usage("--ca-cert needs a path to a PEM file".into()));
        }
        self.ca_certs.push(PathBuf::from(raw));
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

    pub fn add_write_prefix(&mut self, raw: &str) -> Result<(), Error> {
        if raw.trim().is_empty() {
            return Err(Error::Usage("--allow-write needs a path".into()));
        }
        self.write_prefixes.push(PathBuf::from(raw));
        Ok(())
    }

    /// Exact match on the host (case-insensitive for names) and the port.
    pub fn net_allowed(&self, host: &url::Host<&str>, port: u16) -> bool {
        self.net.iter().any(|g| {
            g.port == port
                && match (&g.host, host) {
                    (url::Host::Domain(a), url::Host::Domain(b)) => {
                        a.trim_end_matches('.') == b.trim_end_matches('.').to_ascii_lowercase()
                    }
                    (url::Host::Ipv4(a), url::Host::Ipv4(b)) => a == b,
                    (url::Host::Ipv6(a), url::Host::Ipv6(b)) => a == b,
                    _ => false,
                }
        })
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

    /// Canonical absolute write prefixes. Each must exist and be a directory.
    pub fn canonical_write_prefixes(&self) -> Result<Vec<PathBuf>, Error> {
        self.write_prefixes
            .iter()
            .map(|p| {
                let bad = |e: String| Error::Usage(format!("--allow-write={}: {e}", p.display()));
                let c = std::fs::canonicalize(p).map_err(|e| bad(e.to_string()))?;
                if !c.is_dir() {
                    return Err(bad("not a directory".into()));
                }
                Ok(c)
            })
            .collect()
    }
}

/// Case-insensitive, trailing-dot-insensitive match of a URL host against
/// listed private names. `url` stores domains lowercased and IDNs in punycode.
pub(crate) fn private_name_listed(names: &[String], host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    names.contains(&host)
}

fn parse_net_grant(raw: &str) -> Result<NetGrant, Error> {
    let s = raw.trim();
    let bad = |why: &str| Error::Usage(format!("--allow-net {raw:?}: {why}"));
    if s.is_empty() {
        return Err(Error::Usage("--allow-net needs a host".into()));
    }
    if s.contains("://") || s.contains('/') || s.contains('*') || s.contains('@') {
        return Err(bad(
            "exact hosts only (host or host:port; no scheme, path, or wildcard)",
        ));
    }
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let (addr, after) = rest.split_once(']').ok_or_else(|| bad("unclosed ["))?;
        let port = match after {
            "" => None,
            p => Some(
                p.strip_prefix(':')
                    .ok_or_else(|| bad("expected :port after ]"))?,
            ),
        };
        (format!("[{addr}]"), port)
    } else if s.matches(':').count() > 1 {
        (format!("[{s}]"), None)
    } else if let Some((h, p)) = s.split_once(':') {
        (h.to_string(), Some(p))
    } else {
        (s.to_string(), None)
    };
    let port = match port {
        None => 443,
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| bad("invalid port"))?,
    };
    let host = url::Host::parse(&host).map_err(|e| bad(&format!("invalid host: {e}")))?;
    Ok(NetGrant { host, port })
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

/// Where a write to `path` lands, once checked against `prefixes`.
#[derive(Debug, PartialEq, Eq)]
pub struct WriteTarget {
    /// The path to operate on. Every existing component is resolved
    /// through its symlinks; the components that do not exist yet follow.
    pub path: PathBuf,
    /// How many trailing components of `path` do not exist yet. 0 means
    /// the target exists, 1 means its parent directory exists.
    pub missing: usize,
    /// The target is one of the granted prefixes itself.
    pub is_prefix: bool,
}

/// Resolve a path the guest wants to create, write, or remove, and require
/// it to sit under one of `prefixes` (canonical, existing directories).
///
/// `..` and `.` are folded lexically first. Then the deepest component that
/// exists is resolved through every symlink (so a symlink inside the grant
/// that points outside it is refused, and so is a dangling one), and the
/// missing components are appended. The caller must operate on
/// [`WriteTarget::path`], never on the raw string, so what was checked is
/// what is touched.
pub fn check_write(path: &str, prefixes: &[PathBuf]) -> Result<WriteTarget, ReadDenied> {
    resolve_write(path, prefixes, true)
}

/// [`check_write`] for an operation on the directory entry itself
/// (`remove`): when the last component is a symlink, the link is the
/// target, not what it points to. The link's directory must be granted.
pub fn check_write_entry(path: &str, prefixes: &[PathBuf]) -> Result<WriteTarget, ReadDenied> {
    resolve_write(path, prefixes, false)
}

fn resolve_write(
    path: &str,
    prefixes: &[PathBuf],
    follow_last: bool,
) -> Result<WriteTarget, ReadDenied> {
    if path.is_empty() || path.contains('\0') {
        return Err(ReadDenied::NotFound(path.to_string()));
    }
    if prefixes.is_empty() {
        return Err(ReadDenied::Denied(path.to_string()));
    }
    let lexical = absolute_lexical(Path::new(path));
    let denied = || ReadDenied::Denied(path.to_string());
    let mut existing = lexical.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut link = false;
    if !follow_last && std::fs::symlink_metadata(&lexical).is_ok_and(|m| m.file_type().is_symlink())
    {
        tail.push(existing.file_name().ok_or_else(denied)?.to_owned());
        existing.pop();
        link = true;
    }
    while std::fs::symlink_metadata(&existing).is_err() {
        let name = existing.file_name().ok_or_else(denied)?.to_owned();
        tail.push(name);
        if !existing.pop() {
            return Err(denied());
        }
    }
    // A dangling symlink fails here: refuse rather than write through it.
    let mut resolved = std::fs::canonicalize(&existing).map_err(|_| denied())?;
    for name in tail.iter().rev() {
        resolved.push(name);
    }
    if !prefixes.iter().any(|p| resolved.starts_with(p)) {
        return Err(denied());
    }
    Ok(WriteTarget {
        is_prefix: prefixes.iter().any(|p| &resolved == p),
        path: resolved,
        missing: tail.len() - usize::from(link),
    })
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

    fn host(h: &str) -> url::Host<String> {
        url::Host::parse(h).unwrap()
    }

    #[test]
    fn net_grants_are_exact_hosts_and_ports() {
        let mut g = Grants::default();
        g.add_net_host("API.Example.com").unwrap();
        fn d(h: &str) -> url::Host<&str> {
            url::Host::Domain(h)
        }
        assert!(g.net_allowed(&d("api.example.com"), 443));
        assert!(g.net_allowed(&d("API.EXAMPLE.COM"), 443));
        assert!(g.net_allowed(&d("api.example.com."), 443));
        assert!(
            !g.net_allowed(&d("api.example.com"), 8443),
            "a bare host is port 443 only"
        );
        assert!(!g.net_allowed(&d("other.example.com"), 443));
        assert!(!g.net_allowed(&d("evil-api.example.com"), 443));
        assert!(!g.net_allowed(&d("api.example.com.evil.net"), 443));
        g.add_net_host("localhost:8443").unwrap();
        assert!(g.net_allowed(&d("localhost"), 8443));
        assert!(!g.net_allowed(&d("localhost"), 443));
        for bad in [
            "",
            "https://api.example.com",
            "*.example.com",
            "a/b",
            "host:0",
            "host:99999",
            "host:x",
            "u@host",
            "[::1",
        ] {
            assert!(
                g.clone().add_net_host(bad).is_err(),
                "{bad:?} should be refused"
            );
        }
    }

    #[test]
    fn ip_literal_grants() {
        let mut g = Grants::default();
        for ok in [
            "93.184.215.14",
            "10.0.0.1:8080",
            "[2606:4700::1111]",
            "[::1]:8443",
            "2606:4700::1",
        ] {
            g.add_net_host(ok).unwrap();
        }
        assert_eq!(
            g.net[0],
            NetGrant {
                host: host("93.184.215.14"),
                port: 443
            }
        );
        assert_eq!(
            g.net[1],
            NetGrant {
                host: host("10.0.0.1"),
                port: 8080
            }
        );
        assert_eq!(
            g.net[3],
            NetGrant {
                host: host("[::1]"),
                port: 8443
            }
        );
        assert_eq!(
            g.net[4],
            NetGrant {
                host: host("[2606:4700::1]"),
                port: 443
            }
        );
        assert!(g.net_allowed(&url::Host::Ipv4("93.184.215.14".parse().unwrap()), 443));
        assert!(!g.net_allowed(&url::Host::Ipv4("93.184.215.15".parse().unwrap()), 443));
        assert!(g.net_allowed(&url::Host::Ipv6("::1".parse().unwrap()), 8443));
        // An IP grant does not cover a name that resolves to it.
        assert!(!g.net_allowed(&url::Host::Domain("localhost"), 8443));
    }

    #[test]
    fn private_hosts_are_bare_names_matched_case_and_dot_insensitively() {
        let mut g = Grants::default();
        g.add_private_host("Printer.Local.").unwrap();
        g.add_private_host("metadata.google.internal").unwrap();
        assert_eq!(
            g.private_hosts,
            vec!["printer.local", "metadata.google.internal"]
        );
        for bad in [
            "",
            "printer.local:443",
            "https://printer.local",
            "10.0.0.1",
            "[::1]",
            "*.local",
        ] {
            assert!(g.add_private_host(bad).is_err(), "{bad}");
        }
        assert!(private_name_listed(&g.private_hosts, "PRINTER.local."));
        assert!(!private_name_listed(&g.private_hosts, "api.example.com"));
        let o = GrantOverrides {
            private_hosts: Some(vec![]),
            ..Default::default()
        };
        assert!(o.apply(&g).private_hosts.is_empty());
        assert_eq!(
            GrantOverrides::default().apply(&g).private_hosts,
            g.private_hosts
        );
    }

    #[test]
    fn internal_local_digit_and_idn_hosts_are_grantable() {
        let mut g = Grants::default();
        for h in [
            "metadata.google.internal",
            "printer.local",
            "svc.cluster.internal:8443",
            "1password.com",
            "3m.example",
            "example.xn--p1ai",
            "bücher.example",
            "api.example.com.",
        ] {
            g.add_net_host(h).unwrap_or_else(|e| panic!("{h}: {e}"));
        }
        let d = |h| url::Host::Domain(h);
        assert!(g.net_allowed(&d("metadata.google.internal"), 443));
        assert!(g.net_allowed(&d("printer.local"), 443));
        assert!(g.net_allowed(&d("svc.cluster.internal"), 8443));
        assert!(g.net_allowed(&d("1password.com"), 443));
        assert!(g.net_allowed(&d("example.xn--p1ai"), 443));
        // A Unicode name is stored as punycode, the form a URL host takes.
        assert!(g.net_allowed(&d("xn--bcher-kva.example"), 443));
        assert!(g.net_allowed(&d("api.example.com"), 443));
    }

    #[test]
    fn overrides_keep_or_replace_each_field() {
        let mut base = Grants::default();
        base.add_net_host("a.example").unwrap();
        base.add_env_name("TOKEN").unwrap();
        let keep = GrantOverrides::default().apply(&base);
        assert_eq!(keep, base);
        let none = GrantOverrides {
            net: Some(vec![]),
            ..Default::default()
        }
        .apply(&base);
        assert!(none.net.is_empty());
        assert_eq!(none.env_names, ["TOKEN"]);
        let mut other = Grants::default();
        other.add_net_host("b.example").unwrap();
        other.allow_private_net = true;
        assert_eq!(GrantOverrides::all(&other).apply(&base), other);
    }

    #[test]
    fn empty_grants_deny_everything() {
        let g = Grants::default();
        assert!(!g.net_allowed(&url::Host::Domain("localhost"), 443));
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
    fn write_checks_resolve_existing_parts_and_refuse_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let out = root.join("out");
        std::fs::create_dir_all(out.join("sub")).unwrap();
        std::fs::write(root.join("secret.txt"), "s").unwrap();
        std::os::unix::fs::symlink(root.join("secret.txt"), out.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&root, out.join("up")).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), out.join("dangling")).unwrap();
        let prefixes = vec![out.clone()];
        let s = |p: PathBuf| p.to_str().unwrap().to_string();

        let t = check_write(&s(out.join("new.txt")), &prefixes).unwrap();
        assert_eq!(t.path, out.join("new.txt"));
        assert_eq!(t.missing, 1);
        assert!(!t.is_prefix);
        let t = check_write(&s(out.join("a/b/c.txt")), &prefixes).unwrap();
        assert_eq!((t.path, t.missing), (out.join("a/b/c.txt"), 3));
        let t = check_write(&s(out.join("sub")), &prefixes).unwrap();
        assert_eq!(t.missing, 0);
        assert!(check_write(&s(out.clone()), &prefixes).unwrap().is_prefix);
        // `..` that stays inside is fine; one that leaves is not.
        let t = check_write(&format!("{}/sub/../x", out.display()), &prefixes).unwrap();
        assert_eq!(t.path, out.join("x"));
        for bad in [
            format!("{}/../secret.txt", out.display()),
            format!("{}/../elsewhere/new.txt", out.display()),
            s(out.join("link.txt")),
            s(out.join("up/secret.txt")),
            s(out.join("up/new.txt")),
            s(out.join("dangling")),
            s(root.join("out2/x")),
            "/etc/passwd".into(),
        ] {
            assert!(
                matches!(check_write(&bad, &prefixes), Err(ReadDenied::Denied(_))),
                "{bad} should be denied"
            );
        }
        // The entry form names the link itself, in a granted directory.
        let t = check_write_entry(&s(out.join("link.txt")), &prefixes).unwrap();
        assert_eq!((t.path, t.missing), (out.join("link.txt"), 0));
        let t = check_write_entry(&s(out.join("dangling")), &prefixes).unwrap();
        assert_eq!(t.path, out.join("dangling"));
        assert!(matches!(
            check_write_entry(&s(out.join("up/secret.txt")), &prefixes),
            Err(ReadDenied::Denied(_))
        ));
        assert!(matches!(
            check_write(&s(out.join("x")), &[]),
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
