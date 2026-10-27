//! Preparing a script for the worker. This all runs in the parent, before
//! the worker exists. Nothing here is sandboxed.
//!
//! Source entry: `npm ci` (when there is a `package.json`), rolldown with the
//! layer 1 resolve hook, the ESM-to-classic-script wrap, then layer 2.
//! `.sugar` file: parse, refuse an unknown format, layer 2 on `code`.

pub mod builtins;
pub mod swc;

use std::any::Any;
use std::borrow::Cow;
use std::os::fd::AsFd;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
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
    Ok(BundleArtifact::new(code, map, warnings))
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
}
