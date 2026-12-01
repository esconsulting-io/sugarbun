//! sugarbun: run one sandboxed TypeScript or JavaScript tool and get JSON back.
//!
//! * [`bundle`] prepares a `.sugar` artifact in a resource-limited helper.
//! * [`run`] takes a source path or a `.sugar` path and evaluates it in a
//!   worker process under [`Grants`] and [`Limits`].
//! * [`check`] runs the install and both Node built-in checks without
//!   evaluating.
//! * [`engine`] is the in-process JavaScriptCore API. In-process means trusted.
//!   On Android the C ABI evaluates here: there is no worker subprocess.

pub mod artifact;
pub mod confinement;
pub mod engine;
pub mod permissions;
pub mod prepare;
pub mod protocol;
pub mod supervisor;
pub mod toolkit;
pub mod warm;
pub mod worker;

#[cfg(target_os = "linux")]
pub mod cgroup;
#[cfg(target_os = "android")]
pub mod embed;
#[cfg(target_os = "android")]
pub mod jsc_heap;
mod net;

use std::path::Path;

pub use artifact::BundleArtifact;
pub use permissions::{Grants, Limits};
pub use prepare::{Diagnostic, PrepareOptions as BundleOptions};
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

/// Lockfile and install checks, confined bundle, both Node checks.
/// Warnings are returned in the artifact's diagnostics. Desktop preparation
/// requires a matching CLI via `SUGARBUN_CLI` or [`prepare::with_executable`].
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

/// Bundle `entry` with options: as a toolkit (inspect first, the toolkit
/// import policy, and the tools recorded in the artifact), and with the
/// embedder's virtual modules.
pub fn bundle_as(
    entry: &Path,
    opts: &BundleOptions,
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<BundleArtifact> {
    match file_kind(entry)? {
        FileKind::Source => prepare::prepare_source_as(entry, opts, report),
        FileKind::Sugar => Err(Error::Usage(format!(
            "{} is already a .sugar file",
            entry.display()
        ))),
    }
}

/// Bundle one module given as a string (no `node_modules`). `filename`
/// names it (`toolkit.ts`) and picks TypeScript or JavaScript.
pub fn bundle_source(
    source: &str,
    filename: &str,
    opts: &BundleOptions,
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<BundleArtifact> {
    prepare::prepare_string(source, filename, opts, report)
}

/// Load a default-export module for a warm worker: a source file is bundled
/// with its `node_modules` dependencies, and a `.sugar` file is read and
/// checked without requiring toolkit metadata.
pub fn load_module(path: &Path, report: &mut dyn FnMut(&Diagnostic)) -> Result<BundleArtifact> {
    match file_kind(path)? {
        FileKind::Source => prepare::prepare_source(path, report),
        FileKind::Sugar => {
            let a = artifact::read_sugar(path)?;
            prepare::check_script(&a.code, a.source_map.as_deref(), report)?;
            Ok(a)
        }
    }
}

/// Load a toolkit for `run --export` or a warm worker: a source file is
/// bundled as a toolkit with `modules`, a `.sugar` file must carry toolkit
/// metadata. The metadata only describes the tools; it grants nothing.
pub fn load_toolkit(
    path: &Path,
    modules: &[(String, String)],
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<BundleArtifact> {
    match file_kind(path)? {
        FileKind::Source => {
            let opts = BundleOptions {
                toolkit: true,
                modules: modules.to_vec(),
            };
            prepare::prepare_source_as(path, &opts, report)
        }
        FileKind::Sugar => {
            let a = artifact::read_sugar(path)?;
            if a.tools.is_none() {
                return Err(Error::Usage(format!(
                    "{} has no toolkit metadata; bundle it with `sugarbun bundle --toolkit`",
                    path.display()
                )));
            }
            prepare::check_script(&a.code, a.source_map.as_deref(), report)?;
            Ok(a)
        }
    }
}

/// Call one export of a toolkit in a worker. `args` is a JSON object of
/// named arguments, mapped to positional parameters by the tool's
/// `param_names`. `grants` are the call's whole grant: nothing in the
/// toolkit adds to them.
pub fn run_export(
    path: &Path,
    export: &str,
    args: &serde_json::Value,
    grants: &Grants,
    limits: &Limits,
    config: &RunConfig,
    modules: &[(String, String)],
) -> Result<RunOutput> {
    let a = load_toolkit(path, modules, &mut |d| (config.on_diagnostic)(d))?;
    let tools = a.tools.as_deref().unwrap_or_default();
    let tool = tools
        .iter()
        .find(|t| t.export_name == export)
        .ok_or_else(|| no_such_tool(export, tools))?;
    let call = toolkit::map_args(tool, args)?;
    let script = supervisor::Script {
        mode: protocol::Mode::Module,
        code: a.code,
        source_url: prepare::BUNDLE_URL.into(),
        source_map: a.source_map,
        export: Some(export.to_string()),
    };
    supervisor::execute(script, grants, limits, Some(&call), config)
}

pub(crate) fn no_such_tool(export: &str, tools: &[toolkit::ToolPreview]) -> Error {
    let names: Vec<&str> = tools.iter().map(|t| t.export_name.as_str()).collect();
    Error::Usage(format!(
        "the toolkit has no tool export {export:?}; its exports are {names:?}"
    ))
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
    let script = prepare::with_executable(config.worker_exe.as_deref(), || {
        prepare::load(path, &mut |d| (config.on_diagnostic)(d))
    })?;
    supervisor::execute(script, grants, limits, args_json, config)
}

/// `sugarbun eval`: evaluate one expression in a worker under the same
/// grants and caps. The expression's value is the result.
pub fn eval(code: &str, grants: &Grants, limits: &Limits, config: &RunConfig) -> Result<RunOutput> {
    prepare::budget::check_size(code.len(), prepare::budget::MAX_SOURCE_BYTES)?;
    let script = supervisor::Script {
        mode: protocol::Mode::Eval,
        code: code.to_string(),
        source_url: "sugarbun:eval".into(),
        source_map: None,
        export: None,
    };
    supervisor::execute(script, grants, limits, None, config)
}
