//! SWC passes over the bundle.
//!
//! * [`wrap_esm`] turns the bundler's single ESM chunk into the classic
//!   script the worker evaluates: the body runs inside an async function so
//!   top-level `await` works, and the exports become its return value.
//! * [`check_script`] is layer 2: unbound references to Node globals.

use swc_common::sync::Lrc;
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap, Spanned, SyntaxContext};
use swc_ecma_ast::{
    DefaultDecl, Expr, ModuleDecl, ModuleExportName, ModuleItem, OptChainBase, OptChainExpr,
    Program, UnaryExpr, UnaryOp,
};
use swc_ecma_parser::{Parser, StringInput, Syntax};
use swc_ecma_transforms_base::resolver;
use swc_ecma_visit::{Visit, VisitWith};

use super::Diagnostic;
use super::builtins::NODE_GLOBALS;

/// First line of every wrapped script. It sits on its own line, so the
/// bundler's source map shifts by exactly one generated line.
pub const WRAP_HEAD: &str = "globalThis.__sugarbun_entry = (async function () { \"use strict\";\n";

pub fn wrap_esm(code: &str, display: &str) -> Result<String, Diagnostic> {
    let cm: Lrc<SourceMap> = Default::default();
    let fm = cm.new_source_file(Lrc::new(FileName::Custom(display.into())), code.to_string());
    let mut parser = Parser::new(
        Syntax::Es(Default::default()),
        StringInput::from(&*fm),
        None,
    );
    let module = parser.parse_module().map_err(|e| {
        let loc = cm.lookup_char_pos(e.span().lo);
        Diagnostic::error(
            display,
            loc.line as u32,
            loc.col.0 as u32 + 1,
            format!("bundle does not parse: {}", e.kind().msg()),
            None,
        )
    })?;
    let base = fm.start_pos.0;
    let off = |p: swc_common::BytePos| (p.0 - base) as usize;

    // (start, end, replacement), applied back to front.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut default_local: Option<String> = None;
    let blank = |s: &str| s.chars().filter(|c| *c == '\n').collect::<String>();

    for item in &module.body {
        let ModuleItem::ModuleDecl(decl) = item else {
            continue;
        };
        match decl {
            ModuleDecl::ExportNamed(n) if n.src.is_none() => {
                for spec in &n.specifiers {
                    if let swc_ecma_ast::ExportSpecifier::Named(s) = spec {
                        let exported = s.exported.as_ref().unwrap_or(&s.orig);
                        let name = export_name(exported);
                        if name == "default" {
                            default_local = Some(export_name(&s.orig));
                        }
                    }
                }
                let (a, b) = (off(n.span.lo), off(n.span.hi));
                edits.push((a, b, blank(&code[a..b])));
            }
            ModuleDecl::ExportDefaultExpr(e) => {
                edits.push((
                    off(e.span.lo),
                    off(e.expr.span().lo),
                    "const __sugarbun_default = ".into(),
                ));
                default_local = Some("__sugarbun_default".into());
            }
            ModuleDecl::ExportDefaultDecl(d) => {
                let (inner_lo, ident) = match &d.decl {
                    DefaultDecl::Fn(f) => (
                        f.function.span.lo,
                        f.ident.as_ref().map(|i| i.sym.to_string()),
                    ),
                    DefaultDecl::Class(c) => {
                        (c.class.span.lo, c.ident.as_ref().map(|i| i.sym.to_string()))
                    }
                    DefaultDecl::TsInterfaceDecl(_) => continue,
                };
                let prefix_end = off(inner_lo).min(off(d.span.hi));
                let prefix = &code[off(d.span.lo)..prefix_end];
                // Keep `async` in `export default async function`.
                let keep_from = prefix
                    .find("async")
                    .map(|i| off(d.span.lo) + i)
                    .unwrap_or(prefix_end);
                match ident {
                    Some(name) => {
                        edits.push((off(d.span.lo), keep_from, String::new()));
                        default_local = Some(name);
                    }
                    None => {
                        edits.push((
                            off(d.span.lo),
                            keep_from,
                            "const __sugarbun_default = ".into(),
                        ));
                        default_local = Some("__sugarbun_default".into());
                    }
                }
            }
            ModuleDecl::ExportDecl(d) => {
                edits.push((off(d.span.lo), off(d.decl.span().lo), String::new()));
            }
            other => {
                let loc = cm.lookup_char_pos(other.span().lo);
                return Err(Diagnostic::error(
                    display,
                    loc.line as u32,
                    loc.col.0 as u32 + 1,
                    "the bundle still has an import or re-export; every module must be bundled"
                        .into(),
                    None,
                ));
            }
        }
    }

    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut body = code.to_string();
    for (a, b, r) in edits {
        body.replace_range(a..b, &r);
    }
    let ret = match default_local {
        Some(name) => format!("return {{ default: {name} }};"),
        None => "return {};".to_string(),
    };
    Ok(format!("{WRAP_HEAD}{body}\n{ret}\n}})();\n"))
}

