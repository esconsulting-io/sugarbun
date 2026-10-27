//! Preparing a script for the worker. This all runs in the parent, before
//! the worker exists. Nothing here is sandboxed, so the bundler treats the
//! project as hostile input.
//!
//! Source entry: confine the bundler to the project root, bundle from the
//! developer's existing `node_modules` (sugarbun never runs a package
//! manager), run the layer 1 resolve hook and layer 2, and wrap the result.
//! `.sugar` file: parse, refuse an unknown format, layer 2 on `code`.

pub mod builtins;
pub mod swc;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rolldown::plugin::{
    HookLoadArgs, HookLoadReturn, HookResolveIdArgs, HookResolveIdOutput, HookResolveIdReturn,
    HookUsage, Plugin, PluginContext, SharedLoadPluginContext,
};
use rolldown::{
    Bundler, BundlerOptions, CodeSplittingMode, InputItem, OutputFormat, Platform, SourceMapType,
};

/// Source extensions the bundler may read. Everything else (`.txt`, `.env`,
/// `.pem`, `.wasm`, assets) is refused, so a host file cannot be inlined.
pub const ALLOWED_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "mjs", "cjs", "json"];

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
    let Ok(text) = std::fs::read_to_string(&pkg_path) else {
        return Ok(());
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
    let text = std::fs::read_to_string(&path).map_err(|e| prep_err(&shown, e.to_string()))?;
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
        if let Some(message) = message {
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
        Ok(None)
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
    let entry = std::fs::canonicalize(entry)
        .map_err(|e| Error::Usage(format!("{}: {e}", entry.display())))?;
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

#[cfg(test)]
mod tests {
    use super::project_root;
    use std::path::{Path, PathBuf};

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
