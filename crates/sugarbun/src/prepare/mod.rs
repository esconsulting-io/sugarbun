//! Preparing a script for the worker. This all runs in the parent, before
//! the worker exists. Nothing here is sandboxed.
//!
//! Source entry: `npm ci` (when there is a `package.json`), rolldown with the
//! layer 1 resolve hook, the ESM-to-classic-script wrap, then layer 2.
//! `.sugar` file: parse, refuse an unknown format, layer 2 on `code`.

pub mod builtins;
pub mod swc;

use std::borrow::Cow;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use rolldown::plugin::{
    HookResolveIdArgs, HookResolveIdOutput, HookResolveIdReturn, HookUsage, Plugin, PluginContext,
};
use rolldown::{
    Bundler, BundlerOptions, CodeSplittingMode, InputItem, OutputFormat, Platform, SourceMapType,
};

use crate::artifact::{self, BundleArtifact};
use crate::protocol::Mode;
use crate::supervisor::Script;
use crate::{Error, FileKind, Result, file_kind};

pub const BUNDLE_URL: &str = "sugarbun:bundle";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// One finding from the install, the bundler, or a Node built-in check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    pub snippet: Option<String>,
}

impl Diagnostic {
    pub fn error(
        file: &str,
        line: u32,
        column: u32,
        message: String,
        snippet: Option<String>,
    ) -> Self {
        Diagnostic {
            severity: Severity::Error,
            file: file.into(),
            line,
            column,
            message,
            snippet,
        }
    }
    pub fn warning(
        file: &str,
        line: u32,
        column: u32,
        message: String,
        snippet: Option<String>,
    ) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            file: file.into(),
            line,
            column,
            message,
            snippet,
        }
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        if self.line > 0 {
            write!(f, "{}:{}  {sev}  {}", self.file, self.line, self.message)?;
        } else {
            write!(f, "{}  {sev}  {}", self.file, self.message)?;
        }
        if let Some(s) = &self.snippet {
            write!(f, "\n  {s}")?;
        }
        Ok(())
    }
}

/// Turn a path into the [`Script`] the worker runs, preparing it as needed.
pub fn load(path: &Path, report: &mut dyn FnMut(&Diagnostic)) -> Result<Script> {
    match file_kind(path)? {
        FileKind::Source => {
            let a = prepare_source(path, report)?;
            Ok(Script {
                mode: Mode::Module,
                code: a.code,
                source_url: BUNDLE_URL.into(),
                source_map: a.source_map,
            })
        }
        FileKind::Sugar => {
            let a = artifact::read_sugar(path)?;
            check_script(&a.code, a.source_map.as_deref(), report)?;
            Ok(Script {
                mode: Mode::Module,
                code: a.code,
                source_url: BUNDLE_URL.into(),
                source_map: a.source_map,
            })
        }
    }
}

/// Layer 2 on a finished script. Errors fail; warnings are only reported.
pub fn check_script(
    code: &str,
    source_map: Option<&str>,
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<()> {
    finish(swc::check_script(code, source_map, BUNDLE_URL), report)
}

/// Warnings go to `report`. Errors, if any, come back in [`Error::Prepare`].
fn finish(diags: Vec<Diagnostic>, report: &mut dyn FnMut(&Diagnostic)) -> Result<()> {
    let (errors, warnings): (Vec<_>, Vec<_>) = diags.into_iter().partition(Diagnostic::is_error);
    for w in &warnings {
        report(w);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::Prepare(errors))
    }
}

/// The nearest directory at or above `start` holding a `package.json`.
fn find_package_root(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        if d.join("package.json").is_file() {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

fn npm_ci(root: &Path) -> Result<()> {
    let has_lock =
        root.join("package-lock.json").is_file() || root.join("npm-shrinkwrap.json").is_file();
    let pkg = root.join("package.json").display().to_string();
    if !has_lock {
        return Err(Error::Prepare(vec![Diagnostic::error(
            &pkg,
            0,
            0,
            "package.json has no lockfile (package-lock.json); sugarbun runs `npm ci`, which needs one".into(),
            None,
        )]));
    }
    // npm's stdout goes to our stderr. stdout is reserved for the result.
    let stderr = std::io::stderr().as_fd().try_clone_to_owned()?;
    let status = Command::new(std::env::var_os("SUGARBUN_NPM").unwrap_or_else(|| "npm".into()))
        // Install scripts never run: a package's preinstall/postinstall would
        // be arbitrary code on the host, outside the sandbox.
        .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stderr))
        .status()
        .map_err(|e| {
            Error::Prepare(vec![Diagnostic::error(
                &pkg,
                0,
                0,
                format!("could not start npm ci: {e}"),
                None,
            )])
        })?;
    if !status.success() {
        return Err(Error::Prepare(vec![Diagnostic::error(
            &pkg,
            0,
            0,
            format!("npm ci failed ({status})"),
            None,
        )]));
    }
    Ok(())
}

