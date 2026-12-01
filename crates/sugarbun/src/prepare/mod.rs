//! Preparing source for a worker. On Linux/macOS the public entry points
//! re-exec a matching CLI in a disposable helper under fixed time, memory and
//! input budgets. See [`budget`] and [`with_executable`]. No guest JS or package
//! manager runs during preparation. Low-level [`swc`] functions are trusted
//! in-process primitives; their caller must supply an isolation boundary.
//! Android remains a trusted, in-process embedding target.

pub mod budget;
pub mod builtins;
pub(crate) mod process;
pub use process::{helper_main, with_executable};
pub mod swc;

use std::any::Any;
use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rolldown::plugin::{
    HookLoadArgs, HookLoadReturn, HookResolveIdArgs, HookResolveIdOutput, HookResolveIdReturn,
    HookUsage, Plugin, PluginContext, SharedLoadPluginContext,
};
use rolldown::{
    Bundler, BundlerOptions, CodeSplittingMode, InputItem, OutputFormat, Platform, SourceMapType,
};
use rolldown_common::ImportKind;

/// Source extensions the bundler may read. Everything else (`.txt`, `.env`,
/// `.pem`, `.wasm`, assets) is refused, so a host file cannot be inlined.
pub const ALLOWED_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "mjs", "cjs", "json"];

use crate::artifact::{self, BundleArtifact};
use crate::protocol::Mode;
use crate::supervisor::Script;
use crate::{Error, FileKind, Result, file_kind};

pub const BUNDLE_URL: &str = "sugarbun:bundle";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Severity {
    Error,
    Warning,
}

/// One finding from the install, the bundler, or a Node built-in check.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// The longest snippet a diagnostic prints, in characters.
const SNIPPET_MAX: usize = 160;

/// A source line as a diagnostic shows it: trimmed and, when it is long (one
/// line of minified code can be megabytes), cut to a window around `column`
/// (in characters, 0-based) with "…" where text was left out.
pub(crate) fn snippet(line: &str, column: usize) -> String {
    let lead = line.chars().take_while(|c| c.is_whitespace()).count();
    let chars: Vec<char> = line.trim().chars().collect();
    if chars.len() <= SNIPPET_MAX {
        return chars.into_iter().collect();
    }
    let at = column.saturating_sub(lead).min(chars.len());
    let start = at
        .saturating_sub(SNIPPET_MAX / 2)
        .min(chars.len() - SNIPPET_MAX);
    let end = start + SNIPPET_MAX;
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    out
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
                export: None,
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
                export: None,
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
    budget::check_size(code.len(), budget::MAX_ARTIFACT_BYTES)?;
    if let Some(map) = source_map {
        budget::check_size(map.len(), budget::MAX_ARTIFACT_BYTES)?;
    }
    if process::isolated() {
        process::request(
            || {
                Ok(process::Request::Check {
                    code: code.into(),
                    map: source_map.map(str::to_owned),
                })
            },
            report,
        )?;
        return Ok(());
    }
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

fn prep_err(file: &str, message: String) -> Error {
    Error::Prepare(vec![Diagnostic::error(file, 0, 0, message, None)])
}

/// Whether `package.json` declares any dependency the bundle could need.
fn declares_dependencies(pkg: &serde_json::Value) -> bool {
    ["dependencies", "optionalDependencies", "peerDependencies"]
        .iter()
        .any(|k| {
            pkg.get(*k)
                .and_then(|v| v.as_object())
                .is_some_and(|o| !o.is_empty())
        })
}

/// sugarbun never runs a package manager. When the project declares
/// dependencies, the developer installs them first; sugarbun only reads the
/// `node_modules` that is already there.
fn check_installed(root: &Path) -> Result<()> {
    let pkg_path = root.join("package.json");
    let text = match budget::text(&pkg_path, budget::MAX_SOURCE_BYTES) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(prep_err(&pkg_path.display().to_string(), e.to_string())),
    };
    let shown = pkg_path.display().to_string();
    let pkg: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| prep_err(&shown, format!("package.json is not valid JSON: {e}")))?;
    if declares_dependencies(&pkg) && !root.join("node_modules").is_dir() {
        return Err(prep_err(
            &shown,
            "package.json declares dependencies but there is no node_modules next to it. \
             sugarbun does not install packages: run `npm ci --ignore-scripts` (or your package manager) \
             yourself, then run sugarbun again"
                .into(),
        ));
    }
    Ok(())
}

