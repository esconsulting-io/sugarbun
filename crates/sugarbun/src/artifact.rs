//! The `.sugar` file: one JSON object, format version 1.
//!
//! ```json
//! {"code":"...","engine_target":"javascriptcore","format":1,"source_map":{},"sugarbun":"0.0.0"}
//! ```
//!
//! The bytes are canonical JSON: keys sorted, no insignificant whitespace.
//! [`BundleArtifact::hash`] is SHA-256 over those bytes. It is metadata for
//! the caller. It is not stored in the file and `run` never checks it.

use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::prepare::Diagnostic;
use crate::toolkit::ToolPreview;
use crate::{Error, Result};

pub const FORMAT: u32 = 1;
pub const ENGINE_TARGET: &str = "javascriptcore";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BundleArtifact {
    pub format: u32,
    pub sugarbun_version: String,
    pub engine_target: String,
    /// Lowercase hex SHA-256 of [`BundleArtifact::to_bytes`].
    pub hash: String,
    pub code: String,
    /// Source map JSON for `code`, if the bundler produced one.
    pub source_map: Option<String>,
    /// The tools of a toolkit bundle (`bundle --toolkit`), stored under
    /// `"toolkit": {"tools": [...]}`. `None` for a default-export tool, whose
    /// file has no `toolkit` key.
    pub tools: Option<Vec<ToolPreview>>,
    /// Warnings from the Node built-in checks. Not part of the file.
    pub diagnostics: Vec<Diagnostic>,
}

impl BundleArtifact {
    pub fn new(code: String, source_map: Option<String>, diagnostics: Vec<Diagnostic>) -> Self {
        let mut a = BundleArtifact {
            format: FORMAT,
            sugarbun_version: crate::VERSION.to_string(),
            engine_target: ENGINE_TARGET.to_string(),
            hash: String::new(),
            code,
            source_map,
            tools: None,
            diagnostics,
        };
        a.hash = hex(&Sha256::digest(a.to_bytes()));
        a
    }

    /// A toolkit artifact: like [`BundleArtifact::new`], with its tools.
    pub fn toolkit(
        code: String,
        source_map: Option<String>,
        tools: Vec<ToolPreview>,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        let mut a = Self::new(code, source_map, diagnostics);
        a.tools = Some(tools);
        a.hash = hex(&Sha256::digest(a.to_bytes()));
        a
    }

    /// The canonical file bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let map = self
            .source_map
            .as_deref()
            .and_then(|m| serde_json::from_str::<Value>(m).ok())
            .unwrap_or_else(|| Value::Object(Default::default()));
        let mut v = serde_json::json!({
            "format": self.format,
            "sugarbun": self.sugarbun_version,
            "engine_target": self.engine_target,
            "code": self.code,
            "source_map": map,
        });
        if let Some(tools) = &self.tools {
            v["toolkit"] = serde_json::json!({ "tools": tools });
        }
        let mut out = String::new();
        canonical(&v, &mut out);
        out.into_bytes()
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Sorted keys, compact. Written by hand so a dependency that turns on
/// serde_json's `preserve_order` cannot change the bytes.
fn canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap());
                out.push(':');
                canonical(&m[k.as_str()], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap()),
    }
}

/// Parse a `.sugar` file. An unknown `format` is refused. A different
/// sugarbun version or engine target is logged, not refused.
pub fn read_sugar(path: &Path) -> Result<BundleArtifact> {
    crate::prepare::budget::check_size(path.as_os_str().len(), 4096)?;
    use crate::prepare::process::{self, Output, Request};
    if process::isolated() {
        let Output::Bundle(a) = process::request(
            || Ok(Request::ArtifactPath { path: path.into() }),
            &mut |_| {},
        )?
        else {
            unreachable!()
        };
        return Ok(a);
    }
    let bytes = crate::prepare::budget::read(path, crate::prepare::budget::MAX_ARTIFACT_BYTES)
        .map_err(|e| Error::Usage(format!("{}: {e}", path.display())))?;
    parse_sugar(&bytes, &path.display().to_string())
}

