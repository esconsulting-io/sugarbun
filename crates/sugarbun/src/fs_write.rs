//! Parent-side file writes beneath `--allow-write` grants.
//!
//! The worker never writes. It asks the parent, which checks the grant and
//! does the I/O here as its own user, so ordinary OS permissions apply on top
//! of the grant. The worker's kernel policy is unchanged by any write grant.
//!
//! Paths are resolved without following any symlink: the grant is opened by
//! walking from `/` with `O_NOFOLLOW`, each directory below it is opened
//! relative to its already-open parent with `O_NOFOLLOW`, and the final
//! operation is an `*at` call on that pinned directory. A symlink anywhere
//! below a grant is refused, even one that points back inside it. `..` is
//! refused rather than normalized. Every directory written to must be on an
//! approved local filesystem (see `permissions::check_local_fs`).

use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::permissions::check_local_fs;

/// Mode of every new file. The process umask does not apply.
pub const FILE_MODE: libc::mode_t = 0o644;
/// Mode of every new directory. The process umask does not apply.
pub const DIR_MODE: libc::mode_t = 0o755;

/// What a write grant names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {
    /// The directory and everything beneath it.
    Dir,
    /// Exactly this regular file: overwrite only (append and insertLines
    /// later). Nothing that changes its directory.
    File,
}

/// One vetted, canonical write grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGrant {
    pub path: PathBuf,
    pub kind: GrantKind,
}

/// One write the guest asked for. The data, if any, travels in the frame body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WriteOp {
    /// A new regular file. Fails if the path exists.
    Create,
    /// Atomically replace a regular file, or create it.
    Overwrite,
    /// A directory; with `recursive`, every missing parent too.
    Mkdir { recursive: bool },
    /// Append to a regular file in place, creating it if missing.
    Append,
    /// Insert UTF-8 text before 1-based `line`. Needs a read grant too.
    Insert { line: u64 },
    /// Delete a file, symlink or empty directory; with `recursive`, a tree.
    Remove { recursive: bool },
    /// Rename or move within directory grants.
    Rename { to: String, overwrite: bool },
}

const FILE_GRANT_ONLY: &str = "a single-file write grant allows only overwrite, append and insertLines on that file; grant its directory to change entries";

/// At most this many write operations per run (or warm call). A recursive
/// remove counts each entry it deletes.
pub const MAX_WRITE_OPS_PER_RUN: u64 = 1024;

/// Deepest level below its grant that a write path may name, and the deepest
/// nesting a recursive remove descends into. Every tree the guest can build
/// is therefore one it can also remove.
pub const MAX_DEPTH: usize = 64;

/// Longest write path, in bytes. Longer paths are refused before any work.
const MAX_PATH_BYTES: usize = 4096;

/// Per-run write budget: operation count and total bytes of data written.
#[derive(Debug)]
pub struct WriteBudget {
    ops: AtomicU64,
    bytes: AtomicU64,
    max_bytes: u64,
}

impl WriteBudget {
    pub fn new(max_bytes: u64) -> Self {
        WriteBudget {
            ops: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            max_bytes,
        }
    }

    fn take_op(&self) -> io::Result<()> {
        self.ops
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_WRITE_OPS_PER_RUN).then_some(n + 1)
            })
            .map(|_| ())
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::QuotaExceeded,
                    format!("write budget exhausted: at most {MAX_WRITE_OPS_PER_RUN} write operations per run"),
                )
            })
    }

    fn take_bytes(&self, n: usize) -> io::Result<()> {
        let max = self.max_bytes;
        self.bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(n as u64).filter(|t| *t <= max)
            })
            .map(|_| ())
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::QuotaExceeded,
                    format!(
                        "write budget exhausted: at most {} MiB written per run (max_write_mb)",
                        max / (1024 * 1024)
                    ),
                )
            })
    }
}

/// Everything a run's writes are checked against. Shared by the run's write
/// threads.
#[derive(Debug)]
pub struct WriteScope {
    pub grants: Vec<WriteGrant>,
    /// Canonical read prefixes: `insertLines` needs the file to be readable.
    pub read_prefixes: Vec<PathBuf>,
    /// Largest file `insertLines` will read or produce (the body cap).
    pub max_file_bytes: usize,
    pub budget: WriteBudget,
}

/// System trees no write grant may name or fall under.
const SYSTEM_TREES: &[&str] = &[
    "/etc",
    "/usr",
    "/bin",
    "/sbin",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/var/lib",
    "/var/log",
    "/opt",
    "/System",
    "/Library",
    "/Applications",
    "/private/etc",
    "/private/var/db",
    // macOS resolves /var to /private/var, so the /var entries above never
    // match a canonical macOS path on their own.
    "/private/var/log",
    "/private/var/root",
    "/private/var/run",
    "/private/var/spool",
    "/private/var/mail",
    "/root",
    "/run",
    "/var/run",
    "/var/spool",
    "/var/mail",
    "/nix",
];

/// Directories that hold whole disks or other users' trees. Each one, and
/// every directory up to `levels` below it, is refused; deeper is allowed.
/// `/private/var/folders/xx/yyyy` is one user's temp and cache area, so only
/// its own subdirectories (such as `T/job`) may be granted.
const CONTAINER_ROOTS: &[(&str, usize)] = &[
    ("/Volumes", 1),
    ("/mnt", 1),
    ("/media", 2),
    ("/home", 1),
    ("/Users", 1),
    ("/private/var/folders", 2),
];

/// The places a write grant may not cover. Injected so tests do not depend on
/// the test process's own home, working directory or executable.
#[derive(Debug, Clone, Default)]
pub(crate) struct Refusals {
    /// `$HOME` and the account's home from the password database, when they
    /// differ. Both are refused so an unset or edited `$HOME` loses nothing.
    pub homes: Vec<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub exe_dir: Option<PathBuf>,
}

/// The effective user's home directory from the password database.
fn passwd_home() -> Option<PathBuf> {
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: every pointer refers to a live, writable buffer of the size
    // given; `pw_dir` points into `buf`, which outlives the copy below.
    let r = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut pw,
            buf.as_mut_ptr(),
            buf.len(),
            &mut out,
        )
    };
    if r != 0 || out.is_null() || pw.pw_dir.is_null() {
        return None;
    }
    let dir = unsafe { CStr::from_ptr(pw.pw_dir) }.to_bytes();
    (!dir.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(dir)))
}

impl Refusals {
    pub(crate) fn current() -> Self {
        let canon = |p: Option<PathBuf>| p.and_then(|p| std::fs::canonicalize(p).ok());
        let mut homes: Vec<PathBuf> = [
            canon(std::env::var_os("HOME").map(PathBuf::from)),
            canon(passwd_home()),
        ]
        .into_iter()
        .flatten()
        .collect();
        homes.dedup();
        Refusals {
            homes,
            cwd: canon(std::env::current_dir().ok()),
            exe_dir: canon(
                std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(Path::to_path_buf)),
            ),
        }
    }

    /// Why the canonical path `p` is too broad for a write grant, if it is.
    pub(crate) fn refusal(&self, p: &Path) -> Option<&'static str> {
        let normal: Vec<&OsStr> = p
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n),
                _ => None,
            })
            .collect();
        if normal.len() <= 1 || p == Path::new("/private/tmp") || p == Path::new("/private/var") {
            return Some("too broad; grant a directory at least two levels below /");
        }
        if SYSTEM_TREES.iter().any(|s| p.starts_with(s)) || normal[0].as_bytes().starts_with(b"lib")
        {
            return Some("is a system directory");
        }
        for (root, levels) in CONTAINER_ROOTS {
            if let Ok(below) = p.strip_prefix(root)
                && below.components().count() <= *levels
            {
                return Some(
                    "too broad: it holds whole disks or other users' files; grant a directory further down",
                );
            }
        }
        if self.homes.iter().any(|h| h.starts_with(p)) {
            return Some("covers the home directory; grant a directory inside it");
        }
        if self
            .cwd
            .as_deref()
            .is_some_and(|c| c != p && c.starts_with(p))
        {
            return Some("is a parent of the working directory");
        }
        if self.exe_dir.as_deref().is_some_and(|e| e.starts_with(p)) {
            return Some("contains the sugarbun executable");
        }
        None
    }
}

