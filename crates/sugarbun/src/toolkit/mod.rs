//! Toolkits: one module whose exported functions are tools.
//!
//! * [`inspect_source`] / [`inspect_path`] read the tools out of a module
//!   without running it (a static parse with oxc) and report structured
//!   diagnostics. They report code facts only: names, parameters, an input
//!   schema, the description, and the raw JSDoc tags. They do not interpret
//!   tags such as `@allowNet`; that is the embedder's job.
//! * [`map_args`] turns a call's named arguments into the export's
//!   positional parameters, by `param_names`.
//!
//! Nothing in a toolkit grants anything: network hosts, environment names,
//! and read paths come only from the caller.

mod inspect;
mod jsdoc;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result};

#[cfg(fuzzing)]
#[doc(hidden)]
pub use inspect::inspect_source_for_fuzzing;
pub use inspect::{inspect_source, inspect_source_with};

/// One exported function, as `sugarbun inspect` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolPreview {
    /// The JavaScript export the call goes to.
    pub export_name: String,
    /// A non-empty `@name` tag, else the export name.
    pub name: String,
    /// A non-empty `@description` tag, else the JSDoc body text, else the
    /// export name with underscores turned into spaces.
    pub description: String,
    /// JSON Schema (an object) for the named arguments, from the parameter
    /// types (or literal defaults), with `@param` text as descriptions.
    pub args_schema: Value,
    /// Parameter names in declaration order: named arguments map onto
    /// positional parameters by this list.
    pub param_names: Vec<String>,
    /// Every JSDoc tag on the tool, in order, uninterpreted.
    pub jsdoc_tags: Vec<JsDocTag>,
    /// 1-based line of the export in the source.
    pub line: u32,
}

/// One JSDoc tag: `@name` without the `@`, and the rest of the tag's text
/// (continuation lines joined by `\n`, trimmed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsDocTag {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A finding from `inspect`. `line` and `column` are 1-based; 0 means the
/// finding is about the whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectDiagnostic {
    pub severity: Severity,
    pub message: String,
    pub line: u32,
    pub column: u32,
}

/// What `sugarbun inspect` prints.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Inspection {
    pub tools: Vec<ToolPreview>,
    pub diagnostics: Vec<InspectDiagnostic>,
}

impl Inspection {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    pub fn tool(&self, export: &str) -> Option<&ToolPreview> {
        self.tools.iter().find(|t| t.export_name == export)
    }

    /// The diagnostics as bundle diagnostics for `file`.
    pub fn prepare_diagnostics(&self, file: &str) -> Vec<crate::Diagnostic> {
        self.diagnostics
            .iter()
            .map(|d| crate::Diagnostic {
                severity: match d.severity {
                    Severity::Error => crate::prepare::Severity::Error,
                    Severity::Warning => crate::prepare::Severity::Warning,
                },
                file: file.to_string(),
                line: d.line,
                column: d.column,
                message: d.message.clone(),
                snippet: None,
            })
            .collect()
    }
}

/// Inspect a source file, or read the tools recorded in a toolkit `.sugar`.
/// `modules` names the embedder's virtual modules the source may import.
pub fn inspect_path(path: &Path, modules: &[String]) -> Result<Inspection> {
    use crate::prepare::budget;
    budget::check_size(path.as_os_str().len(), 4096)?;
    budget::check_size(modules.len(), budget::MAX_MODULES)?;
    for name in modules {
        budget::check_size(name.len(), 4096)?;
    }
    use crate::prepare::process::{self, Output, Request};
    if process::isolated() {
        let Output::Inspection(i) = process::request(
            || {
                Ok(Request::InspectPath {
                    path: path.into(),
                    modules: modules.to_vec(),
                })
            },
            &mut |_| {},
        )?
        else {
            unreachable!()
        };
        return Ok(i);
    }
    match crate::file_kind(path)? {
        crate::FileKind::Source => {
            let text = crate::prepare::budget::text(path, crate::prepare::budget::MAX_SOURCE_BYTES)
                .map_err(|e| Error::Usage(format!("{}: {e}", path.display())))?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(inspect_source_with(&text, &name, modules))
        }
        crate::FileKind::Sugar => {
            let a = crate::artifact::read_sugar(path)?;
            Ok(match a.tools {
                Some(tools) => Inspection {
                    tools,
                    diagnostics: vec![],
                },
                None => Inspection {
                    tools: vec![],
                    diagnostics: vec![InspectDiagnostic {
                        severity: Severity::Error,
                        message: "this .sugar file has no toolkit metadata; bundle the source with `sugarbun bundle --toolkit`".into(),
                        line: 0,
                        column: 0,
                    }],
                },
            })
        }
    }
}

/// Whether a toolkit may import `spec`: relative paths, and the names of
/// virtual modules the embedder supplies.
pub fn import_allowed(spec: &str, modules: &[String]) -> bool {
    spec.starts_with("./") || spec.starts_with("../") || modules.iter().any(|m| m == spec)
}

/// The positional parameters for a call, as a JSON array the prelude
/// spreads. `args` must be an object whose keys are parameter names. A
/// required parameter must be present. An omitted optional parameter is
/// left `undefined` so its default applies.
pub fn map_args(tool: &ToolPreview, args: &Value) -> Result<String> {
    let empty = serde_json::Map::new();
    let obj = match args {
        Value::Null => &empty,
        Value::Object(o) => o,
        _ => {
            return Err(Error::Usage(format!(
                "the arguments to {} must be a JSON object of named parameters",
                tool.export_name
            )));
        }
    };
    if let Some(k) = obj.keys().find(|k| !tool.param_names.contains(k)) {
        return Err(Error::Usage(format!(
            "{} has no parameter {k:?}; its parameters are {:?}",
            tool.export_name, tool.param_names
        )));
    }
    let required: Vec<&str> = tool
        .args_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(r) = required.iter().find(|r| !obj.contains_key(**r)) {
        return Err(Error::Usage(format!(
            "{} needs the parameter {r:?}",
            tool.export_name
        )));
    }
    let call = serde_json::json!({
        "names": tool.param_names,
        "args": Value::Object(obj.clone()),
    });
    Ok(call.to_string())
}

#[cfg(test)]
mod tests;