fn export_name(n: &ModuleExportName) -> String {
    match n {
        ModuleExportName::Ident(i) => i.sym.to_string(),
        ModuleExportName::Str(s) => s.value.to_string_lossy().into_owned(),
    }
}

/// Shift a source map so it describes the wrapped script.
pub fn shift_source_map(map_json: &str) -> Option<String> {
    let mut v: serde_json::Value = serde_json::from_str(map_json).ok()?;
    let m = v.get_mut("mappings")?;
    let s = m.as_str()?.to_string();
    *m = serde_json::Value::String(format!(";{s}"));
    Some(v.to_string())
}

struct Finder {
    unresolved: SyntaxContext,
    hits: Vec<(swc_common::Span, String, bool)>,
    /// Names a surrounding `typeof` test guards, innermost last.
    guarded: Vec<Vec<String>>,
}

/// Every Node global `X` that appears as `typeof X` inside `e`.
struct TypeofNames {
    unresolved: SyntaxContext,
    names: Vec<String>,
}

impl Visit for TypeofNames {
    fn visit_unary_expr(&mut self, n: &UnaryExpr) {
        if n.op == UnaryOp::TypeOf {
            let mut arg = &*n.arg;
            while let Expr::Paren(p) = arg {
                arg = &p.expr;
            }
            if let Expr::Ident(i) = arg
                && i.ctxt == self.unresolved
                && NODE_GLOBALS.contains(&&*i.sym)
            {
                self.names.push(i.sym.to_string());
            }
        }
        n.visit_children_with(self);
    }
}

impl Finder {
    fn typeof_names<N: VisitWith<TypeofNames>>(&self, n: &N) -> Vec<String> {
        let mut v = TypeofNames {
            unresolved: self.unresolved,
            names: Vec::new(),
        };
        n.visit_with(&mut v);
        v.names
    }

    /// Visit `rest` with the names that `typeof` checks in `test` guard.
    fn guard_by<T, R>(&mut self, test: &T, rest: impl FnOnce(&mut Self) -> R) -> R
    where
        T: VisitWith<TypeofNames>,
    {
        let names = self.typeof_names(test);
        let guarded = !names.is_empty();
        if guarded {
            self.guarded.push(names);
        }
        let r = rest(self);
        if guarded {
            self.guarded.pop();
        }
        r
    }

    fn is_guarded(&self, name: &str) -> bool {
        self.guarded.iter().any(|g| g.iter().any(|n| n == name))
    }

    fn node_global(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Ident(i) if i.ctxt == self.unresolved && NODE_GLOBALS.contains(&&*i.sym) => {
                Some(i.sym.to_string())
            }
            Expr::Paren(p) => self.node_global(&p.expr),
            _ => None,
        }
    }
}

impl Visit for Finder {
    fn visit_unary_expr(&mut self, n: &UnaryExpr) {
        if n.op == UnaryOp::TypeOf
            && let Some(name) = self.node_global(&n.arg)
        {
            self.hits
                .push((n.span, format!("guarded check `typeof {name}`"), false));
            return;
        }
        n.visit_children_with(self);
    }

    fn visit_opt_chain_expr(&mut self, n: &OptChainExpr) {
        let obj = match &*n.base {
            OptChainBase::Member(m) => &m.obj,
            OptChainBase::Call(c) => &c.callee,
        };
        if n.optional
            && let Some(name) = self.node_global(obj)
        {
            self.hits
                .push((n.span, format!("guarded use `{name}?.`"), false));
            match &*n.base {
                OptChainBase::Member(m) => m.prop.visit_with(self),
                OptChainBase::Call(c) => c.args.visit_with(self),
            }
            return;
        }
        n.visit_children_with(self);
    }

