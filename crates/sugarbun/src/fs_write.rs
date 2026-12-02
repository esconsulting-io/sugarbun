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
//! approved local filesystem (see [`crate::permissions::check_local_fs`]).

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
}

const FILE_GRANT_ONLY: &str = "a single-file write grant allows only replacing that file; grant its directory to create entries";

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
];

/// The places a write grant may not cover. Injected so tests do not depend on
/// the test process's own home, working directory or executable.
#[derive(Debug, Clone, Default)]
pub(crate) struct Refusals {
    pub home: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub exe_dir: Option<PathBuf>,
}

impl Refusals {
    pub(crate) fn current() -> Self {
        let canon = |p: Option<PathBuf>| p.and_then(|p| std::fs::canonicalize(p).ok());
        Refusals {
            home: canon(std::env::var_os("HOME").map(PathBuf::from)),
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
        if self.home.as_deref().is_some_and(|h| h.starts_with(p)) {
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

/// Perform one write under `grants`. Returns nothing on success.
pub fn perform(op: &WriteOp, path: &str, data: &[u8], grants: &[WriteGrant]) -> io::Result<()> {
    let target = resolve(path, grants)?;
    match op {
        WriteOp::Create => {
            let (dir, name) = target.entry(false)?;
            let name = name.ok_or_else(|| exists("the path is a granted directory"))?;
            create_new(&dir, &name, data, FILE_MODE)
        }
        WriteOp::Overwrite => {
            let (dir, name) = target.entry(true)?;
            let name = name.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path is a granted directory, not a file",
                )
            })?;
            overwrite(&dir, &name, data)
        }
        WriteOp::Mkdir { recursive } => mkdir(&target, *recursive),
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
    let grant = grants
        .iter()
        .filter(|g| match g.kind {
            GrantKind::Dir => abs.starts_with(&g.path),
            GrantKind::File => abs == g.path,
        })
        .max_by_key(|g| g.path.components().count())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "write path is outside granted paths",
            )
        })?;
    let rel = abs
        .strip_prefix(&grant.path)
        .map_err(|_| io::Error::other("grant prefix mismatch"))?
        .components()
        .map(|c| c.as_os_str().to_owned())
        .collect();
    Ok(Target { grant, rel })
}

impl Target<'_> {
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
/// The existing file's permission bits carry over; ownership does not.
fn overwrite(dir: &File, name: &OsStr, data: &[u8]) -> io::Result<()> {
    let c = cstr(name)?;
    let mode = match lstat_at(dir, &c)? {
        None => FILE_MODE,
        Some(st) if is_type(&st, libc::S_IFREG) => st.st_mode & 0o7777,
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

fn mkdir(target: &Target<'_>, recursive: bool) -> io::Result<()> {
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

/// The name a guest error carries for this write failure.
pub fn error_name(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => "PermissionDenied",
        io::ErrorKind::NotFound => "NotFound",
        io::ErrorKind::AlreadyExists => "AlreadyExists",
        io::ErrorKind::InvalidInput => "TypeError",
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "QuotaExceededError",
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
        fn grants(&self) -> Vec<WriteGrant> {
            vet_grants(&[self.root.join("out")], &Refusals::default()).unwrap()
        }
        fn p(&self, rel: &str) -> String {
            self.root.join(rel).to_string_lossy().into_owned()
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
        let g = vet_grants(&[t.root.join("out/one.json")], &Refusals::default()).unwrap();
        assert_eq!(g[0].kind, GrantKind::File);
        perform(&WriteOp::Overwrite, &t.p("out/one.json"), b"[]", &g).unwrap();
        assert_eq!(std::fs::read(t.p("out/one.json")).unwrap(), b"[]");
        for op in [WriteOp::Create, WriteOp::Mkdir { recursive: true }] {
            let e = perform(&op, &t.p("out/one.json"), b"", &g).unwrap_err();
            assert_eq!(error_name(&e), "PermissionDenied", "{op:?}");
        }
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
            home: Some("/home/ada".into()),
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
}