/// Canonicalize and vet raw `--allow-write` paths.
pub fn canonical_write_grants(raw: &[PathBuf]) -> Result<Vec<WriteGrant>, Error> {
    vet_grants(raw, &Refusals::current())
}

pub(crate) fn vet_grants(raw: &[PathBuf], refusals: &Refusals) -> Result<Vec<WriteGrant>, Error> {
    let mut out: Vec<WriteGrant> = Vec::with_capacity(raw.len());
    for p in raw {
        let usage = |why: &dyn std::fmt::Display| {
            Error::Usage(format!("--allow-write={}: {why}", p.display()))
        };
        let path = std::fs::canonicalize(p).map_err(|e| usage(&e))?;
        let meta = std::fs::metadata(&path).map_err(|e| usage(&e))?;
        let kind = if meta.is_dir() {
            GrantKind::Dir
        } else if meta.is_file() {
            GrantKind::File
        } else {
            return Err(usage(&"must be a directory or a regular file"));
        };
        if let Some(why) = refusals.refusal(&path) {
            return Err(usage(&why));
        }
        let dir = match kind {
            GrantKind::Dir => path.clone(),
            GrantKind::File => path.parent().map(Path::to_path_buf).unwrap_or_default(),
        };
        let fd = open_dir_path(&dir).map_err(|e| usage(&e))?;
        check_local_fs(&fd).map_err(|e| usage(&e))?;
        let g = WriteGrant { path, kind };
        if !out.contains(&g) {
            out.push(g);
        }
    }
    Ok(out)
}

/// Perform one write within `scope`. Returns the file's line count after
/// `insertLines`, and `None` for every other operation.
pub fn perform(
    op: &WriteOp,
    path: &str,
    data: &[u8],
    scope: &WriteScope,
) -> io::Result<Option<u64>> {
    let target = resolve(path, &scope.grants)?;
    scope.budget.take_op()?;
    match op {
        WriteOp::Create => {
            scope.budget.take_bytes(data.len())?;
            let (dir, name) = target.entry(false)?;
            let name = name.ok_or_else(|| exists("the path is a granted directory"))?;
            create_new(&dir, &name, data, FILE_MODE).map(|()| None)
        }
        WriteOp::Overwrite => {
            scope.budget.take_bytes(data.len())?;
            let (dir, name) = target.file_entry()?;
            overwrite(&dir, &name, data).map(|()| None)
        }
        WriteOp::Mkdir { recursive } => mkdir(&target, *recursive, &scope.budget).map(|()| None),
        WriteOp::Append => {
            scope.budget.take_bytes(data.len())?;
            let (dir, name) = target.file_entry()?;
            append(&dir, &name, data).map(|()| None)
        }
        WriteOp::Insert { line } => {
            match crate::permissions::check_read(path, &scope.read_prefixes) {
                Ok(_) => {}
                Err(crate::permissions::ReadDenied::NotFound(_)) => {
                    return Err(io::Error::new(io::ErrorKind::NotFound, "no such file"));
                }
                Err(crate::permissions::ReadDenied::Denied(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "insertLines needs --allow-read as well as --allow-write",
                    ));
                }
            }
            scope.budget.take_bytes(data.len())?;
            let text = std::str::from_utf8(data).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "text must be valid UTF-8")
            })?;
            let (dir, name) = target.file_entry()?;
            insert_lines(&dir, &name, *line, text, scope.max_file_bytes).map(Some)
        }
        WriteOp::Remove { recursive } => {
            let (dir, name) = target.entry(false)?;
            let name = name.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "a granted directory itself cannot be removed",
                )
            })?;
            remove(&dir, &name, *recursive, &scope.budget).map(|()| None)
        }
        WriteOp::Rename { to, overwrite } => {
            let (from_dir, from_name) = target.entry(false)?;
            let to_target = resolve(to, &scope.grants)?;
            let (to_dir, to_name) = to_target.entry(false)?;
            let (Some(from_name), Some(to_name)) = (from_name, to_name) else {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "a granted directory itself cannot be renamed or replaced",
                ));
            };
            rename(&from_dir, &from_name, &to_dir, &to_name, *overwrite).map(|()| None)
        }
    }
}

/// A guest path matched to the grant that covers it.
struct Target<'g> {
    grant: &'g WriteGrant,
    /// Components below the grant. Empty for the grant itself.
    rel: Vec<OsString>,
}

fn resolve<'g>(path: &str, grants: &'g [WriteGrant]) -> io::Result<Target<'g>> {
    if path.is_empty() || path.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path must be a non-empty string without NUL",
        ));
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("write paths may be at most {MAX_PATH_BYTES} bytes"),
        ));
    }
    let p = Path::new(path);
    let mut abs = if p.is_absolute() {
        PathBuf::from("/")
    } else {
        std::env::current_dir()?
    };
    for c in p.components() {
        match c {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(n) => abs.push(n),
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "write paths may not contain '..'",
                ));
            }
        }
    }
    let (grant, rel) = lexical_match(&abs, grants)
        .or_else(|| alias_match(&abs, grants))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "write path is outside granted paths",
            )
        })?;
    if rel.len() > MAX_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("write paths may be at most {MAX_DEPTH} levels below their grant"),
        ));
    }
    Ok(Target { grant, rel })
}

/// The most specific grant that `abs` names as written, and the components
/// below it.
fn lexical_match<'g>(
    abs: &Path,
    grants: &'g [WriteGrant],
) -> Option<(&'g WriteGrant, Vec<OsString>)> {
    let grant = grants
        .iter()
        .filter(|g| match g.kind {
            GrantKind::Dir => abs.starts_with(&g.path),
            GrantKind::File => abs == g.path,
        })
        .max_by_key(|g| g.path.components().count())?;
    let rel = abs
        .strip_prefix(&grant.path)
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_owned())
        .collect();
    Some((grant, rel))
}

/// For a path that reaches a grant through an alias above it (macOS `/tmp`
/// is `/private/tmp`, or a symlinked working directory), the grant and the
/// components below it. Only a prefix that resolves to a grant itself
/// counts, so a symlink below a grant is still refused when the walk reaches
/// it. Grants are canonical, so the lexical match covers every other case.
/// At most `MAX_DEPTH + 1` prefixes are resolved.
fn alias_match<'g>(
    abs: &Path,
    grants: &'g [WriteGrant],
) -> Option<(&'g WriteGrant, Vec<OsString>)> {
    let comps: Vec<&OsStr> = abs
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n),
            _ => None,
        })
        .collect();
    let n = comps.len();
    let prefix = |k: usize| -> PathBuf {
        let mut p = PathBuf::from("/");
        p.extend(&comps[..k]);
        p
    };
    for k in (n.saturating_sub(MAX_DEPTH).max(1)..=n).rev() {
        let Ok(canon) = std::fs::canonicalize(prefix(k)) else {
            continue;
        };
        if let Some(g) = grants
            .iter()
            .find(|g| g.kind == GrantKind::Dir && g.path == canon)
        {
            return Some((g, comps[k..].iter().map(|c| c.to_os_string()).collect()));
        }
        if k + 1 == n
            && let Some(g) = grants.iter().find(|g| {
                g.kind == GrantKind::File
                    && g.path.parent() == Some(canon.as_path())
                    && g.path.file_name() == Some(comps[n - 1])
            })
        {
            return Some((g, Vec::new()));
        }
    }
    None
}

