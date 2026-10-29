//! In-process evaluation for the Android shared library.
//!
//! Linux and macOS run guest code in a worker subprocess. Android does not
//! build that subprocess (no cgroup, no CLI). [`eval_expression`],
//! [`run_file`], and [`call_export`] use the same C-API engine on the
//! calling thread. They do not install `fetch`, `sugarbun.readText`, or the
//! other host globals: those go through the parent, which this process is
//! not. A pure script still runs. Grants are accepted so the C ABI stays
//! the same shape, and they are not enforced here.

use std::path::Path;
use std::time::Duration;

use crate::engine::Context;
use crate::permissions::Limits;
use crate::toolkit::{self, ToolPreview};
use crate::{Error, Grants, Result};

/// Evaluate one expression. A promise is awaited while it settles on
/// microtasks. `undefined` is `null`, matching the worker.
pub fn eval_expression(code: &str, limits: &Limits) -> Result<String> {
    let ctx = fresh(limits)?;
    let value = ctx
        .eval(code, "sugarbun:eval")
        .map_err(|e| Error::Guest(e.to_string()))?;
    if value.is_undefined() {
        return Ok("null".into());
    }
    if value.is_object() && value.get("then").is_function() {
        ctx.global().set("__sb_value", &value);
        ctx.eval(PROMISE_SETTLE, "sugarbun:await")
            .map_err(|e| Error::Guest(e.to_string()))?;
        return read_outcome(&ctx);
    }
    json_value(&value)
}

/// Run a source file or a `.sugar` file and call its default export.
pub fn run_file(path: &Path, args_json: Option<&str>, limits: &Limits) -> Result<String> {
    let script = crate::prepare::load(path, &mut |_| {})?;
    if script.mode != crate::protocol::Mode::Module {
        return Err(Error::Usage("Android runs a module".into()));
    }
    let ctx = fresh(limits)?;
    ctx.eval(&script.code, &script.source_url)
        .map_err(|e| Error::Guest(e.to_string()))?;
    // `args_json` is the raw JSON text of the single argument, or absent.
    let args_lit = match args_json {
        Some(a) => serde_json::to_string(a).map_err(|e| Error::Usage(e.to_string()))?,
        None => "null".to_string(),
    };
    let js = format!(
        r#"
        var __sb_json, __sb_err;
        Promise.resolve(globalThis.__sugarbun_entry).then(function (mod) {{
          var fn = mod && mod.default;
          if (typeof fn !== "function") {{
            throw new TypeError("the module's default export is not a function");
          }}
          var argsJson = {args_lit};
          return argsJson === null ? fn() : fn(JSON.parse(argsJson));
        }}).then(onValue, onError);
        function onValue(v) {{
          try {{
            if (v === undefined) {{ __sb_json = "null"; return; }}
            var t = typeof v;
            if (t === "function" || t === "bigint" || t === "symbol") {{
              __sb_err = "the tool returned a " + t + ", which is not JSON";
              return;
            }}
            var s = JSON.stringify(v);
            if (s === undefined) __sb_err = "the tool's return value has no JSON form";
            else __sb_json = s;
          }} catch (e) {{
            __sb_err = String(e && e.message || e);
          }}
        }}
        function onError(e) {{
          __sb_err = (e && (e.stack || e.message)) ? String(e.stack || e.message) : String(e);
        }}
        "#
    );
    ctx.eval(&js, "sugarbun:run")
        .map_err(|e| Error::Guest(e.to_string()))?;
    read_outcome(&ctx)
}