pub fn parse_sugar(bytes: &[u8], name: &str) -> Result<BundleArtifact> {
    crate::prepare::budget::check_size(bytes.len(), crate::prepare::budget::MAX_ARTIFACT_BYTES)?;
    crate::prepare::budget::check_size(name.len(), 4096)?;
    use crate::prepare::process::{self, Output, Request};
    if process::isolated() {
        let Output::Bundle(a) = process::request(
            || {
                Ok(Request::Artifact {
                    bytes: String::from_utf8(bytes.to_vec())
                        .map_err(|e| Error::Usage(e.to_string()))?,
                    name: name.into(),
                })
            },
            &mut |_| {},
        )?
        else {
            unreachable!()
        };
        return Ok(a);
    }
    parse_sugar_impl(bytes, name)
}

/// Instrumentation-only access to the actual parser. The fuzz harness owns
/// process isolation, memory/input budgets and per-input deadlines.
#[cfg(fuzzing)]
#[doc(hidden)]
pub fn parse_sugar_for_fuzzing(bytes: &[u8], name: &str) -> Result<BundleArtifact> {
    parse_sugar_impl(bytes, name)
}

fn parse_sugar_impl(bytes: &[u8], name: &str) -> Result<BundleArtifact> {
    let bad = |m: String| Error::Prepare(vec![Diagnostic::error(name, 0, 0, m, None)]);
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| bad(format!("not a .sugar file: {e}")))?;
    let format = v
        .get("format")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad("missing \"format\"".into()))?;
    if format != FORMAT as u64 {
        return Err(bad(format!(
            ".sugar format {format} is not one this sugarbun ({}) knows; it reads format {FORMAT}",
            crate::VERSION
        )));
    }
    let code = v
        .get("code")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("missing \"code\"".into()))?
        .to_string();
    let version = v
        .get("sugarbun")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let engine = v
        .get("engine_target")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if version != crate::VERSION || engine != ENGINE_TARGET {
        eprintln!(
            "note: {name} was bundled by sugarbun {version:?} for engine {engine:?}; this is sugarbun {} for {ENGINE_TARGET}",
            crate::VERSION
        );
    }
    let source_map = match v.get("source_map") {
        Some(Value::Object(m)) if !m.is_empty() => {
            Some(serde_json::to_string(&Value::Object(m.clone())).unwrap())
        }
        _ => None,
    };
    let tools = match v.get("toolkit") {
        None => None,
        Some(t) => Some(
            serde_json::from_value::<Vec<ToolPreview>>(t.get("tools").cloned().unwrap_or_default())
                .map_err(|e| bad(format!("\"toolkit\" is not valid: {e}")))?,
        ),
    };
    let mut a = BundleArtifact::new(code, source_map, vec![]);
    a.tools = tools;
    a.sugarbun_version = version;
    a.engine_target = engine;
    a.hash = hex(&Sha256::digest(bytes));
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_bytes_and_hash() {
        let a = BundleArtifact::new(
            "x".into(),
            Some(r#"{"version":3,"mappings":"","sources":[]}"#.into()),
            vec![],
        );
        let s = String::from_utf8(a.to_bytes()).unwrap();
        assert_eq!(
            s,
            format!(
                r#"{{"code":"x","engine_target":"javascriptcore","format":1,"source_map":{{"mappings":"","sources":[],"version":3}},"sugarbun":"{}"}}"#,
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(a.hash, hex(&Sha256::digest(s.as_bytes())));
        let back = parse_sugar(s.as_bytes(), "t.sugar").unwrap();
        assert_eq!(back.code, "x");
        assert_eq!(back.hash, a.hash);
    }

    #[test]
    fn toolkit_metadata_round_trips() {
        let i = crate::toolkit::inspect_source("export function f(a: string) {}", "t.ts");
        let a = BundleArtifact::toolkit("x".into(), None, i.tools.clone(), vec![]);
        let bytes = a.to_bytes();
        assert!(String::from_utf8_lossy(&bytes).contains(r#""toolkit":{"tools":[{"#));
        let back = parse_sugar(&bytes, "t.sugar").unwrap();
        assert_eq!(back.tools, Some(i.tools));
        assert_eq!(back.hash, a.hash);
        assert!(
            parse_sugar(
                br#"{"format":1,"code":"x","toolkit":{"tools":7}}"#,
                "t.sugar"
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_format_refused() {
        let e = parse_sugar(br#"{"format":2,"code":"x"}"#, "t.sugar").unwrap_err();
        assert!(matches!(e, Error::Prepare(_)));
        assert!(parse_sugar(b"not json", "t.sugar").is_err());
        assert!(parse_sugar(br#"{"code":"x"}"#, "t.sugar").is_err());
    }
}