impl Target<'_> {
    /// The pinned directory and name of a file target, admitting single-file
    /// grants. A granted directory itself is not a file.
    fn file_entry(&self) -> io::Result<(File, OsString)> {
        let (dir, name) = self.entry(true)?;
        let name = name.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path is a granted directory, not a file",
            )
        })?;
        Ok((dir, name))
    }

    /// The pinned parent directory of the target and its final name. `None`
    /// for the name means the target is a granted directory itself.
    /// `file_grant_ok` admits single-file grants (replacing the file).
    fn entry(&self, file_grant_ok: bool) -> io::Result<(File, Option<OsString>)> {
        let (dir, name) = match self.grant.kind {
            GrantKind::File if !file_grant_ok => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    FILE_GRANT_ONLY,
                ));
            }
            GrantKind::File => {
                let parent = self.grant.path.parent().unwrap_or(Path::new("/"));
                let name = self.grant.path.file_name().map(OsStr::to_owned);
                (open_dir_path(parent)?, name)
            }
            GrantKind::Dir => {
                let mut dir = open_dir_path(&self.grant.path)?;
                let Some((last, parents)) = self.rel.split_last() else {
                    return Ok((dir, None));
                };
                for c in parents {
                    dir = open_subdir(&dir, c)?;
                }
                (dir, Some(last.clone()))
            }
        };
        check_local_fs(&dir)?;
        Ok((dir, name))
    }
}

fn cstr(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))
}

fn exists(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, msg.to_string())
}

fn symlink_refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "symlinks are not followed below a write grant",
    )
}

/// `fstatat` without following a final symlink. `Ok(None)` when absent.
fn lstat_at(dir: &File, name: &CStr) -> io::Result<Option<libc::stat>> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `dir` is an open fd, `name` is NUL-terminated, `st` is writable.
    let r = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if r == 0 {
        return Ok(Some(st));
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::NotFound {
        Ok(None)
    } else {
        Err(e)
    }
}

fn is_type(st: &libc::stat, ty: libc::mode_t) -> bool {
    st.st_mode & libc::S_IFMT == ty
}

/// Open `name` in `parent` as a directory, refusing a symlink.
fn open_subdir(parent: &File, name: &OsStr) -> io::Result<File> {
    let c = cstr(name)?;
    let flags =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: the parent fd stays open until openat returns; the new fd is
    // transferred exactly once to File.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), c.as_ptr(), flags) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        if let Ok(Some(st)) = lstat_at(parent, &c)
            && is_type(&st, libc::S_IFLNK)
        {
            return Err(symlink_refused());
        }
        return Err(e);
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Open an absolute directory path by walking from `/` without following
/// symlinks. Grant paths are canonical, so a symlink here means the tree
/// changed after the grant was set up: fail closed.
fn open_dir_path(abs: &Path) -> io::Result<File> {
    let mut dir = File::open("/")?;
    for c in abs.components() {
        if let Component::Normal(n) = c {
            dir = open_subdir(&dir, n)?;
        }
    }
    Ok(dir)
}

fn set_mode(f: &File, mode: libc::mode_t) -> io::Result<()> {
    // SAFETY: plain syscall on an owned fd.
    if unsafe { libc::fchmod(f.as_raw_fd(), mode) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn unlink_at(dir: &File, name: &CStr) {
    // SAFETY: plain syscall; best-effort cleanup.
    unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
}

/// Create `name` exclusively and fill it. `O_EXCL` never opens an existing
/// entry, so a symlink, FIFO, device or hard link there is `AlreadyExists`.
/// The file is removed again if anything after creation fails.
fn create_new(dir: &File, name: &OsStr, data: &[u8], mode: libc::mode_t) -> io::Result<()> {
    let c = cstr(name)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: as in open_subdir. The mode is a variadic int.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), flags, mode as libc::c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    let filled = set_mode(&file, mode)
        .and_then(|()| file.write_all(data))
        .and_then(|()| file.sync_all());
    if filled.is_err() {
        unlink_at(dir, &c);
    }
    filled
}

/// Replace `name` atomically: write a sibling temp file, then rename it over
/// the target. A reader sees the old file or the new one, never a mix, and a
/// hard link to the old inode (perhaps from outside the grant) is untouched.
/// The existing file's read/write/execute bits carry over; setuid, setgid,
/// sticky and ownership do not.
///
/// A rename only needs write access to the directory, so an existing file
/// is first opened for writing (without truncating it): the kernel's own
/// check then refuses a read-only, immutable or append-only file, or one the
/// parent may not write, exactly as an in-place write would.
fn overwrite(dir: &File, name: &OsStr, data: &[u8]) -> io::Result<()> {
    let c = cstr(name)?;
    let mode = match lstat_at(dir, &c)? {
        None => FILE_MODE,
        Some(st) if is_type(&st, libc::S_IFREG) => {
            drop(open_regular(dir, name, libc::O_WRONLY)?);
            st.st_mode & 0o777
        }
        Some(st) if is_type(&st, libc::S_IFLNK) => return Err(symlink_refused()),
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only regular files may be overwritten",
            ));
        }
    };
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut name_bytes = name.as_bytes();
    // Keep the temp name within NAME_MAX whatever the target's length.
    if name_bytes.len() > 200 {
        name_bytes = &name_bytes[..200];
    }
    let mut attempts = 0;
    let tmp = loop {
        let mut t = b".".to_vec();
        t.extend_from_slice(name_bytes);
        t.extend_from_slice(
            format!(
                ".sugarbun-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            )
            .as_bytes(),
        );
        let t = OsString::from(OsStr::from_bytes(&t));
        match create_new(dir, &t, data, mode) {
            Ok(()) => break t,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempts < 8 => attempts += 1,
            Err(e) => return Err(e),
        }
    };
    let tc = cstr(&tmp)?;
    // SAFETY: both names are relative to the same pinned directory fd.
    let r = unsafe { libc::renameat(dir.as_raw_fd(), tc.as_ptr(), dir.as_raw_fd(), c.as_ptr()) };
    if r != 0 {
        let e = io::Error::last_os_error();
        unlink_at(dir, &tc);
        return Err(e);
    }
    Ok(())
}