/// Refuse a lockfile that points anywhere but an https registry tarball with
/// an integrity hash: no `git+`, `github:`, `file:`, `link:`, or `http:`.
/// sugarbun does not install from it; this keeps a project from pinning a
/// dependency that was never a registry package.
fn check_lockfile(root: &Path) -> Result<()> {
    let path = ["package-lock.json", "npm-shrinkwrap.json"]
        .iter()
        .map(|f| root.join(f))
        .find(|p| p.is_file());
    let Some(path) = path else {
        return Ok(());
    };
    let shown = path.display().to_string();
    let text = budget::text(&path, budget::MAX_SOURCE_BYTES)
        .map_err(|e| prep_err(&shown, e.to_string()))?;
    let lock: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| prep_err(&shown, format!("lockfile is not valid JSON: {e}")))?;
    let mut problems = Vec::new();
    lockfile_entries(&lock, "", &mut problems);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error::Prepare(
            problems
                .into_iter()
                .map(|m| Diagnostic::error(&shown, 0, 0, m, None))
                .collect(),
        ))
    }
}

/// Walk both lockfile shapes (v2/v3 `packages`, v1 nested `dependencies`).
fn lockfile_entries(node: &serde_json::Value, name: &str, problems: &mut Vec<String>) {
    let Some(obj) = node.as_object() else { return };
    let label = if name.is_empty() { "(root)" } else { name };
    if obj.get("link").and_then(|v| v.as_bool()) == Some(true) {
        problems.push(format!(
            "lockfile entry {label:?} is a link: dependency; only registry tarballs are allowed"
        ));
    }
    for key in ["resolved", "version"] {
        let Some(v) = obj.get(key).and_then(|v| v.as_str()) else {
            continue;
        };
        let lower = v.to_ascii_lowercase();
        let bad = [
            "git+",
            "git:",
            "git@",
            "github:",
            "gitlab:",
            "bitbucket:",
            "file:",
            "link:",
            "http:",
            "ssh:",
        ]
        .iter()
        .find(|p| lower.starts_with(*p));
        if let Some(p) = bad {
            problems.push(format!(
                "lockfile entry {label:?} {key} {v:?} is a {p} source; only https registry tarballs with an integrity hash are allowed"
            ));
        }
    }
    if let Some(resolved) = obj.get("resolved").and_then(|v| v.as_str()) {
        if !resolved.to_ascii_lowercase().starts_with("https://") {
            if !problems
                .iter()
                .any(|m| m.contains(&format!("{label:?} resolved")))
            {
                problems.push(format!(
                    "lockfile entry {label:?} resolved {resolved:?} is not an https registry tarball"
                ));
            }
        } else if obj
            .get("integrity")
            .and_then(|v| v.as_str())
            .is_none_or(|i| i.is_empty())
        {
            problems.push(format!(
                "lockfile entry {label:?} resolved {resolved:?} has no integrity hash"
            ));
        }
    }
    for key in ["packages", "dependencies"] {
        if let Some(children) = obj.get(key).and_then(|v| v.as_object()) {
            for (child, v) in children {
                // In v1 `dependencies` and in package.json-shaped entries the
                // values can be plain version strings; only objects are entries.
                if v.is_object() {
                    lockfile_entries(v, child, problems);
                }
            }
        }
    }
}

/// Why `resolved` may not go into the bundle, or `None` when it may: it must
/// canonicalize (following every symlink and `..`) to a path under `root`,
/// with an allowed source extension.
fn confinement(root: &Path, resolved: &str) -> Result<PathBuf, String> {
    let clean = resolved.split(['?', '#']).next().unwrap_or(resolved);
    let canon = std::fs::canonicalize(clean).map_err(|e| format!("cannot be read ({e})"))?;
    if !canon.starts_with(root) {
        return Err(format!("is outside the project root {}", root.display()));
    }
    let ext = canon.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ALLOWED_EXTENSIONS.contains(&ext) {
        let what = if ext.is_empty() {
            "a file with no extension".to_string()
        } else {
            format!("a .{ext} file")
        };
        return Err(format!(
            "is {what}; only .ts, .tsx, .js, .mjs, .cjs, and .json are bundled"
        ));
    }
    Ok(canon)
}