    /// `typeof X ... && X`, `typeof X ... || X`, `typeof X ... ?? X`: the
    /// right side is guarded by the left.
    fn visit_bin_expr(&mut self, n: &swc_ecma_ast::BinExpr) {
        use swc_ecma_ast::BinaryOp::{LogicalAnd, LogicalOr, NullishCoalescing};
        if matches!(n.op, LogicalAnd | LogicalOr | NullishCoalescing) {
            n.left.visit_with(self);
            self.guard_by(&*n.left, |f| n.right.visit_with(f));
            return;
        }
        n.visit_children_with(self);
    }

    fn visit_cond_expr(&mut self, n: &swc_ecma_ast::CondExpr) {
        n.test.visit_with(self);
        self.guard_by(&*n.test, |f| {
            n.cons.visit_with(f);
            n.alt.visit_with(f);
        });
    }

    fn visit_if_stmt(&mut self, n: &swc_ecma_ast::IfStmt) {
        n.test.visit_with(self);
        self.guard_by(&*n.test, |f| {
            n.cons.visit_with(f);
            n.alt.visit_with(f);
        });
    }

    fn visit_ident(&mut self, i: &swc_ecma_ast::Ident) {
        if i.ctxt == self.unresolved && NODE_GLOBALS.contains(&&*i.sym) {
            if self.is_guarded(&i.sym) {
                self.hits
                    .push((i.span, format!("guarded use of \"{}\"", i.sym), false));
            } else {
                self.hits
                    .push((i.span, format!("unbound Node global \"{}\"", i.sym), true));
            }
        }
    }
}

