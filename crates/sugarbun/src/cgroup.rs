//! cgroup v2 leaf per worker on Linux.
//!
//! `SUGARBUN_CGROUP` names a delegated cgroup v2 directory the supervisor
//! may create children in, with the `memory` and `cpu` controllers enabled
//! in its `cgroup.subtree_control`. Each run gets one leaf with
//! `memory.max`, `memory.swap.max = 0`, and `cpu.max`. Isolated runs fail
//! closed when the directory is missing or not writable.
//!
//! The supervisor must not live in the leaf it creates. A host that wants
//! real caps runs the supervisor in a sibling (see `scripts/setup-cgroup.sh`).

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Limits};

pub const ENV: &str = "SUGARBUN_CGROUP";

pub struct Leaf {
    path: PathBuf,
    /// `<leaf>/cgroup.procs`, NUL-terminated for use between fork and exec.
    pub procs: CString,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LeafStats {
    pub oom_kills: u64,
    pub memory_peak: Option<u64>,
}

fn sandbox_err(msg: impl Into<String>) -> Error {
    Error::Sandbox(msg.into())
}

impl Leaf {
    pub fn create(limits: &Limits) -> Result<Leaf, Error> {
        let root = std::env::var_os(ENV).ok_or_else(|| {
            sandbox_err(format!(
                "{ENV} is not set. Isolated runs on Linux need a delegated cgroup v2 directory \
                 with the memory and cpu controllers enabled (see scripts/setup-cgroup.sh)"
            ))
        })?;
        let root = PathBuf::from(root);
        let controllers = fs::read_to_string(root.join("cgroup.subtree_control"))
            .map_err(|e| sandbox_err(format!("{ENV}={}: {e}", root.display())))?;
        for c in ["memory", "cpu"] {
            if !controllers.split_whitespace().any(|x| x == c) {
                return Err(sandbox_err(format!(
                    "{ENV}={}: the {c} controller is not enabled in cgroup.subtree_control",
                    root.display()
                )));
            }
        }
        sweep_stale(&root);
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "run-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let path = root.join(name);
        fs::create_dir(&path)
            .map_err(|e| sandbox_err(format!("creating {}: {e}", path.display())))?;
        let leaf = Leaf {
            procs: CString::new(
                path.join("cgroup.procs")
                    .into_os_string()
                    .into_encoded_bytes(),
            )
            .map_err(|_| sandbox_err("cgroup path contains NUL"))?,
            path,
        };
        let mem = limits.memory_mb.saturating_mul(1024 * 1024);
        leaf.write("memory.max", &mem.to_string())?;
        if leaf.path.join("memory.swap.max").exists() {
            leaf.write("memory.swap.max", "0")?;
        }
        let period = 100_000u64;
        leaf.write(
            "cpu.max",
            &format!("{} {period}", period * limits.cpus.max(1) as u64),
        )?;
        Ok(leaf)
    }

    fn write(&self, file: &str, value: &str) -> Result<(), Error> {
        fs::write(self.path.join(file), value).map_err(|e| {
            sandbox_err(format!(
                "writing {value:?} to {}: {e}",
                self.path.join(file).display()
            ))
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn stats(&self) -> LeafStats {
        let oom_kills = fs::read_to_string(self.path.join("memory.events"))
            .ok()
            .and_then(|s| {
                s.lines().find_map(|l| {
                    l.strip_prefix("oom_kill ")
                        .and_then(|n| n.trim().parse().ok())
                })
            })
            .unwrap_or(0);
        let memory_peak = fs::read_to_string(self.path.join("memory.peak"))
            .ok()
            .and_then(|s| s.trim().parse().ok());
        LeafStats {
            oom_kills,
            memory_peak,
        }
    }
}

/// Remove leaves left by supervisors that were killed before they could
/// clean up (a cancelled run, a `SIGKILL`ed CLI). A leaf is stale when the
/// supervisor pid in its name no longer exists.
fn sweep_stale(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("run-"))
            .and_then(|r| r.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if Path::new(&format!("/proc/{pid}")).exists() {
            continue;
        }
        let _ = fs::write(e.path().join("cgroup.kill"), "1");
        for _ in 0..50 {
            if fs::remove_dir(e.path()).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

impl Drop for Leaf {
    fn drop(&mut self) {
        // The worker has been reaped by now. A leftover member would keep the
        // directory busy, so kill whatever is still inside first.
        let _ = fs::write(self.path.join("cgroup.kill"), "1");
        for _ in 0..50 {
            if fs::remove_dir(&self.path).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}
