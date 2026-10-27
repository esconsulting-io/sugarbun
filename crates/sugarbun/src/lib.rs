//! sugarbun: run one sandboxed TypeScript or JavaScript tool and get JSON back.
//!
//! * [`bundle`] prepares a `.sugar` artifact from a source entry. No sandbox.
//! * [`run`] takes a source path or a `.sugar` path and evaluates it in a
//!   worker process under [`Grants`] and [`Limits`].
//! * [`check`] runs the install and both Node built-in checks without
//!   evaluating.
//! * [`engine`] is the in-process JavaScriptCore API. In-process means trusted.

pub mod artifact;
pub mod engine;
pub mod permissions;
pub mod prepare;
pub mod protocol;
pub mod supervisor;
pub mod worker;

#[cfg(target_os = "linux")]
pub mod cgroup;
mod net;

use std::path::Path;

pub use artifact::BundleArtifact;
pub use permissions::{Grants, Limits};
pub use prepare::Diagnostic;
pub use supervisor::{RunConfig, RunOutput, RunStats, StderrMode};

/// The sugarbun version recorded in `.sugar` files.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Why a run, bundle, or check did not produce a result.
#[derive(Debug)]
pub enum Error {
    /// Bad flags or arguments.
    Usage(String),
    /// Install, bundle, or a Node built-in check failed. Nothing was evaluated.
    Prepare(Vec<Diagnostic>),
    /// The guest threw, returned a non-JSON value, or never settled.
    Guest(String),
    /// The worker hit a cap and was killed.
    Limit(LimitKind),
    /// The sandbox could not be set up (cgroup, spawn, channel). Fails closed.
    Sandbox(String),
    Io(std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    Timeout,
    Memory,
    Cpu,
    /// The result on stdout was over the stdout cap (bytes).
    Output {
        limit: usize,
    },
}

impl Error {
    /// The process exit status the CLI uses for this error.
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Guest(_) => 1,
            Error::Usage(_) => 2,
            Error::Prepare(_) => 3,
            Error::Limit(_) => 4,
            Error::Sandbox(_) | Error::Io(_) => 5,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Usage(m) => write!(f, "{m}"),
            Error::Prepare(d) => {
                for diag in d {
                    writeln!(f, "{diag}")?;
                }
                write!(f, "error: check failed with {} error(s)", d.len())
            }
            Error::Guest(m) => write!(f, "{m}"),
            Error::Limit(LimitKind::Timeout) => {
                write!(f, "the run hit its wall-clock limit and was killed")
            }
            Error::Limit(LimitKind::Memory) => {
                write!(f, "the run hit its memory limit and was killed")
            }
            Error::Limit(LimitKind::Output { limit }) => write!(
                f,
                "the tool's result on stdout was over the {limit}-byte cap and the run was killed"
            ),
            Error::Limit(LimitKind::Cpu) => {
                write!(f, "the run hit its CPU-time limit and was killed")
            }
            Error::Sandbox(m) => write!(f, "sandbox setup failed: {m}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What kind of file a path is. The extension is the whole dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Source,
    Sugar,
}

pub fn file_kind(path: &Path) -> Result<FileKind> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("ts" | "js" | "mjs" | "cjs") => Ok(FileKind::Source),
        Some("sugar") => Ok(FileKind::Sugar),
        _ => Err(Error::Usage(format!(
            "{}: sugarbun runs .ts, .js, .mjs, .cjs, or .sugar files",
            path.display()
        ))),
    }
}

/// `npm ci` (when there is a package.json), bundle, both Node checks.
/// Warnings are returned in the artifact's diagnostics. No sandbox.
pub fn bundle(entry: &Path) -> Result<BundleArtifact> {
    match file_kind(entry)? {
        FileKind::Source => prepare::prepare_source(entry, &mut |_| {}),
        FileKind::Sugar => Err(Error::Usage(format!(
            "{} is already a .sugar file",
            entry.display()
        ))),
    }
}

/// Like [`bundle`], with every diagnostic (warnings too) passed to `report`
/// as it is found.
pub fn bundle_with(entry: &Path, report: &mut dyn FnMut(&Diagnostic)) -> Result<BundleArtifact> {
    match file_kind(entry)? {
        FileKind::Source => prepare::prepare_source(entry, report),
        FileKind::Sugar => Err(Error::Usage(format!(
            "{} is already a .sugar file",
            entry.display()
        ))),
    }
}

/// The same install and checks as `run`, writing nothing. On a `.sugar` file
/// only the SWC pass runs on `code`.
pub fn check(path: &Path, report: &mut dyn FnMut(&Diagnostic)) -> Result<()> {
    match file_kind(path)? {
        FileKind::Source => prepare::prepare_source(path, report).map(|_| ()),
        FileKind::Sugar => {
            let a = artifact::read_sugar(path)?;
            prepare::check_script(&a.code, a.source_map.as_deref(), report)
        }
    }
}

/// Prepare `path` (source or `.sugar`) and evaluate it in a worker.
pub fn run(
    path: &Path,
    grants: &Grants,
    limits: &Limits,
    args_json: Option<&str>,
) -> Result<RunOutput> {
    run_with(path, grants, limits, args_json, &RunConfig::default())
}

pub fn run_with(
    path: &Path,
    grants: &Grants,
    limits: &Limits,
    args_json: Option<&str>,
    config: &RunConfig,
) -> Result<RunOutput> {
    let script = prepare::load(path, &mut |d| (config.on_diagnostic)(d))?;
    supervisor::execute(script, grants, limits, args_json, config)
}

/// `sugarbun eval`: evaluate one expression in a worker under the same
/// grants and caps. The expression's value is the result.
pub fn eval(code: &str, grants: &Grants, limits: &Limits, config: &RunConfig) -> Result<RunOutput> {
    let script = supervisor::Script {
        mode: protocol::Mode::Eval,
        code: code.to_string(),
        source_url: "sugarbun:eval".into(),
        source_map: None,
    };
    supervisor::execute(script, grants, limits, None, config)
}