/// Layer 2. Positions map back through `source_map` when there is one.
pub fn check_script(code: &str, source_map: Option<&str>, display: &str) -> Vec<Diagnostic> {
    GLOBALS.set(&Globals::new(), || {
        let cm: Lrc<SourceMap> = Default::default();
        let fm = cm.new_source_file(Lrc::new(FileName::Custom(display.into())), code.to_string());
        let mut parser = Parser::new(
            Syntax::Es(Default::default()),
            StringInput::from(&*fm),
            None,
        );
        let script = match parser.parse_script() {
            Ok(s) => s,
            Err(e) => {
                let loc = cm.lookup_char_pos(e.span().lo);
                return vec![Diagnostic::error(
                    display,
                    loc.line as u32,
                    loc.col.0 as u32 + 1,
                    format!("script does not parse: {}", e.kind().msg()),
                    None,
                )];
            }
        };
        let unresolved = Mark::new();
        let top_level = Mark::new();
        let mut program = Program::Script(script);
        program.mutate(resolver(unresolved, top_level, false));
        let mut finder = Finder {
            unresolved: SyntaxContext::empty().apply_mark(unresolved),
            hits: vec![],
            guarded: vec![],
        };
        program.visit_with(&mut finder);

        let map = source_map.and_then(|m| sourcemap::SourceMap::from_slice(m.as_bytes()).ok());
        finder
            .hits
            .into_iter()
            .map(|(span, msg, is_error)| {
                let loc = cm.lookup_char_pos(span.lo);
                let line = loc.line as u32;
                let col = loc.col.0 as u32;
                let bundle_line = code
                    .lines()
                    .nth(line as usize - 1)
                    .map(|l| l.trim().to_string());
                let mapped = map.as_ref().and_then(|m| {
                    let tok = m.lookup_token(line - 1, col)?;
                    let src = tok.get_source()?.to_string();
                    let snippet = tok
                        .get_source_view()
                        .and_then(|v| v.get_line(tok.get_src_line()))
                        .map(|l| l.trim().to_string());
                    Some((src, tok.get_src_line() + 1, tok.get_src_col() + 1, snippet))
                });
                let (file, l, c, snippet) =
                    mapped.unwrap_or((display.to_string(), line, col + 1, bundle_line));
                if is_error {
                    Diagnostic::error(&file, l, c, msg, snippet)
                } else {
                    Diagnostic::warning(&file, l, c, msg, snippet)
                }
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(code: &str) -> Vec<String> {
        check_script(code, None, "t.js")
            .into_iter()
            .filter(|d| d.is_error())
            .map(|d| d.message)
            .collect()
    }
    fn warnings(code: &str) -> Vec<String> {
        check_script(code, None, "t.js")
            .into_iter()
            .filter(|d| !d.is_error())
            .map(|d| d.message)
            .collect()
    }

    #[test]
    fn bare_node_globals_are_errors() {
        assert_eq!(
            errors("const e = process.env.NODE_ENV;"),
            vec!["unbound Node global \"process\""]
        );
        assert_eq!(errors("Buffer.from('x')").len(), 1);
        assert_eq!(errors("require('fs')").len(), 1);
        assert_eq!(errors("console.log(__dirname, __filename)").len(), 2);
        assert_eq!(errors("global.x = 1; setImmediate(f)").len(), 2);
        assert_eq!(errors("const o = { process };").len(), 1);
    }

    #[test]
    fn bound_names_and_properties_are_fine() {
        assert!(
            errors("function f(process) { return process.env } var Buffer = 1; Buffer + 1;")
                .is_empty()
        );
        assert!(errors("const o = { process: 1, require: 2 }; o.process; o.require;").is_empty());
        assert!(errors("let global = {}; global.x = 1;").is_empty());
        assert!(errors("crypto.subtle; fetch('x'); globalThis.foo;").is_empty());
    }

    #[test]
    fn guarded_checks_are_warnings() {
        let code = "if (typeof process !== 'undefined') {}  const v = process?.version; typeof require === 'function';";
        assert!(errors(code).is_empty(), "{:?}", errors(code));
        assert_eq!(warnings(code).len(), 3);
        // The guarded rest of the expression is a warning too.
        assert!(errors("typeof process !== 'undefined' && process.env.X").is_empty());
        assert_eq!(
            warnings("typeof process !== 'undefined' && process.env.X").len(),
            2
        );
    }

    #[test]
    fn guards_cover_the_guarded_rest_only() {
        // lodash-es: _freeGlobal.js
        let lodash = "var freeGlobal = typeof global == 'object' && global && global.Object === Object && global;";
        assert!(errors(lodash).is_empty(), "{:?}", errors(lodash));
        assert_eq!(warnings(lodash).len(), 4);
        for ok in [
            "const e = typeof process !== 'undefined' ? process.env : {};",
            "const e = typeof process === 'undefined' ? {} : process.env;",
            "if (typeof Buffer === 'function') { Buffer.from('x') } else { }",
            "const r = typeof require === 'function' && require('x');",
            "const v = (typeof process === 'object' && process.versions) || null;",
            "const n = typeof process !== 'undefined' && process.env && process.env.NODE_ENV;",
        ] {
            assert!(errors(ok).is_empty(), "{ok}: {:?}", errors(ok));
        }
        // Outside the guarded part, or guarded by a different name: error.
        for bad in [
            "if (typeof process !== 'undefined') {} process.env.X;",
            "const x = (typeof process !== 'undefined', 1); process.exit();",
            "typeof window !== 'undefined' && process.env.X",
            "typeof process !== 'undefined' && Buffer.from('x')",
            "process.env.X && typeof process",
            "function f() { return process.env } if (typeof process === 'object') f();",
        ] {
            assert_eq!(errors(bad).len(), 1, "{bad}");
        }
    }

    #[test]
    fn wrap_named_default_and_tla() {
        let esm = "const x = await Promise.resolve(41);\nfunction entry_default(a) {\n\treturn x + a;\n}\nexport { entry_default as default };\n";
        let w = wrap_esm(esm, "b.js").unwrap();
        assert!(w.starts_with(WRAP_HEAD));
        assert!(w.contains("return { default: entry_default };"));
        assert!(!w.contains("export"));
        // Line numbers of the body are preserved, shifted by the one head line.
        assert_eq!(w.lines().nth(2), Some("function entry_default(a) {"));
        assert!(errors(&w).is_empty());
    }

    #[test]
    fn wrap_default_forms() {
        assert!(
            wrap_esm("export default 42;\n", "b.js")
                .unwrap()
                .contains("const __sugarbun_default = 42;")
        );
        let w = wrap_esm("export default async function () { return 1 }\n", "b.js").unwrap();
        assert!(
            w.contains("const __sugarbun_default = async function () { return 1 }"),
            "{w}"
        );
        let w = wrap_esm("export default function named() { return 1 }\n", "b.js").unwrap();
        assert!(w.contains("return { default: named };"), "{w}");
        let w = wrap_esm("export const a = 1;\nexport function b() {}\n", "b.js").unwrap();
        assert!(
            w.contains("const a = 1;") && w.contains("return {};"),
            "{w}"
        );
        assert!(wrap_esm("import x from 'y';\nexport default x;\n", "b.js").is_err());
    }
}
