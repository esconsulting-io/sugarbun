//! Toolkits: one module whose exported functions are tools.
//!
//! * [`inspect_source`] / [`inspect_path`] read the tools out of a module
//!   without running it (a static parse with oxc) and report structured
//!   diagnostics.
//! * [`map_args`] turns a call's named arguments into the export's
//!   positional parameters, by `param_names`.
//! * [`effective_grants`] narrows a call's network grant to the tool's
//!   `@allowNet`.
//!
//! The format is AgentFlow's (JSDoc tags on `export function` declarations,
//! TypeScript parameter types for `args_schema`); see docs/decisions.md.

mod inspect;
mod jsdoc;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::permissions::Grants;
use crate::{Error, Result};

pub use inspect::inspect_source;

/// The one bare specifier a toolkit may import. Everything else must be
/// relative (`./`, `../`).
pub const SANDBOX_MODULE: &str = "@agentflow/sandbox";

/// At most this many hosts in one `@allowNet`.
pub const MAX_ALLOW_NET: usize = 10;

/// One exported function, as `sugarbun inspect` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolPreview {
    /// The JavaScript export the call goes to.
    pub export_name: String,
    /// `@name`, else the export name.
    pub name: String,
    pub description: String,
    /// JSON Schema (an object) for the named arguments.
    pub args_schema: Value,
    /// Parameter names in declaration order: named arguments map onto
    /// positional parameters by this list.
    pub param_names: Vec<String>,
    pub integration_dependencies: Vec<IntegrationDependency>,
    /// `@allowNet` hostnames. Empty means the tool gets no network.
    pub network_allowlist: Vec<String>,
    pub tags: Vec<String>,
    /// `@category` or `@group`.
    pub category: Option<String>,
    pub icon: Option<String>,
    pub timeline_source: Option<String>,
    pub require_approval: bool,
    /// 1-based line of the export in the source.
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationDependency {
    pub integration_id: String,
    /// `required` or `optional`.
    pub mode: String,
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
pub fn inspect_path(path: &Path) -> Result<Inspection> {
    match crate::file_kind(path)? {
        crate::FileKind::Source => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| Error::Usage(format!("{}: {e}", path.display())))?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(inspect_source(&text, &name))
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

/// Whether a toolkit may import `spec`: relative paths and
/// [`SANDBOX_MODULE`] only.
pub fn import_allowed(spec: &str) -> bool {
    spec.starts_with("./") || spec.starts_with("../") || spec == SANDBOX_MODULE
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

/// The grants for one call of `tool`: the caller's grants with the network
/// narrowed to the tool's `@allowNet` (port 443). When the caller granted
/// hosts too, only hosts on both lists remain. A tool without `@allowNet`
/// gets no network.
pub fn effective_grants(tool: &ToolPreview, caller: &Grants) -> Grants {
    let caller_set_net = !caller.net.is_empty();
    let mut g = caller.clone();
    let mut tool_net = Grants::default();
    for h in &tool.network_allowlist {
        // Validated by inspect; a host that does not parse is dropped.
        let _ = tool_net.add_net_host(h);
    }
    g.net = if caller_set_net {
        tool_net
            .net
            .into_iter()
            .filter(|n| caller.net.contains(n))
            .collect()
    } else {
        tool_net.net
    };
    g
}

#[cfg(test)]
mod tests;