/// Call one toolkit export. `args` is a JSON object of named parameters.
pub fn call_export(
    path: &Path,
    export: &str,
    args: &serde_json::Value,
    grants: &Grants,
    limits: &Limits,
    modules: &[(String, String)],
) -> Result<String> {
    let _ = grants;
    let artifact = crate::load_toolkit(path, modules, &mut |_| {})?;
    let tools: &[ToolPreview] = artifact.tools.as_deref().unwrap_or(&[]);
    let tool = tools
        .iter()
        .find(|t| t.export_name == export)
        .ok_or_else(|| crate::no_such_tool(export, tools))?;
    let call = toolkit::map_args(tool, args)?;
    let ctx = fresh(limits)?;
    ctx.eval(&artifact.code, crate::prepare::BUNDLE_URL)
        .map_err(|e| Error::Guest(e.to_string()))?;
    let export_lit = serde_json::to_string(export).expect("a string");
    let js = format!(
        r#"
        var __sb_json, __sb_err;
        Promise.resolve(globalThis.__sugarbun_entry).then(function (mod) {{
          var exportName = {export_lit};
          var call = {call};
          var has = function (o, k) {{
            return o !== null && typeof o === "object" && Object.prototype.hasOwnProperty.call(o, k);
          }};
          var fn = has(mod, exportName) ? mod[exportName] : undefined;
          if (typeof fn !== "function") {{
            throw new TypeError("the module has no exported function " + JSON.stringify(exportName));
          }}
          var named = call.args || {{}};
          var positional = call.names.map(function (n) {{
            return has(named, n) ? named[n] : undefined;
          }});
          return fn.apply(undefined, positional);
        }}).then(function (v) {{
          try {{
            if (v === undefined) {{ __sb_json = "null"; return; }}
            var t = typeof v;
            if (t === "function" || t === "bigint" || t === "symbol") {{
              __sb_err = "the tool returned a " + t + ", which is not JSON";
              return;
            }}
            var s = JSON.stringify(v);
            if (s === undefined) __sb_err = "the tool's return value has no JSON form";
            else __sb_json = s;
          }} catch (e) {{
            __sb_err = String(e && e.message || e);
          }}
        }}, function (e) {{
          __sb_err = (e && (e.stack || e.message)) ? String(e.stack || e.message) : String(e);
        }});
        "#
    );
    ctx.eval(&js, "sugarbun:call")
        .map_err(|e| Error::Guest(e.to_string()))?;
    read_outcome(&ctx)
}

fn fresh(limits: &Limits) -> Result<Context> {
    crate::jsc_heap::install(limits.memory_mb);
    let ctx = Context::new().map_err(Error::Sandbox)?;
    let seconds = duration_secs(limits.timeout);
    ctx.set_execution_time_limit(seconds);
    Ok(ctx)
}

fn duration_secs(d: Duration) -> f64 {
    let s = d.as_secs_f64();
    if s.is_finite() && s > 0.0 { s } else { 30.0 }
}

fn json_value(v: &crate::engine::Value<'_>) -> Result<String> {
    let t_fn = v.is_function();
    if t_fn {
        return Err(Error::Guest(
            "the tool returned a function, which is not JSON".into(),
        ));
    }
    v.to_json()
        .ok_or_else(|| Error::Guest("the tool's return value has no JSON form".into()))
}

fn read_outcome(ctx: &Context) -> Result<String> {
    let global = ctx.global();
    let err = global.get("__sb_err");
    if err.is_string() {
        let message = err.to_string_lossy();
        if !message.is_empty() {
            return Err(Error::Guest(message));
        }
    }
    let json = global.get("__sb_json");
    if json.is_string() {
        return Ok(json.to_string_lossy());
    }
    Err(Error::Guest(
        "the script finished without a JSON result".into(),
    ))
}

const PROMISE_SETTLE: &str = r#"
var __sb_json, __sb_err;
Promise.resolve(__sb_value).then(function (v) {
  try {
    if (v === undefined) { __sb_json = "null"; return; }
    var t = typeof v;
    if (t === "function" || t === "bigint" || t === "symbol") {
      __sb_err = "the tool returned a " + t + ", which is not JSON";
      return;
    }
    var s = JSON.stringify(v);
    if (s === undefined) __sb_err = "the tool's return value has no JSON form";
    else __sb_json = s;
  } catch (e) {
    __sb_err = String(e && e.message || e);
  }
}, function (e) {
  __sb_err = (e && (e.stack || e.message)) ? String(e.stack || e.message) : String(e);
});
"#;