#[derive(Debug)]
struct NodeBuiltinHook {
    root: PathBuf,
    found: Arc<Mutex<Vec<Diagnostic>>>,
}

impl NodeBuiltinHook {
    fn display(&self, p: &str) -> String {
        Path::new(p)
            .strip_prefix(&self.root)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| p.to_string())
    }

    fn package_of(&self, importer: &str) -> String {
        let mut dir = Path::new(importer).parent();
        while let Some(d) = dir {
            if let Ok(text) = std::fs::read_to_string(d.join("package.json")) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
                    && let Some(n) = v.get("name").and_then(|n| n.as_str())
                {
                    return n.to_string();
                }
                return d
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            dir = d.parent();
        }
        "(no package.json)".into()
    }

    /// The first line in the importer that quotes the specifier.
    fn locate(importer: &str, specifier: &str) -> (u32, Option<String>) {
        let Ok(text) = std::fs::read_to_string(importer) else {
            return (0, None);
        };
        for (i, line) in text.lines().enumerate() {
            if line.contains(&format!("\"{specifier}\""))
                || line.contains(&format!("'{specifier}'"))
                || line.contains(&format!("`{specifier}`"))
            {
                return (i as u32 + 1, Some(line.trim().to_string()));
            }
        }
        (0, None)
    }
}

/// Whether `node_modules/<package>` exists between the importer's directory
/// and the filesystem root, the way Node resolution would look.
fn installed(importer: &str, root: &Path, builtin: &str) -> bool {
    let package = builtin.split('/').next().unwrap_or(builtin);
    let start = if importer.is_empty() {
        root
    } else {
        Path::new(importer).parent().unwrap_or(root)
    };
    start.ancestors().any(|d| {
        d.join("node_modules")
            .join(package)
            .join("package.json")
            .is_file()
    })
}

impl Plugin for NodeBuiltinHook {
    fn name(&self) -> Cow<'static, str> {
        Cow::Borrowed("sugarbun:node-builtins")
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::ResolveId
    }

    async fn resolve_id(
        &self,
        _ctx: &PluginContext,
        args: &HookResolveIdArgs<'_>,
    ) -> HookResolveIdReturn {
        let spec = args.specifier;
        let importer = args.importer.unwrap_or("");
        let message = if let Some(why) = builtins::forbidden_specifier(spec) {
            Some(format!("{why}: {spec}"))
        } else if spec.starts_with("node:") {
            Some(format!(
                "package \"{}\" imports {spec}",
                self.package_of(importer)
            ))
        } else if let Some(b) = builtins::node_builtin(spec) {
            // A bare builtin name (`events`, `buffer`, ...) is fine when a
            // package by that name is installed: it is bundled like any other.
            if installed(importer, &self.root, b) {
                None
            } else {
                Some(format!(
                    "package \"{}\" imports {spec} (a Node built-in; install the npm package of that name to use it)",
                    self.package_of(importer)
                ))
            }
        } else {
            None
        };
        let Some(message) = message else {
            return Ok(None);
        };
        let (line, snippet) = Self::locate(importer, spec);
        self.found.lock().unwrap().push(Diagnostic::error(
            &self.display(importer),
            line,
            0,
            message,
            snippet,
        ));
        // Keep going so every offending import is reported, then fail.
        Ok(Some(HookResolveIdOutput {
            id: format!("\0sugarbun-denied:{spec}").into(),
            external: Some(true.into()),
            ..Default::default()
        }))
    }
}

