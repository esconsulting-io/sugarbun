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
    /// Path prefixes for `sugarbun.readText` / `sugarbun.readBytes`.
    pub read_prefixes: Vec<PathBuf>,
    /// Directories and single files for the `sugarbun` write calls, as given.
    /// [`Grants::canonical_write_grants`] resolves and vets them.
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
    /// Total bytes the guest may write through `--allow-write` grants per
    /// run (per call on a warm worker), in MiB.
    pub max_write_mb: u64,
}

/// The largest `--max-body-mb`. A body travels in one frame with a u32 length.
pub const MAX_BODY_MB_LIMIT: u64 = 1024;

impl Default for Limits {
    /// 128 MiB, one CPU, 30 seconds, 1 MiB bodies, 16 MiB of writes.
    fn default() -> Self {
        Limits {
            memory_mb: 128,
            cpus: 1,
            timeout: Duration::from_secs(30),
            max_body_mb: 1,
            max_write_mb: 16,
        }
    }
}

impl Limits {
    pub fn max_write_bytes(&self) -> u64 {
        self.max_write_mb.min(MAX_BODY_MB_LIMIT) * 1024 * 1024
    }

    /// Both MiB caps must be between 1 and [`MAX_BODY_MB_LIMIT`].
    pub(crate) fn check_mib_caps(&self) -> Result<(), Error> {
        for (name, v) in [("body", self.max_body_mb), ("write", self.max_write_mb)] {
            if v == 0 || v > MAX_BODY_MB_LIMIT {
                return Err(Error::Usage(format!(
                    "the {name} cap must be between 1 and {MAX_BODY_MB_LIMIT} MiB"
                )));
            }
        }
        Ok(())
    }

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

    /// Canonical write grants. A grant that does not exist, is neither a
    /// directory nor a regular file, is too broad, or is not on an approved
    /// local filesystem is an error.
    pub fn canonical_write_grants(&self) -> Result<Vec<crate::fs_write::WriteGrant>, Error> {
        crate::fs_write::canonical_write_grants(&self.write_prefixes)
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

/// Read a regular file beneath a granted absolute prefix, without following
/// symlinks after resolving aliases to a permitted canonical path. Every
/// canonical component is opened relative to its already-open parent;
/// concurrent symlink replacement cannot redirect the final open. Files must
/// be on a local filesystem: O_NONBLOCK does not bound remote filesystem I/O.
/// `prefixes` must be canonical paths captured during trusted grant setup (as
/// returned by `Grants::canonical_read_prefixes`); noncanonical grants fail
/// closed. Linux/macOS accept only listed local data filesystem types. Even
/// local kernel I/O can stall, so callers still need bounded I/O admission.
/// Linux validates an O_PATH descriptor before opening for read. macOS lacks
/// that mechanism: grant directories must not be writable by actors able to
/// create device nodes, since opening precedes the regular-file check there.
pub fn read_bounded(
    path: &Path,
    prefixes: &[PathBuf],
    max_bytes: usize,
) -> std::io::Result<Vec<u8>> {
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let lexical = absolute_lexical(path);
    let absolute = std::fs::canonicalize(&lexical).map_err(|e| {
        if prefixes.iter().any(|p| lexical.starts_with(p)) {
            e
        } else {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read path is outside granted prefixes",
            )
        }
    })?;
    if !prefixes.iter().any(|p| absolute.starts_with(p)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read path is outside granted prefixes",
        ));
    }
    let mut file = std::fs::File::open("/")?;
    let components: Vec<_> = absolute
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n),
            _ => None,
        })
        .collect();
    for (i, component) in components.iter().enumerate() {
        let name = std::ffi::CString::new(component.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
        #[cfg(target_os = "linux")]
        let access = if i + 1 == components.len() {
            libc::O_PATH
        } else {
            libc::O_RDONLY
        };
        #[cfg(not(target_os = "linux"))]
        let access = libc::O_RDONLY;
        let flags = access
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if i + 1 < components.len() {
                libc::O_DIRECTORY
            } else {
                0
            };
        // SAFETY: the parent fd stays owned until openat returns; the new fd
        // is transferred exactly once to File. No raw fd escapes this loop.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        file = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    check_local_fs(&file)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only regular files may be read",
        ));
    }
    if metadata.len() > max_bytes as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds byte budget",
        ));
    }
    // Linux O_PATH above checks the pinned inode without executing a device
    // open handler. Reopen that owned descriptor only after it passed type,
    // filesystem and size validation; path replacement cannot change it.
    #[cfg(target_os = "linux")]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(format!("/proc/self/fd/{}", file.as_raw_fd()))?
    };
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds byte budget",
        ));
    }
    Ok(bytes)
}