#[derive(Debug)]
struct NodeBuiltinHook {
    root: PathBuf,
    found: Arc<Mutex<Vec<Diagnostic>>>,
    /// Toolkit import policy: only relative imports and the virtual modules.
    toolkit: bool,
    /// Embedder-supplied modules: bare specifier -> TypeScript source.
    modules: Arc<Vec<(String, String)>>,
    budget: Mutex<(usize, usize)>,
}

/// The resolved id of an embedder-supplied module.
const VIRTUAL_PREFIX: &str = "\0sugarbun-module:";

/// The resolved id of a Node built-in that a dependency imports dynamically.
/// The module throws when evaluated, so that `import()` rejects if it runs.
const UNAVAILABLE_PREFIX: &str = "\0sugarbun-unavailable:";

/// How to bundle.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PrepareOptions {
    /// Inspect the entry first (its errors fail the bundle), apply the
    /// toolkit import policy, and record the tools in the artifact.
    pub toolkit: bool,
    /// Virtual modules the embedder supplies: an import of exactly `name`
    /// resolves to `source` (TypeScript or JavaScript), which is bundled
    /// like any other module. In toolkit mode these names are the only bare
    /// imports allowed.
    pub modules: Vec<(String, String)>,
}

impl PrepareOptions {
    pub fn toolkit() -> Self {
        PrepareOptions {
            toolkit: true,
            modules: vec![],
        }
    }