/// `npm ci`, bundle, both checks. Returns the artifact. Writes nothing.
pub fn prepare_source(entry: &Path, report: &mut dyn FnMut(&Diagnostic)) -> Result<BundleArtifact> {
    let entry = std::fs::canonicalize(entry)
        .map_err(|e| Error::Usage(format!("{}: {e}", entry.display())))?;
    let entry_dir = entry.parent().unwrap_or(Path::new("/")).to_path_buf();
    let root = match find_package_root(&entry_dir) {
        Some(root) => {
            npm_ci(&root)?;
            root
        }
        None => entry_dir,
    };

    let found = Arc::new(Mutex::new(Vec::new()));
    let hook = NodeBuiltinHook {
        root: root.clone(),
        found: found.clone(),
    };
    let options = BundlerOptions {
        input: Some(vec![InputItem {
            import: entry.to_string_lossy().into_owned(),
            ..Default::default()
        }]),
        cwd: Some(root.clone()),
        format: Some(OutputFormat::Esm),
        platform: Some(Platform::Browser),
        sourcemap: Some(SourceMapType::Hidden),
        code_splitting: Some(CodeSplittingMode::Bool(false)),
        // The browser platform would otherwise substitute 'development' here,
        // hiding a bare `process.env` from layer 2.
        define: Some(
            [(
                "process.env.NODE_ENV".to_string(),
                "process.env.NODE_ENV".to_string(),
            )]
            .into_iter()
            .collect(),
        ),
        // Source map paths are relative to the output dir; make that the root.
        dir: Some(root.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let diag_opts = rolldown_error::DiagnosticOptions { cwd: root.clone() };
    let mut bundler = Bundler::with_plugins(options, vec![NodeBuiltinHook::new_shared(hook)])
        .map_err(|e| rolldown_errors(e.iter(), &diag_opts))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|e| Error::Sandbox(format!("bundler runtime: {e}")))?;
    let generated = rt.block_on(bundler.generate());
    let _ = rt.block_on(bundler.close());

    let mut diags: Vec<Diagnostic> = found.lock().unwrap().drain(..).collect();
    let output = match generated {
        Ok(o) => o,
        Err(e) => {
            let mut all = diags;
            if let Error::Prepare(more) = rolldown_errors(e.iter(), &diag_opts) {
                // The hook's own findings are clearer than rolldown's wrapper text.
                if all.is_empty() {
                    all.extend(more);
                }
            }
            finish(all, report)?;
            return Err(Error::Prepare(vec![]));
        }
    };
    for w in &output.warnings {
        diags.push(Diagnostic::warning(
            &entry.display().to_string(),
            0,
            0,
            w.to_diagnostic_with(&diag_opts)
                .convert_to_string(false)
                .trim()
                .to_string(),
            None,
        ));
    }
    if diags.iter().any(Diagnostic::is_error) {
        return finish(diags, report).and(Err(Error::Prepare(vec![])));
    }

    let chunks: Vec<_> = output
        .assets
        .iter()
        .filter_map(|a| match a {
            rolldown_common::Output::Chunk(c) => Some(c.clone()),
            _ => None,
        })
        .collect();
    if chunks.len() != 1 {
        return Err(Error::Prepare(vec![Diagnostic::error(
            &entry.display().to_string(),
            0,
            0,
            format!(
                "the bundler produced {} chunks; sugarbun needs exactly one script",
                chunks.len()
            ),
            None,
        )]));
    }
    let chunk = &chunks[0];
    let code = swc::wrap_esm(&chunk.code, BUNDLE_URL).map_err(|d| Error::Prepare(vec![d]))?;
    let map = chunk
        .map
        .as_ref()
        .and_then(|m| swc::shift_source_map(&m.to_json_string()));

    diags.extend(swc::check_script(&code, map.as_deref(), BUNDLE_URL));
    let warnings: Vec<Diagnostic> = diags.iter().filter(|d| !d.is_error()).cloned().collect();
    finish(diags, report)?;
    Ok(BundleArtifact::new(code, map, warnings))
}

fn rolldown_errors<'a>(
    errs: impl Iterator<Item = &'a rolldown_error::BuildDiagnostic>,
    opts: &rolldown_error::DiagnosticOptions,
) -> Error {
    Error::Prepare(
        errs.map(|e| {
            Diagnostic::error(
                "bundle",
                0,
                0,
                e.to_diagnostic_with(opts)
                    .convert_to_string(false)
                    .trim()
                    .to_string(),
                None,
            )
        })
        .collect(),
    )
}