/// Refuse anything but an approved local data filesystem for the open `file`.
/// Linux: ext, tmpfs, ramfs, overlay, XFS, Btrfs, ZFS, F2FS, EROFS and
/// SquashFS. macOS: APFS, HFS and tmpfs. Never proc/sys/cgroup or other
/// kernel views, NFS, or FUSE.
#[allow(unused_imports)]
pub(crate) fn check_local_fs(file: &std::fs::File) -> std::io::Result<()> {
    use std::io;
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "linux")]
    {
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut fs) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // linux/magic.h: ordinary local data filesystems only. In particular
        // no proc/sys/cgroup/debug/security/bpf kernel views, NFS, or FUSE.
        const EXT: u64 = 0xef53;
        const TMPFS: u64 = 0x01021994;
        const RAMFS: u64 = 0x858458f6;
        const OVERLAY: u64 = 0x794c7630;
        const XFS: u64 = 0x58465342;
        const BTRFS: u64 = 0x9123683e;
        const ZFS: u64 = 0x2fc12fc1;
        const F2FS: u64 = 0xf2f52010;
        const EROFS: u64 = 0xe0f5e1e2;
        const SQUASHFS: u64 = 0x73717368;
        if ![
            EXT, TMPFS, RAMFS, OVERLAY, XFS, BTRFS, ZFS, F2FS, EROFS, SQUASHFS,
        ]
        .contains(&(fs.f_type as u64))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "filesystem is not an approved local data filesystem",
            ));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut fs) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let name = unsafe { std::ffi::CStr::from_ptr(fs.f_fstypename.as_ptr()) }.to_bytes();
        if ![b"apfs".as_slice(), b"hfs".as_slice(), b"tmpfs".as_slice()].contains(&name) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "filesystem is not an approved local data filesystem",
            ));
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = file;
    Ok(())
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

#[cfg(test)]
mod bounded_read_tests {
    use super::*;
    #[test]
    fn aliases_and_concurrent_symlink_replacement_keep_grant_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("file");
        std::fs::write(&path, b"inside").unwrap();
        assert_eq!(
            read_bounded(&dir.path().join("file"), std::slice::from_ref(&root), 100).unwrap(),
            b"inside"
        );
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), b"outside").unwrap();
        let path2 = path.clone();
        let outside_path = outside.path().to_owned();
        let racing = std::thread::spawn(move || {
            for _ in 0..500 {
                let link = path2.with_extension("swap");
                std::os::unix::fs::symlink(&outside_path, &link).unwrap();
                std::fs::rename(&link, &path2).unwrap();
                std::fs::write(&link, b"inside").unwrap();
                std::fs::rename(&link, &path2).unwrap();
            }
        });
        for _ in 0..1000 {
            if let Ok(bytes) = read_bounded(&path, std::slice::from_ref(&root), 100) {
                assert_eq!(bytes, b"inside");
            }
        }
        racing.join().unwrap();
    }

    #[test]
    fn bounded_read_rejects_special_files_symlinks_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("file");
        std::fs::write(&path, b"hello").unwrap();
        assert_eq!(
            read_bounded(&path, std::slice::from_ref(&root), 5).unwrap(),
            b"hello"
        );
        assert!(read_bounded(&path, std::slice::from_ref(&root), 4).is_err());
        assert!(read_bounded(&path, &[], 100).is_err());
        let link = root.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(
            read_bounded(&link, std::slice::from_ref(&root), 100).unwrap(),
            b"hello"
        );
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(read_bounded(&link, std::slice::from_ref(&root), 100).is_err());
        let fifo = root.join("fifo");
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let start = std::time::Instant::now();
        assert!(read_bounded(&fifo, &[root], 100).is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}