/// Each directory created takes one write operation; `perform` has already
/// taken the first.
fn mkdir(target: &Target<'_>, recursive: bool, budget: &WriteBudget) -> io::Result<()> {
    if target.grant.kind == GrantKind::File {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            FILE_GRANT_ONLY,
        ));
    }
    let mut dir = open_dir_path(&target.grant.path)?;
    if target.rel.is_empty() {
        return if recursive {
            Ok(())
        } else {
            Err(exists("the directory already exists"))
        };
    }
    let n = target.rel.len();
    let mut first_create = true;
    for (i, c) in target.rel.iter().enumerate() {
        let last = i + 1 == n;
        match open_subdir(&dir, c) {
            Ok(d) if last && !recursive => {
                drop(d);
                return Err(exists("the directory already exists"));
            }
            Ok(d) => dir = d,
            Err(e) if e.kind() == io::ErrorKind::NotFound && (recursive || last) => {
                check_local_fs(&dir)?;
                if !std::mem::take(&mut first_create) {
                    budget.take_op()?;
                }
                let cs = cstr(c)?;
                // SAFETY: plain syscall relative to a pinned directory fd.
                let created = unsafe { libc::mkdirat(dir.as_raw_fd(), cs.as_ptr(), DIR_MODE) } == 0;
                if !created {
                    let e = io::Error::last_os_error();
                    // Lost a race to another creator: fine only when recursive.
                    if e.kind() != io::ErrorKind::AlreadyExists || (last && !recursive) {
                        return Err(e);
                    }
                }
                let d = open_subdir(&dir, c)?;
                if created {
                    set_mode(&d, DIR_MODE)?;
                }
                dir = d;
            }
            Err(e) if last => {
                // An existing non-directory at the final name.
                if let Ok(cs) = cstr(c)
                    && let Ok(Some(st)) = lstat_at(&dir, &cs)
                    && !is_type(&st, libc::S_IFLNK)
                {
                    return Err(exists("a file already exists at that path"));
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn not_regular() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "only regular files may be changed",
    )
}

/// Open an existing regular file `name` in `dir` with `flags` (an access
/// mode plus extras), never following a symlink and never opening a device
/// or FIFO: Linux pins the inode with `O_PATH`, checks it, then reopens the
/// checked inode. Elsewhere the non-blocking open precedes the type check,
/// as for reads. Returns the file and its metadata.
/// The symlink error for a link, the not-a-regular-file error for anything
/// else that is not a regular file.
fn refuse_irregular(st: &libc::stat) -> io::Result<()> {
    if is_type(st, libc::S_IFLNK) {
        return Err(symlink_refused());
    }
    if !is_type(st, libc::S_IFREG) {
        return Err(not_regular());
    }
    Ok(())
}

fn open_regular(dir: &File, name: &OsStr, flags: libc::c_int) -> io::Result<(File, libc::stat)> {
    let c = cstr(name)?;
    #[cfg(target_os = "linux")]
    let first = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let first = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // Without O_PATH the open below is a real open, so refuse FIFOs and
    // devices before touching them. The fstat after the open still decides.
    #[cfg(not(target_os = "linux"))]
    if let Some(st) = lstat_at(dir, &c)? {
        refuse_irregular(&st)?;
    }
    // SAFETY: as in open_subdir.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), first) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        if let Ok(Some(st)) = lstat_at(dir, &c) {
            refuse_irregular(&st)?;
        }
        return Err(e);
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: plain syscall on an owned fd.
    if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // Linux O_PATH|O_NOFOLLOW opens a symlink itself rather than failing.
    refuse_irregular(&st)?;
    #[cfg(target_os = "linux")]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        let mut o = std::fs::OpenOptions::new();
        if flags & libc::O_ACCMODE == libc::O_RDONLY {
            o.read(true);
        } else {
            o.write(true);
        }
        o.custom_flags((flags & !libc::O_ACCMODE) | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(format!("/proc/self/fd/{}", file.as_raw_fd()))?
    };
    Ok((file, st))
}

/// Append in place. A file with more than one hard link is refused: writing
/// to the shared inode would change a file that may be outside the grant.
fn append(dir: &File, name: &OsStr, data: &[u8]) -> io::Result<()> {
    let c = cstr(name)?;
    if lstat_at(dir, &c)?.is_none() {
        match create_new(dir, name, data, FILE_MODE) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            other => return other,
        }
    }
    let (mut file, st) = open_regular(dir, name, libc::O_WRONLY | libc::O_APPEND)?;
    if st.st_nlink != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "files with more than one hard link cannot be appended to",
        ));
    }
    file.write_all(data)?;
    file.sync_all()
}

/// The 1-based line positions and line ending of UTF-8 `content`, and the
/// result of inserting `text` before `line`. Returns the new content and its
/// line count.
fn splice_lines(content: &str, line: u64, text: &str) -> io::Result<(String, u64)> {
    let first_nl = content.find('\n');
    let eol = match first_nl {
        Some(i) if i > 0 && content.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    };
    // Byte offset at which each line starts.
    let mut starts = Vec::new();
    if !content.is_empty() {
        starts.push(0);
        for (i, b) in content.bytes().enumerate() {
            if b == b'\n' && i + 1 < content.len() {
                starts.push(i + 1);
            }
        }
    }
    let n = starts.len() as u64;
    if line == 0 || line > n + 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "line must be between 1 and {} for a file of {n} lines",
                n + 1
            ),
        ));
    }
    let body = text
        .strip_suffix('\n')
        .map(|t| t.strip_suffix('\r').unwrap_or(t))
        .unwrap_or(text);
    let new_lines: Vec<&str> = body
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut block = new_lines.join(eol);
    block.push_str(eol);
    let mut out = String::with_capacity(content.len() + block.len() + eol.len());
    if line <= n {
        let at = starts[(line - 1) as usize];
        out.push_str(&content[..at]);
        out.push_str(&block);
        out.push_str(&content[at..]);
    } else {
        out.push_str(content);
        if !content.is_empty() && !content.ends_with('\n') {
            out.push_str(eol);
        }
        out.push_str(&block);
    }
    Ok((out, n + new_lines.len() as u64))
}

fn insert_lines(
    dir: &File,
    name: &OsStr,
    line: u64,
    text: &str,
    max_bytes: usize,
) -> io::Result<u64> {
    use std::io::Read;
    let too_big = || {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("insertLines works on files up to {max_bytes} bytes (max_body_mb)"),
        )
    };
    let (file, st) = open_regular(dir, name, libc::O_RDONLY)?;
    if st.st_size as u64 > max_bytes as u64 {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(too_big());
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "file is not valid UTF-8; insertLines works on text files",
        )
    })?;
    let (out, lines) = splice_lines(&content, line, text)?;
    if out.len() > max_bytes {
        return Err(too_big());
    }
    overwrite(dir, name, out.as_bytes())?;
    Ok(lines)
}

fn rmdir_at(dir: &File, name: &CStr) -> io::Result<()> {
    // SAFETY: plain syscall relative to a pinned directory fd.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn unlink_file_at(dir: &File, name: &CStr) -> io::Result<()> {
    // SAFETY: plain syscall relative to a pinned directory fd. Never follows
    // a symlink: the link itself is removed.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Entry names of an open directory, without `.` and `..`.
fn list_dir(dir: &File) -> io::Result<Vec<OsString>> {
    // fdopendir takes ownership of its fd: give it a duplicate.
    // SAFETY: plain syscalls; the DIR stream is closed exactly once.
    let fd = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    let mut names = Vec::new();
    loop {
        let ent = unsafe { libc::readdir(stream) };
        if ent.is_null() {
            break;
        }
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) }.to_bytes();
        if name != b"." && name != b".." {
            names.push(OsStr::from_bytes(name).to_owned());
        }
    }
    unsafe { libc::closedir(stream) };
    Ok(names)
}

/// Which mount an open directory is on: its device and, where the kernel
/// reports it, its mount ID. Two bind mounts of one filesystem share a
/// device but not a mount ID; Btrfs subvolumes are the reverse.
#[derive(Debug, Clone, Copy)]
struct MountKey {
    dev: u64,
    mnt_id: Option<u64>,
}

impl MountKey {
    fn of(dir: &File) -> io::Result<MountKey> {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: plain syscall on an owned fd.
        if unsafe { libc::fstat(dir.as_raw_fd(), &mut st) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(MountKey {
            dev: st.st_dev as u64,
            mnt_id: mount_id(dir),
        })
    }

    fn same_mount(&self, other: &MountKey) -> bool {
        match (self.mnt_id, other.mnt_id) {
            (Some(a), Some(b)) => a == b,
            _ => self.dev == other.dev,
        }
    }
}

#[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "android"))]
fn mount_id(dir: &File) -> Option<u64> {
    let mut stx: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: an empty path with AT_EMPTY_PATH describes the open fd itself.
    let r = unsafe {
        libc::statx(
            dir.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            libc::STATX_MNT_ID,
            &mut stx,
        )
    };
    (r == 0 && stx.stx_mask & libc::STATX_MNT_ID != 0).then_some(stx.stx_mnt_id)
}

#[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "android")))]
fn mount_id(_dir: &File) -> Option<u64> {
    None
}

/// Remove everything inside the directory `name` (opened without following
/// symlinks), depth first. Each removed entry takes one write operation.
/// Like `rm --one-file-system`, it never descends into another mount: a
/// directory on a different mount than `mount` stops the removal.
fn empty_tree(
    parent: &File,
    name: &OsStr,
    depth: usize,
    mount: &MountKey,
    budget: &WriteBudget,
) -> io::Result<()> {
    if depth >= MAX_DEPTH {
        return Err(io::Error::other(format!(
            "directory tree is deeper than {MAX_DEPTH} levels"
        )));
    }
    let dir = open_subdir(parent, name)?;
    if !MountKey::of(&dir)?.same_mount(mount) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a recursive remove does not cross into another mounted filesystem",
        ));
    }
    check_local_fs(&dir)?;
    for child in list_dir(&dir)? {
        budget.take_op()?;
        let c = cstr(&child)?;
        match lstat_at(&dir, &c)? {
            None => {}
            Some(st) if is_type(&st, libc::S_IFDIR) => {
                empty_tree(&dir, &child, depth + 1, mount, budget)?;
                rmdir_at(&dir, &c)?;
            }
            Some(_) => unlink_file_at(&dir, &c)?,
        }
    }
    Ok(())
}