    pub fn module_names(&self) -> Vec<String> {
        self.modules.iter().map(|(n, _)| n.clone()).collect()
    }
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
        while let Some(d) = dir.filter(|d| d.starts_with(&self.root)) {
            if let Ok(text) = budget::text(&d.join("package.json"), budget::MAX_SOURCE_BYTES) {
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
        let Ok(text) = budget::text(Path::new(importer), budget::MAX_SOURCE_BYTES) else {
            return (0, None);
        };
        for (i, line) in text.lines().enumerate() {
            let found = ['"', '\'', '`']
                .iter()
                .find_map(|q| line.find(&format!("{q}{specifier}{q}")));
            if let Some(at) = found {
                let column = line[..at].chars().count();
                return (i as u32 + 1, Some(snippet(line, column)));
            }
        }
        (0, None)
    }

    /// A dependency's `import("node:fs")` is a warning, not an error: it
    /// fails only if it runs, and packages that work in several runtimes
    /// (Pyodide, Emscripten output) load Node modules this way on their Node
    /// path alone. The import resolves to a module that throws.
    fn unavailable(&self, importer: &str, spec: &str) -> HookResolveIdReturn {
        let (line, snippet) = Self::locate(importer, spec);
        self.found.lock().unwrap().push(Diagnostic::warning(
            &self.display(importer),
            line,
            0,
            format!(
                "package \"{}\" imports {spec} dynamically (a warning, not an error: \
                 that import() rejects only if this code runs)",
                self.package_of(importer)
            ),
            snippet,
        ));
        Ok(Some(HookResolveIdOutput {
            id: format!("{UNAVAILABLE_PREFIX}{spec}").into(),
            ..Default::default()
        }))
    }

    fn deny(&self, importer: &str, spec: &str, message: String) -> HookResolveIdReturn {
        let (line, snippet) = Self::locate(importer, spec);
        let file = if importer.is_empty() {
            "(entry)".to_string()
        } else {
            self.display(importer)
        };
        self.found
            .lock()
            .unwrap()
            .push(Diagnostic::error(&file, line, 0, message, snippet));
        // Keep going so every offending import is reported, then fail.
        Ok(Some(HookResolveIdOutput {
            id: format!("\0sugarbun-denied:{spec}").into(),
            external: Some(true.into()),
            ..Default::default()
        }))
    }
}

/// Whether `node_modules/<package>` exists between the importer's directory
/// and the project root, the way Node resolution would look (confined).
fn installed(importer: &str, root: &Path, builtin: &str) -> bool {
    let package = builtin.split('/').next().unwrap_or(builtin);
    let start = if importer.is_empty() {
        root
    } else {
        Path::new(importer).parent().unwrap_or(root)
    };
    start
        .ancestors()
        .take_while(|d| d.starts_with(root))
        .any(|d| {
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
        HookUsage::ResolveId | HookUsage::Load
    }

    async fn resolve_id(
        &self,
        ctx: &PluginContext,
        args: &HookResolveIdArgs<'_>,
    ) -> HookResolveIdReturn {
        let spec = args.specifier;
        let importer = args.importer.unwrap_or("");
        if args.importer.is_some() && self.modules.iter().any(|(n, _)| n == spec) {
            return Ok(Some(HookResolveIdOutput {
                id: format!("{VIRTUAL_PREFIX}{spec}").into(),
                ..Default::default()
            }));
        }
        let names: Vec<String> = self.modules.iter().map(|(n, _)| n.clone()).collect();
        let message = if self.toolkit
            && args.importer.is_some()
            && !crate::toolkit::import_allowed(spec, &names)
        {
            Some(format!(
                "'source' contains disallowed external import '{spec}'"
            ))
        } else if let Some(why) = builtins::forbidden_specifier(spec) {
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
        if let Some(message) = message {
            if !self.toolkit
                && args.kind == ImportKind::DynamicImport
                && builtins::node_builtin(spec).is_some()
                && Path::new(importer)
                    .strip_prefix(&self.root)
                    .is_ok_and(|rel| swc::is_dependency_path(&rel.to_string_lossy()))
            {
                return self.unavailable(importer, spec);
            }
            return self.deny(importer, spec, message);
        }
        // Confinement: resolve it the way the bundler will, then require the
        // real (canonical) path to stay under the project root with a source
        // extension. This is what keeps `import "/home/u/.aws/creds.json"`,
        // `import "../secret.txt"`, and a node_modules symlink out of the bundle.
        let resolved = match ctx.resolve(spec, args.importer, None).await? {
            Ok(r) if !r.external.is_external() => r,
            // Not found, or external: rolldown reports it the usual way.
            _ => return Ok(None),
        };
        let id = resolved.id.as_str().to_string();
        if id.starts_with('\0')
            || !Path::new(id.split(['?', '#']).next().unwrap_or("")).is_absolute()
        {
            // Virtual modules carry no host bytes.
            return Ok(None);
        }
        match confinement(&self.root, &id) {
            Ok(_) => Ok(None),
            Err(why) => self.deny(
                importer,
                spec,
                format!(
                    "package \"{}\" imports {spec:?}, which resolves to {id} and {why}",
                    self.package_of(importer)
                ),
            ),
        }
    }

    /// The backstop for every file the bundler reads, including the entry
    /// and package `main` files it resolves on its own.
    async fn load(&self, _ctx: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        let id = args.id;
        if let Some(name) = id.strip_prefix(VIRTUAL_PREFIX) {
            let source = self
                .modules
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, src)| src.clone())
                .unwrap_or_default();
            return Ok(Some(rolldown::plugin::HookLoadOutput {
                code: source.into(),
                module_type: Some(rolldown_common::ModuleType::Ts),
                ..Default::default()
            }));
        }
        if let Some(spec) = id.strip_prefix(UNAVAILABLE_PREFIX) {
            let message = format!("{spec} is not available in sugarbun");
            return Ok(Some(rolldown::plugin::HookLoadOutput {
                code: format!("throw new Error({});\n", serde_json::to_string(&message)?).into(),
                module_type: Some(rolldown_common::ModuleType::Js),
                ..Default::default()
            }));
        }
        let clean = id.split(['?', '#']).next().unwrap_or(id);
        if id.starts_with('\0') || !Path::new(clean).is_absolute() {
            return Ok(None);
        }
        if let Err(why) = confinement(&self.root, id) {
            let message = format!("the bundle would read {id}, which {why}");
            self.found.lock().unwrap().push(Diagnostic::error(
                &self.display(id),
                0,
                0,
                message.clone(),
                None,
            ));
            anyhow::bail!(message);
        }
        let code = budget::text(Path::new(clean), budget::MAX_SOURCE_BYTES).inspect_err(|e| {
            self.found.lock().unwrap().push(Diagnostic::error(
                &self.display(id),
                0,
                0,
                e.to_string(),
                None,
            ));
        })?;
        let mut used = self.budget.lock().unwrap();
        used.0 += 1;
        used.1 += code.len();
        if used.0 > budget::MAX_MODULES || used.1 > budget::MAX_TOTAL_SOURCE_BYTES {
            anyhow::bail!("preparation exceeds module count or aggregate source byte budget");
        }
        Ok(Some(rolldown::plugin::HookLoadOutput {
            code: code.into(),
            ..Default::default()
        }))
    }
}

/// The project root for an entry in `dir`: the nearest directory from `dir`
/// upward that holds a `package.json`. The walk stops before `$HOME` and `/`,
/// which are never the root. With no `package.json` below them the root is
/// `dir` itself.
fn project_root(
    dir: &Path,
    home: Option<&Path>,
    has_package_json: impl Fn(&Path) -> bool,
) -> PathBuf {
    dir.ancestors()
        .take_while(|d| d.parent().is_some() && Some(*d) != home)
        .find(|d| has_package_json(d))
        .unwrap_or(dir)
        .to_path_buf()
}

/// Bundle and run both checks. Returns the artifact. Writes nothing and runs
/// no package manager.
///
/// The project root is the nearest `package.json` directory at or above the
/// entry, never `$HOME` or `/` (see `project_root`). The bundler may read
/// nothing outside it.
pub fn prepare_source(entry: &Path, report: &mut dyn FnMut(&Diagnostic)) -> Result<BundleArtifact> {
    prepare_source_as(entry, &PrepareOptions::default(), report)
}

/// [`prepare_source`] with options. As a toolkit the entry is inspected
/// first (its errors fail the bundle), every import must pass the toolkit
/// import policy, and the artifact records the tools.
pub fn prepare_source_as(
    entry: &Path,
    opts: &PrepareOptions,
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<BundleArtifact> {
    validate_options(opts)?;
    budget::check_size(entry.as_os_str().len(), 4096)?;
    if process::isolated() {
        let process::Output::Bundle(a) = process::request(
            || {
                Ok(process::Request::Bundle {
                    path: entry.into(),
                    options: opts.clone(),
                })
            },
            report,
        )?
        else {
            unreachable!()
        };
        return Ok(a);
    }
    let toolkit = opts.toolkit;
    for (name, _) in &opts.modules {
        if name.is_empty() || name.starts_with('.') || name.starts_with('/') || name.contains('\0')
        {
            return Err(Error::Usage(format!(
                "{name:?} cannot name a virtual module; use a bare specifier such as \"@host/sdk\""
            )));
        }
    }
    let entry = std::fs::canonicalize(entry)
        .map_err(|e| Error::Usage(format!("{}: {e}", entry.display())))?;
    let inspection = if toolkit {
        let i = crate::toolkit::inspect_path(&entry, &opts.module_names())?;
        let shown = entry
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let diags = i.prepare_diagnostics(&shown);
        if i.has_errors() {
            finish(diags, report)?;
        } else {
            for d in &diags {
                report(d);
            }
        }
        Some(i)
    } else {
        None
    };
    let dir = entry.parent().unwrap_or(Path::new("/"));
    let home = std::env::var_os("HOME").and_then(|h| std::fs::canonicalize(h).ok());
    let root = project_root(dir, home.as_deref(), |d| d.join("package.json").is_file());
    if root.parent().is_none() || home.as_deref() == Some(root.as_path()) {
        return Err(Error::Usage(format!(
            "{}: the entry's directory {} would be the project root, and / or $HOME cannot be one; \
             put the tool in its own directory",
            entry.display(),
            root.display()
        )));
    }
    check_lockfile(&root)?;
    check_installed(&root)?;

    let found = Arc::new(Mutex::new(Vec::new()));
    let hook = NodeBuiltinHook {
        root: root.clone(),
        found: found.clone(),
        toolkit,
        modules: Arc::new(opts.modules.clone()),
        budget: Mutex::new((
            opts.modules.len(),
            opts.modules.iter().map(|(_, s)| s.len()).sum(),
        )),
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
    // rolldown 1.2.15 debug-asserts in code_splitting when a module is included
    // but reachable from no entry. zod's locale barrels (`v4/locales/ar.js`) do
    // this when a namespace import is kept alive by direct `eval`, which is how
    // `@cursor/sdk/bundled` is built. The assert aborts the process before the
    // Node imports this hook already recorded can be reported. Catch it and
    // report those findings, or the module the bundler was on.
    let generated = catch_bundler_panic(AssertUnwindSafe(|| rt.block_on(bundler.generate())));
    let _ = catch_bundler_panic(AssertUnwindSafe(|| {
        let _ = rt.block_on(bundler.close());
    }));

    let mut diags = take_hook_diags(&found);
    let output = match generated {
        Err(payload) => {
            if !diags.iter().any(Diagnostic::is_error) {
                diags.push(bundler_crash(&root, payload.as_ref()));
            }
            finish(diags, report)?;
            return Err(Error::Prepare(vec![]));
        }
        Ok(Ok(o)) => o,
        Ok(Err(e)) => {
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
    Ok(match inspection {
        Some(i) => BundleArtifact::toolkit(code, map, i.tools, warnings),
        None => BundleArtifact::new(code, map, warnings),
    })
}

/// Bundle a single module given as a string, with no `node_modules`: it is
/// written as `filename` into a fresh private directory (with an empty
/// `package.json`, so that directory is the project root), bundled, and the
/// directory removed. Relative imports therefore resolve to nothing.
pub fn prepare_string(
    source: &str,
    filename: &str,
    opts: &PrepareOptions,
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<BundleArtifact> {
    budget::check_size(source.len(), budget::MAX_SOURCE_BYTES)?;
    budget::check_size(filename.len(), 4096)?;
    validate_options(opts)?;
    if filename.is_empty()
        || filename.contains('/')
        || filename.starts_with('.')
        || file_kind(Path::new(filename))? != FileKind::Source
    {
        return Err(Error::Usage(format!(
            "{filename:?}: the source name must be a plain file name ending in .ts, .js, .mjs, or .cjs"
        )));
    }
    if process::isolated() {
        let process::Output::Bundle(a) = process::request(
            || {
                Ok(process::Request::Source {
                    source: source.into(),
                    name: filename.into(),
                    options: opts.clone(),
                })
            },
            report,
        )?
        else {
            unreachable!()
        };
        return Ok(a);
    }
    let dir = private_dir()?;
    let result = (|| {
        std::fs::write(dir.join("package.json"), "{}\n")?;
        std::fs::write(dir.join(filename), source)?;
        prepare_source_as(&dir.join(filename), opts, report)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn validate_options(opts: &PrepareOptions) -> Result<()> {
    budget::check_size(opts.modules.len(), budget::MAX_MODULES)?;
    let mut total = 0usize;
    for (name, source) in &opts.modules {
        budget::check_size(name.len(), 4096)?;
        budget::check_size(source.len(), budget::MAX_SOURCE_BYTES)?;
        total = total.saturating_add(source.len());
    }
    budget::check_size(total, budget::MAX_TOTAL_SOURCE_BYTES)?;
    Ok(())
}

fn private_dir() -> Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::fs::canonicalize(std::env::temp_dir())?;
    for _ in 0..16 {
        let mut r = [0u8; 8];
        getrandom::fill(&mut r).map_err(|e| Error::Sandbox(format!("getrandom: {e}")))?;
        let name: String = r.iter().map(|b| format!("{b:02x}")).collect();
        let dir = base.join(format!("sugarbun-src-{name}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Sandbox(
        "could not create a private temporary directory".into(),
    ))
}

fn take_hook_diags(found: &Mutex<Vec<Diagnostic>>) -> Vec<Diagnostic> {
    match found.lock() {
        Ok(mut guard) => guard.drain(..).collect(),
        Err(poisoned) => poisoned.into_inner().drain(..).collect(),
    }
}

/// Run `f` and turn a panic into `Err`, without the default hook printing a
/// backtrace. The hook is process-global, so bundler calls take a lock around
/// the swap and put the previous hook back before returning.
fn catch_bundler_panic<T>(
    f: impl FnOnce() -> T + std::panic::UnwindSafe,
) -> std::thread::Result<T> {
    static HOOK: Mutex<()> = Mutex::new(());
    let _guard = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_: &PanicHookInfo<'_>| {}));
    let restore = RestoreHook(Some(previous));
    let result = catch_unwind(f);
    drop(restore);
    result
}

type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>;

struct RestoreHook(Option<PanicHook>);

impl Drop for RestoreHook {
    fn drop(&mut self) {
        if let Some(hook) = self.0.take() {
            std::panic::set_hook(hook);
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".into()
    }
}

/// The module named in rolldown's `StableModuleId { inner: "..." }` assert.
fn module_from_panic(message: &str) -> Option<String> {
    let mut rest = message;
    let mut found = None;
    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('"') else { break };
        let candidate = &rest[..end];
        if candidate.ends_with(".js")
            || candidate.ends_with(".mjs")
            || candidate.ends_with(".cjs")
            || candidate.ends_with(".ts")
        {
            found = Some(candidate.to_string());
        }
        rest = &rest[end + 1..];
    }
    found
}

fn bundler_crash(root: &Path, payload: &(dyn Any + Send)) -> Diagnostic {
    let message = panic_message(payload);
    let module = module_from_panic(&message);
    let file = module
        .as_deref()
        .map(|id| {
            // Rolldown escapes a virtual-module NUL prefix as `\0`.
            let id = id
                .strip_prefix('\0')
                .or_else(|| id.strip_prefix("\\0"))
                .unwrap_or(id);
            Path::new(id)
                .strip_prefix(root)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| id.to_string())
        })
        .unwrap_or_else(|| "bundle".into());
    let text = if module.is_some() {
        "the bundler crashed while building this module instead of reporting an error".into()
    } else {
        let one = message.lines().next().unwrap_or("unknown panic").trim();
        format!("the bundler crashed instead of reporting an error: {one}")
    };
    Diagnostic::error(&file, 0, 0, text, None)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_are_trimmed_and_long_lines_are_cut_around_the_column() {
        assert_eq!(
            snippet("    return process.env;  ", 11),
            "return process.env;"
        );
        let long = format!("  {}process.env{}", "a".repeat(5000), "b".repeat(5000));
        let s = snippet(&long, 2 + 5000);
        assert_eq!(s.chars().count(), SNIPPET_MAX + 2, "{s}");
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
        assert!(s.contains("process.env"), "{s}");
        // At either end of the line, only one side is cut.
        assert!(snippet(&long, 0).starts_with("aaa"));
        assert!(snippet(&long, 99_999).ends_with("bbb"));
        // Multi-byte characters are never split.
        let wide = "é".repeat(1000);
        assert_eq!(snippet(&wide, 500).chars().count(), SNIPPET_MAX + 2);
    }

    fn write(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// Namespace re-export barrel shaped like zod's `v4/locales`, kept alive by
    /// direct `eval`. rolldown 1.2.15 includes `locales/ar.js` and then
    /// debug-asserts because no entry can reach it.
    fn locale_barrel(dir: &Path) {
        write(
            dir,
            "pkg/package.json",
            r#"{"name":"locales","type":"module","sideEffects":false}"#,
        );
        write(dir, "pkg/util.js", "export const tag = \"t\";\n");
        write(
            dir,
            "pkg/checks.js",
            "export { tag as length } from \"./util.js\";\n",
        );
        write(
            dir,
            "pkg/locales/ar.js",
            "import * as util from \"../util.js\";\nexport default function () { return { localeError: \"ar-\" + util.tag }; }\n",
        );
        write(
            dir,
            "pkg/locales/en.js",
            "import * as util from \"../util.js\";\nexport default function () { return { localeError: \"en-\" + util.tag }; }\n",
        );
        write(
            dir,
            "pkg/locales/index.js",
            "export { default as ar } from \"./ar.js\";\nexport { default as en } from \"./en.js\";\n",
        );
        write(
            dir,
            "pkg/classic/external.js",
            "import en from \"../locales/en.js\";\nexport * as locales from \"../locales/index.js\";\nexport * from \"../checks.js\";\nexport function string() { return en().localeError; }\n",
        );
        write(
            dir,
            "pkg/classic/index.js",
            "import * as z from \"./external.js\";\nexport * from \"./external.js\";\nexport { z, z as default };\n",
        );
        write(
            dir,
            "pkg/index.js",
            "import * as z4 from \"./classic/external.js\";\nexport * from \"./classic/index.js\";\nexport { z4 as default };\n",
        );
    }

    #[test]
    fn panic_message_names_the_locale_module() {
        let message = "Empty bits means the module is not reachable, so it should bail out with `is_included: false` StableModuleId { inner: \"node_modules/zod/v4/locales/ar.js\" }";
        assert_eq!(
            module_from_panic(message).as_deref(),
            Some("node_modules/zod/v4/locales/ar.js")
        );
        let arc = "StableModuleId { inner: ArcStr(\"pkg/locales/ar.js\") }";
        assert_eq!(module_from_panic(arc).as_deref(), Some("pkg/locales/ar.js"));
    }

    #[test]
    fn plain_script_still_bundles() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tool.js", "export default () => 1;\n");
        crate::check(&dir.path().join("tool.js"), &mut |_| {}).unwrap();
    }

    #[test]
    fn node_import_is_reported_when_the_bundler_would_panic() {
        let dir = tempfile::tempdir().unwrap();
        locale_barrel(dir.path());
        write(
            dir.path(),
            "tool.js",
            "import * as z from \"./pkg/index.js\";\nimport fs from \"node:fs\";\nexport default function run(s) { return eval(s) + typeof fs; }\n",
        );
        let err = crate::check(&dir.path().join("tool.js"), &mut |_| {}).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("imports node:fs"), "{msg}");
        assert!(!msg.contains("panicked"), "{msg}");
        assert!(!msg.contains("Empty bits"), "{msg}");
    }

    #[test]
    fn unreachable_locale_crash_is_a_diagnostic() {
        let dir = tempfile::tempdir().unwrap();
        locale_barrel(dir.path());
        write(
            dir.path(),
            "tool.js",
            "import * as z from \"./pkg/index.js\";\nexport default function run(s) { return eval(s); }\n",
        );
        let err = crate::check(&dir.path().join("tool.js"), &mut |_| {}).unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains("panicked"), "{msg}");
        assert!(!msg.contains("Empty bits"), "{msg}");
        if cfg!(debug_assertions) {
            assert!(
                msg.contains("the bundler crashed while building this module"),
                "{msg}"
            );
            assert!(msg.contains(".js"), "{msg}");
        } else {
            assert!(msg.contains("chunks"), "{msg}");
        }
    }

    fn root(dir: &str, home: Option<&str>, packages: &[&str]) -> PathBuf {
        project_root(Path::new(dir), home.map(Path::new), |d| {
            packages.iter().any(|p| Path::new(p) == d)
        })
    }

    #[test]
    fn nearest_package_json_wins() {
        let pk = ["/w/proj", "/w/proj/pkg"];
        assert_eq!(root("/w/proj/src", None, &pk), Path::new("/w/proj"));
        assert_eq!(root("/w/proj/pkg/src", None, &pk), Path::new("/w/proj/pkg"));
        assert_eq!(root("/w/proj", None, &pk), Path::new("/w/proj"));
    }

    #[test]
    fn the_walk_stops_before_home_and_slash() {
        let home = Some("/home/me");
        assert_eq!(
            root("/home/me/tool/src", home, &["/home/me", "/home", "/"]),
            Path::new("/home/me/tool/src")
        );
        assert_eq!(
            root("/opt/tool/src", None, &["/"]),
            Path::new("/opt/tool/src")
        );
        assert_eq!(
            root("/home/me/a/b", home, &["/home/me/a"]),
            Path::new("/home/me/a")
        );
        // An entry directly in $HOME falls back to $HOME, which the caller refuses.
        assert_eq!(root("/home/me", home, &["/home/me"]), Path::new("/home/me"));
    }
}