fn remove(dir: &File, name: &OsStr, recursive: bool, budget: &WriteBudget) -> io::Result<()> {
    let c = cstr(name)?;
    let st = lstat_at(dir, &c)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file or directory"))?;
    if !is_type(&st, libc::S_IFDIR) {
        return unlink_file_at(dir, &c);
    }
    match rmdir_at(dir, &c) {
        Err(e) if recursive && e.kind() == io::ErrorKind::DirectoryNotEmpty => {
            empty_tree(dir, name, 0, &MountKey::of(dir)?, budget)?;
            rmdir_at(dir, &c)
        }
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Err(io::Error::new(
            io::ErrorKind::DirectoryNotEmpty,
            "directory not empty; pass { recursive: true }",
        )),
        other => other,
    }
}

fn rename(
    from_dir: &File,
    from: &OsStr,
    to_dir: &File,
    to: &OsStr,
    overwrite: bool,
) -> io::Result<()> {
    let (fc, tc) = (cstr(from)?, cstr(to)?);
    if lstat_at(from_dir, &fc)?.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no such file or directory",
        ));
    }
    let (fd, td) = (from_dir.as_raw_fd(), to_dir.as_raw_fd());
    // SAFETY: plain syscalls; both names are relative to pinned directory fds.
    let r = if overwrite {
        unsafe { libc::renameat(fd, fc.as_ptr(), td, tc.as_ptr()) }
    } else {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let r = unsafe {
            libc::renameat2(
                fd,
                fc.as_ptr(),
                td,
                tc.as_ptr(),
                libc::RENAME_NOREPLACE as libc::c_uint,
            )
        };
        #[cfg(target_os = "macos")]
        let r = unsafe { libc::renameatx_np(fd, fc.as_ptr(), td, tc.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
        let r = {
            if lstat_at(to_dir, &tc)?.is_some() {
                return Err(exists("the destination already exists"));
            }
            unsafe { libc::renameat(fd, fc.as_ptr(), td, tc.as_ptr()) }
        };
        r
    };
    if r != 0 {
        let e = io::Error::last_os_error();
        return Err(match e.kind() {
            io::ErrorKind::AlreadyExists => {
                exists("the destination already exists; pass { overwrite: true }")
            }
            io::ErrorKind::CrossesDevices => {
                io::Error::new(io::ErrorKind::CrossesDevices, "cross-device rename")
            }
            _ => e,
        });
    }
    Ok(())
}

/// The name a guest error carries for this write failure.
pub fn error_name(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => "PermissionDenied",
        io::ErrorKind::NotFound => "NotFound",
        io::ErrorKind::AlreadyExists => "AlreadyExists",
        io::ErrorKind::InvalidInput => "TypeError",
        io::ErrorKind::InvalidData => "RangeError",
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::FileTooLarge => {
            "QuotaExceededError"
        }
        _ => "Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A temp tree two levels below / with a grant on `root/out`.
    struct Tree {
        _dir: tempfile::TempDir,
        root: PathBuf,
    }

    impl Tree {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            std::fs::create_dir(root.join("out")).unwrap();
            Tree { _dir: dir, root }
        }
        fn grants(&self) -> WriteScope {
            scope(vet_grants(&[self.root.join("out")], &Refusals::default()).unwrap())
        }
        fn p(&self, rel: &str) -> String {
            self.root.join(rel).to_string_lossy().into_owned()
        }
    }

    /// Readable everywhere in the tree, 1 MiB files, 16 MiB of writes.
    fn scope(grants: Vec<WriteGrant>) -> WriteScope {
        let read_prefixes = grants
            .iter()
            .map(|g| g.path.parent().unwrap().to_path_buf())
            .collect();
        WriteScope {
            grants,
            read_prefixes,
            max_file_bytes: 1024 * 1024,
            budget: WriteBudget::new(16 * 1024 * 1024),
        }
    }

    fn mode_of(p: &str) -> u32 {
        std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn create_writes_a_new_file_with_a_fixed_mode() {
        let t = Tree::new();
        let g = t.grants();
        let prev = unsafe { libc::umask(0o077) };
        perform(&WriteOp::Create, &t.p("out/a.txt"), b"hi", &g).unwrap();
        unsafe { libc::umask(prev) };
        assert_eq!(std::fs::read(t.p("out/a.txt")).unwrap(), b"hi");
        assert_eq!(mode_of(&t.p("out/a.txt")), 0o644);
        let e = perform(&WriteOp::Create, &t.p("out/a.txt"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "AlreadyExists");
        assert_eq!(std::fs::read(t.p("out/a.txt")).unwrap(), b"hi");
    }

    #[test]
    fn paths_outside_or_with_dotdot_are_refused() {
        let t = Tree::new();
        let g = t.grants();
        std::fs::create_dir(t.root.join("outside")).unwrap();
        std::fs::create_dir(t.root.join("out-sibling")).unwrap();
        for p in ["outside/a", "out-sibling/a", "a"] {
            let e = perform(&WriteOp::Create, &t.p(p), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{p}");
        }
        let e = perform(&WriteOp::Create, &t.p("out/../outside/a"), b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
        let e = perform(&WriteOp::Create, "", b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
        assert!(!t.root.join("outside/a").exists());
    }

    #[test]
    fn symlinks_below_the_grant_are_never_followed() {
        let t = Tree::new();
        let g = t.grants();
        std::fs::create_dir(t.root.join("outside")).unwrap();
        std::fs::create_dir(t.root.join("out/inside")).unwrap();
        std::os::unix::fs::symlink(t.root.join("outside"), t.root.join("out/esc")).unwrap();
        std::os::unix::fs::symlink(t.root.join("out/inside"), t.root.join("out/loop")).unwrap();
        std::os::unix::fs::symlink(t.root.join("outside/f"), t.root.join("out/flink")).unwrap();
        for p in ["out/esc/a", "out/loop/a"] {
            let e = perform(&WriteOp::Create, &t.p(p), b"x", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{p}");
        }
        let e = perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p("out/esc/d"),
            b"",
            &g,
        )
        .unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");
        // A dangling symlink at the final name: create refuses, and the
        // target outside the grant is never created.
        let e = perform(&WriteOp::Create, &t.p("out/flink"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "AlreadyExists");
        let e = perform(&WriteOp::Overwrite, &t.p("out/flink"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");
        assert!(!t.root.join("outside/f").exists());
        assert!(
            std::fs::read_dir(t.root.join("outside"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn overwrite_is_atomic_keeps_mode_and_spares_hard_links() {
        let t = Tree::new();
        let g = t.grants();
        perform(&WriteOp::Overwrite, &t.p("out/new.txt"), b"one", &g).unwrap();
        assert_eq!(mode_of(&t.p("out/new.txt")), 0o644);
        std::fs::set_permissions(t.p("out/new.txt"), std::fs::Permissions::from_mode(0o600))
            .unwrap();
        std::fs::hard_link(t.p("out/new.txt"), t.p("outside-link")).unwrap();
        perform(&WriteOp::Overwrite, &t.p("out/new.txt"), b"two", &g).unwrap();
        assert_eq!(std::fs::read(t.p("out/new.txt")).unwrap(), b"two");
        assert_eq!(mode_of(&t.p("out/new.txt")), 0o600);
        assert_eq!(std::fs::read(t.p("outside-link")).unwrap(), b"one");
        let names: Vec<_> = std::fs::read_dir(t.root.join("out"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from("new.txt")], "no temp file left");
        std::fs::create_dir(t.root.join("out/d")).unwrap();
        let e = perform(&WriteOp::Overwrite, &t.p("out/d"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
        let e = perform(&WriteOp::Overwrite, &t.p("out"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
    }

    #[test]
    fn mkdir_recursive_and_not() {
        let t = Tree::new();
        let g = t.grants();
        let e = perform(
            &WriteOp::Mkdir { recursive: false },
            &t.p("out/a/b"),
            b"",
            &g,
        )
        .unwrap_err();
        assert_eq!(error_name(&e), "NotFound");
        let prev = unsafe { libc::umask(0o077) };
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p("out/a/b"),
            b"",
            &g,
        )
        .unwrap();
        unsafe { libc::umask(prev) };
        assert_eq!(mode_of(&t.p("out/a")), 0o755);
        assert_eq!(mode_of(&t.p("out/a/b")), 0o755);
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p("out/a/b"),
            b"",
            &g,
        )
        .unwrap();
        perform(&WriteOp::Mkdir { recursive: true }, &t.p("out"), b"", &g).unwrap();
        let e = perform(&WriteOp::Mkdir { recursive: false }, &t.p("out/a"), b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "AlreadyExists");
        perform(
            &WriteOp::Mkdir { recursive: false },
            &t.p("out/a/c"),
            b"",
            &g,
        )
        .unwrap();
        perform(&WriteOp::Create, &t.p("out/f"), b"", &g).unwrap();
        for recursive in [false, true] {
            let e = perform(&WriteOp::Mkdir { recursive }, &t.p("out/f"), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "AlreadyExists");
        }
        // Existing directory modes are left alone.
        std::fs::set_permissions(t.p("out/a"), std::fs::Permissions::from_mode(0o700)).unwrap();
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p("out/a/b"),
            b"",
            &g,
        )
        .unwrap();
        assert_eq!(mode_of(&t.p("out/a")), 0o700);
    }

    #[test]
    fn single_file_grants_allow_only_replacement() {
        let t = Tree::new();
        std::fs::write(t.root.join("out/one.json"), "{}").unwrap();
        let g = scope(vet_grants(&[t.root.join("out/one.json")], &Refusals::default()).unwrap());
        assert_eq!(g.grants[0].kind, GrantKind::File);
        perform(&WriteOp::Overwrite, &t.p("out/one.json"), b"[]", &g).unwrap();
        assert_eq!(std::fs::read(t.p("out/one.json")).unwrap(), b"[]");
        perform(&WriteOp::Append, &t.p("out/one.json"), b"\n", &g).unwrap();
        assert_eq!(
            perform(
                &WriteOp::Insert { line: 1 },
                &t.p("out/one.json"),
                b"//",
                &g
            )
            .unwrap(),
            Some(2)
        );
        assert_eq!(std::fs::read(t.p("out/one.json")).unwrap(), b"//\n[]\n");
        for op in [
            WriteOp::Create,
            WriteOp::Mkdir { recursive: true },
            WriteOp::Remove { recursive: false },
            WriteOp::Rename {
                to: t.p("out/two.json"),
                overwrite: false,
            },
        ] {
            let e = perform(&op, &t.p("out/one.json"), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{op:?}");
        }
        assert!(t.root.join("out/one.json").exists());
        for p in ["out/one.json/x", "out/two.json"] {
            let e = perform(&WriteOp::Overwrite, &t.p(p), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{p}");
        }
    }

    #[test]
    fn os_permissions_still_apply() {
        if unsafe { libc::geteuid() } == 0 {
            return; // root bypasses DAC
        }
        let t = Tree::new();
        let g = t.grants();
        std::fs::create_dir(t.root.join("out/ro")).unwrap();
        std::fs::set_permissions(
            t.root.join("out/ro"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        let e = perform(&WriteOp::Create, &t.p("out/ro/a"), b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");
    }

    #[test]
    fn broad_grants_are_refused() {
        let r = Refusals {
            homes: vec!["/home/ada".into()],
            cwd: Some("/home/ada/work/proj".into()),
            exe_dir: Some("/srv/tools/sugarbun/bin".into()),
        };
        for p in [
            "/",
            "/tmp",
            "/home",
            "/srv",
            "/private/tmp",
            "/etc/app",
            "/usr/local/share",
            "/lib64/x",
            "/var/lib/app",
            "/Library/Caches",
            "/home/ada",
            "/home/ada/work",
            "/srv/tools",
            "/srv/tools/sugarbun/bin",
        ] {
            assert!(r.refusal(Path::new(p)).is_some(), "{p} should be refused");
        }
        for p in [
            "/tmp/job",
            "/private/tmp/job",
            "/home/ada/work/proj",
            "/home/ada/work/proj/out",
            "/home/ada/other",
            "/srv/out",
            "/var/tmp/x",
        ] {
            assert_eq!(r.refusal(Path::new(p)), None, "{p} should be allowed");
        }
    }

    #[test]
    fn grants_must_exist_and_be_files_or_directories() {
        let t = Tree::new();
        let r = Refusals::default();
        assert!(vet_grants(&[t.root.join("missing")], &r).is_err());
        std::os::unix::fs::symlink(t.root.join("out"), t.root.join("alias")).unwrap();
        let g = vet_grants(&[t.root.join("alias")], &r).unwrap();
        assert_eq!(g[0].path, t.root.join("out"), "grants are canonicalized");
        #[cfg(target_os = "linux")]
        {
            let e = vet_grants(&[PathBuf::from("/proc/self/fd")], &r).unwrap_err();
            assert!(e.to_string().contains("--allow-write"), "{e}");
        }
    }

    fn lines(content: &str, line: u64, text: &str) -> (String, u64) {
        splice_lines(content, line, text).unwrap()
    }

    #[test]
    fn splice_lines_positions_and_line_endings() {
        assert_eq!(lines("a\nb\n", 1, "x"), ("x\na\nb\n".into(), 3));
        assert_eq!(lines("a\nb\n", 2, "x\ny\n"), ("a\nx\ny\nb\n".into(), 4));
        assert_eq!(lines("a\nb\n", 3, "x"), ("a\nb\nx\n".into(), 3));
        assert_eq!(lines("a\nb", 3, "x"), ("a\nb\nx\n".into(), 3));
        assert_eq!(lines("", 1, "x"), ("x\n".into(), 1));
        assert_eq!(lines("", 1, ""), ("\n".into(), 1));
        assert_eq!(
            lines("a\r\nb\r\n", 2, "x\ny"),
            ("a\r\nx\r\ny\r\nb\r\n".into(), 4)
        );
        assert_eq!(lines("a\r\nb", 3, "x\r\n"), ("a\r\nb\r\nx\r\n".into(), 3));
        for (content, line) in [("a\nb\n", 0), ("a\nb\n", 4), ("", 2)] {
            let e = splice_lines(content, line, "x").unwrap_err();
            assert_eq!(error_name(&e), "RangeError", "{content:?} {line}");
        }
    }

    #[test]
    fn insert_lines_needs_a_read_grant_and_text_files() {
        let t = Tree::new();
        let g = t.grants();
        std::fs::write(t.root.join("out/f.txt"), "one\ntwo\n").unwrap();
        std::fs::set_permissions(t.p("out/f.txt"), std::fs::Permissions::from_mode(0o640)).unwrap();
        let n = perform(&WriteOp::Insert { line: 2 }, &t.p("out/f.txt"), b"mid", &g).unwrap();
        assert_eq!(n, Some(3));
        assert_eq!(
            std::fs::read_to_string(t.p("out/f.txt")).unwrap(),
            "one\nmid\ntwo\n"
        );
        assert_eq!(mode_of(&t.p("out/f.txt")), 0o640);
        let e = perform(&WriteOp::Insert { line: 9 }, &t.p("out/f.txt"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "RangeError");
        std::fs::write(t.root.join("out/bin"), [0xff, 0xfe]).unwrap();
        let e = perform(&WriteOp::Insert { line: 1 }, &t.p("out/bin"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
        let e = perform(&WriteOp::Insert { line: 1 }, &t.p("out/nope"), b"x", &g).unwrap_err();
        assert_eq!(error_name(&e), "NotFound");
        let no_read = WriteScope {
            read_prefixes: vec![],
            ..t.grants()
        };
        let e = perform(
            &WriteOp::Insert { line: 1 },
            &t.p("out/f.txt"),
            b"x",
            &no_read,
        )
        .unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");
        assert!(e.to_string().contains("--allow-read"), "{e}");
        let small = WriteScope {
            max_file_bytes: 8,
            ..t.grants()
        };
        let e = perform(
            &WriteOp::Insert { line: 1 },
            &t.p("out/f.txt"),
            b"xx",
            &small,
        )
        .unwrap_err();
        assert_eq!(error_name(&e), "QuotaExceededError");
    }

    #[test]
    fn append_creates_extends_and_refuses_shared_inodes() {
        let t = Tree::new();
        let g = t.grants();
        perform(&WriteOp::Append, &t.p("out/log"), b"a", &g).unwrap();
        perform(&WriteOp::Append, &t.p("out/log"), b"b", &g).unwrap();
        assert_eq!(std::fs::read(t.p("out/log")).unwrap(), b"ab");
        assert_eq!(mode_of(&t.p("out/log")), 0o644);
        std::fs::hard_link(t.p("out/log"), t.p("outside-link")).unwrap();
        let e = perform(&WriteOp::Append, &t.p("out/log"), b"c", &g).unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");
        assert_eq!(std::fs::read(t.p("outside-link")).unwrap(), b"ab");
        let fifo = cstr(OsStr::new(&t.p("out/fifo"))).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        let e = perform(&WriteOp::Append, &t.p("out/fifo"), b"c", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
        std::fs::create_dir(t.root.join("outside")).unwrap();
        std::os::unix::fs::symlink(t.root.join("outside/x"), t.root.join("out/sl")).unwrap();
        let e = perform(&WriteOp::Append, &t.p("out/sl"), b"c", &g).unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");
        assert!(!t.root.join("outside/x").exists());
    }

    #[test]
    fn remove_files_links_and_trees_without_leaving_the_grant() {
        let t = Tree::new();
        let g = t.grants();
        std::fs::create_dir_all(t.root.join("outside/keep")).unwrap();
        std::fs::write(t.root.join("outside/keep/f"), "x").unwrap();
        std::fs::create_dir_all(t.root.join("out/tree/a/b")).unwrap();
        std::fs::write(t.root.join("out/tree/a/b/f"), "x").unwrap();
        std::fs::write(t.root.join("out/tree/top"), "x").unwrap();
        std::os::unix::fs::symlink(t.root.join("outside"), t.root.join("out/tree/link")).unwrap();
        std::os::unix::fs::symlink(t.root.join("outside"), t.root.join("out/link")).unwrap();
        perform(
            &WriteOp::Remove { recursive: false },
            &t.p("out/link"),
            b"",
            &g,
        )
        .unwrap();
        assert!(t.root.join("outside/keep/f").exists());
        let e = perform(
            &WriteOp::Remove { recursive: false },
            &t.p("out/tree"),
            b"",
            &g,
        )
        .unwrap_err();
        assert!(e.to_string().contains("not empty"), "{e}");
        perform(
            &WriteOp::Remove { recursive: true },
            &t.p("out/tree"),
            b"",
            &g,
        )
        .unwrap();
        assert!(!t.root.join("out/tree").exists());
        assert!(
            t.root.join("outside/keep/f").exists(),
            "links are removed, not followed"
        );
        for p in ["out", "out/missing"] {
            let e = perform(&WriteOp::Remove { recursive: true }, &t.p(p), b"", &g).unwrap_err();
            assert_ne!(error_name(&e), "Error", "{p}: {e}");
        }
        assert!(t.root.join("out").exists());
    }

    #[test]
    fn rename_within_and_between_grants() {
        let t = Tree::new();
        std::fs::create_dir(t.root.join("other")).unwrap();
        let g = scope(
            vet_grants(
                &[t.root.join("out"), t.root.join("other")],
                &Refusals::default(),
            )
            .unwrap(),
        );
        std::fs::write(t.root.join("out/a"), "A").unwrap();
        std::fs::write(t.root.join("out/b"), "B").unwrap();
        let mv = |from: &str, to: &str, overwrite| {
            perform(
                &WriteOp::Rename {
                    to: t.p(to),
                    overwrite,
                },
                &t.p(from),
                b"",
                &g,
            )
        };
        assert_eq!(
            error_name(&mv("out/a", "out/b", false).unwrap_err()),
            "AlreadyExists"
        );
        mv("out/a", "out/b", true).unwrap();
        assert_eq!(std::fs::read_to_string(t.p("out/b")).unwrap(), "A");
        mv("out/b", "other/c", false).unwrap();
        assert_eq!(std::fs::read_to_string(t.p("other/c")).unwrap(), "A");
        assert_eq!(
            error_name(&mv("other/c", "c", false).unwrap_err()),
            "PermissionDenied"
        );
        assert_eq!(
            error_name(&mv("out/none", "out/x", false).unwrap_err()),
            "NotFound"
        );
        assert_eq!(
            error_name(&mv("other", "out/o", false).unwrap_err()),
            "PermissionDenied"
        );
        assert_eq!(
            error_name(&mv("other/c", "out", true).unwrap_err()),
            "PermissionDenied"
        );
        std::fs::create_dir(t.root.join("out/d")).unwrap();
        mv("out/d", "out/e", false).unwrap();
        assert!(t.root.join("out/e").is_dir());
    }

    #[test]
    fn budgets_cap_operations_and_bytes() {
        let t = Tree::new();
        let g = WriteScope {
            budget: WriteBudget::new(10),
            ..t.grants()
        };
        perform(&WriteOp::Create, &t.p("out/a"), b"123456", &g).unwrap();
        let e = perform(&WriteOp::Append, &t.p("out/a"), b"123456", &g).unwrap_err();
        assert_eq!(error_name(&e), "QuotaExceededError");
        assert_eq!(std::fs::read(t.p("out/a")).unwrap(), b"123456");
        perform(&WriteOp::Append, &t.p("out/a"), b"7890", &g).unwrap();
        let g = t.grants();
        for i in 0..MAX_WRITE_OPS_PER_RUN {
            perform(
                &WriteOp::Mkdir { recursive: true },
                &t.p(&format!("out/d{}", i % 4)),
                b"",
                &g,
            )
            .unwrap();
        }
        let e = perform(&WriteOp::Mkdir { recursive: true }, &t.p("out/d0"), b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "QuotaExceededError");
        // A recursive remove counts each entry it deletes.
        let g = t.grants();
        for i in 0..MAX_WRITE_OPS_PER_RUN {
            std::fs::write(t.root.join(format!("out/d0/f{i}")), "").unwrap();
        }
        let e = perform(
            &WriteOp::Remove { recursive: true },
            &t.p("out/d0"),
            b"",
            &g,
        )
        .unwrap_err();
        assert_eq!(error_name(&e), "QuotaExceededError");
    }

    #[test]
    fn mkdir_charges_each_directory_and_depth_is_capped() {
        let t = Tree::new();
        let g = t.grants();
        let ten = (0..10).map(|_| "d").collect::<Vec<_>>().join("/");
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p(&format!("out/{ten}")),
            b"",
            &g,
        )
        .unwrap();
        assert_eq!(
            g.budget.ops.load(Ordering::Acquire),
            10,
            "one op per created directory"
        );
        // Existing directories along the way are free; only new ones count.
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p(&format!("out/{ten}/e")),
            b"",
            &g,
        )
        .unwrap();
        assert_eq!(g.budget.ops.load(Ordering::Acquire), 11);

        // A recursive mkdir can no longer run past the op budget.
        let g = t.grants();
        g.budget
            .ops
            .store(MAX_WRITE_OPS_PER_RUN - 3, Ordering::Release);
        let e = perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p("out/q/q/q/q/q"),
            b"",
            &g,
        )
        .unwrap_err();
        assert_eq!(error_name(&e), "QuotaExceededError");

        // The deepest path the guest may name is one it can also remove.
        let g = t.grants();
        let deepest = (0..MAX_DEPTH).map(|_| "z").collect::<Vec<_>>().join("/");
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p(&format!("out/{deepest}")),
            b"",
            &g,
        )
        .unwrap();
        for op in [
            WriteOp::Mkdir { recursive: true },
            WriteOp::Create,
            WriteOp::Remove { recursive: true },
        ] {
            let e = perform(&op, &t.p(&format!("out/{deepest}/z")), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "TypeError", "{op:?}");
        }
        perform(&WriteOp::Remove { recursive: true }, &t.p("out/z"), b"", &g).unwrap();
        assert!(!t.root.join("out/z").exists());

        let long = format!("out/{}", "x".repeat(MAX_PATH_BYTES));
        let e = perform(&WriteOp::Create, &t.p(&long), b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "TypeError");
    }

    #[test]
    fn overwrite_needs_write_access_to_the_file_and_drops_setuid() {
        let t = Tree::new();
        let g = t.grants();
        std::fs::write(t.root.join("out/tool"), "old").unwrap();
        std::fs::set_permissions(
            t.root.join("out/tool"),
            std::fs::Permissions::from_mode(0o6755),
        )
        .unwrap();
        perform(&WriteOp::Overwrite, &t.p("out/tool"), b"new", &g).unwrap();
        assert_eq!(
            mode_of(&t.p("out/tool")),
            0o755,
            "setuid and setgid are dropped"
        );

        if unsafe { libc::geteuid() } == 0 {
            return; // root bypasses DAC
        }
        std::fs::write(t.root.join("out/ro.txt"), "a\n").unwrap();
        std::fs::set_permissions(
            t.root.join("out/ro.txt"),
            std::fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        for op in [WriteOp::Overwrite, WriteOp::Insert { line: 1 }] {
            let e = perform(&op, &t.p("out/ro.txt"), b"x", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{op:?}");
        }
        assert_eq!(std::fs::read(t.root.join("out/ro.txt")).unwrap(), b"a\n");
        assert_eq!(mode_of(&t.p("out/ro.txt")), 0o444);
    }

    #[test]
    fn disk_and_user_containers_are_refused_but_their_depths_are_not() {
        let r = Refusals {
            homes: vec!["/home/ada".into(), "/var/lib/ada".into()],
            ..Refusals::default()
        };
        for p in [
            "/private/var/log/asl",
            "/private/var/root/x",
            "/root/work",
            "/run/user/1000",
            "/var/spool/cron",
            "/Volumes/Backup",
            "/mnt/c",
            "/media/ada",
            "/media/ada/usb",
            "/home/bob",
            "/Users/Shared",
            "/private/var/folders/ab",
            "/private/var/folders/ab/cd",
        ] {
            assert!(r.refusal(Path::new(p)).is_some(), "{p} should be refused");
        }
        for p in [
            "/Volumes/Backup/proj",
            "/mnt/c/work",
            "/media/ada/usb/out",
            "/home/bob/shared",
            "/private/var/folders/ab/cd/T/job",
        ] {
            assert_eq!(r.refusal(Path::new(p)), None, "{p} should be allowed");
        }
        // Every listed home is refused, not only $HOME.
        let r = Refusals {
            homes: vec!["/srv/a/home".into(), "/opt2/b/home".into()],
            ..Refusals::default()
        };
        assert!(r.refusal(Path::new("/opt2/b/home")).is_some());
        assert!(r.refusal(Path::new("/opt2/b")).is_some());
    }

    #[test]
    fn aliases_above_a_grant_resolve_but_symlinks_below_it_do_not() {
        let t = Tree::new();
        let g = t.grants();
        std::os::unix::fs::symlink(t.root.join("out"), t.root.join("alias")).unwrap();
        perform(&WriteOp::Create, &t.p("alias/a.txt"), b"hi", &g).unwrap();
        assert_eq!(std::fs::read(t.root.join("out/a.txt")).unwrap(), b"hi");
        perform(
            &WriteOp::Mkdir { recursive: true },
            &t.p("alias/sub/deeper"),
            b"",
            &g,
        )
        .unwrap();
        assert!(t.root.join("out/sub/deeper").is_dir());
        perform(
            &WriteOp::Rename {
                to: t.p("out/b.txt"),
                overwrite: false,
            },
            &t.p("alias/a.txt"),
            b"",
            &g,
        )
        .unwrap();
        assert!(t.root.join("out/b.txt").exists());

        // A link below the grant stays refused, however the grant is named.
        std::os::unix::fs::symlink(t.root.join("out/sub"), t.root.join("out/inner")).unwrap();
        for p in ["alias/inner/x", "out/inner/x"] {
            let e = perform(&WriteOp::Create, &t.p(p), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{p}");
        }
        // An alias that lands inside a grant, not on it, is not a grant.
        std::os::unix::fs::symlink(t.root.join("out/sub"), t.root.join("side")).unwrap();
        let e = perform(&WriteOp::Create, &t.p("side/x"), b"", &g).unwrap_err();
        assert_eq!(error_name(&e), "PermissionDenied");

        // Single-file grants resolve through an alias of their directory.
        std::fs::write(t.root.join("one.json"), "{}").unwrap();
        let g = scope(vet_grants(&[t.root.join("one.json")], &Refusals::default()).unwrap());
        std::os::unix::fs::symlink(&t.root, t.root.join("out/up")).unwrap();
        let via = t
            .root
            .join("out/up/one.json")
            .to_string_lossy()
            .into_owned();
        perform(&WriteOp::Overwrite, &via, b"[]", &g).unwrap();
        assert_eq!(std::fs::read(t.root.join("one.json")).unwrap(), b"[]");
    }

    #[test]
    fn mount_keys_prefer_mount_ids_over_devices() {
        let k = |dev, mnt_id| MountKey { dev, mnt_id };
        assert!(k(1, Some(7)).same_mount(&k(2, Some(7))), "Btrfs subvolume");
        assert!(!k(1, Some(7)).same_mount(&k(1, Some(8))), "bind mount");
        assert!(k(1, None).same_mount(&k(1, Some(8))));
        assert!(!k(1, None).same_mount(&k(2, None)));
        let t = Tree::new();
        let a = MountKey::of(&open_dir_path(&t.root).unwrap()).unwrap();
        let b = MountKey::of(&open_dir_path(&t.root.join("out")).unwrap()).unwrap();
        assert!(a.same_mount(&b));
    }
}
