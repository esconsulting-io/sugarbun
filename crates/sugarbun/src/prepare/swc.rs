//! SWC passes over the bundle.
//!
//! * [`wrap_esm`] turns the bundler's single ESM chunk into the classic
//!   script the worker evaluates: the body runs inside an async function so
//!   top-level `await` works, and the exports become its return value.
//!   `import.meta` becomes a binding the wrapper defines.
//! * [`check_script`] is layer 2: unbound references to Node globals.
//!   Guarded uses warn: a `typeof` test, `X?.` (also as bundlers lower it,
//!   `X == null ? void 0 : X.y`), `globalThis.X`, the guarded rest of an
//!   expression or `if`, and the statements after an early exit such as
//!   `if (typeof X === "undefined") throw ...`. Unguarded uses fail, except
//!   that in code the source map places under `node_modules` they warn.

use swc_common::sync::Lrc;
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap, Spanned, SyntaxContext};
use swc_ecma_ast::{
    DefaultDecl, Expr, Lit, MemberExpr, MemberProp, MetaPropExpr, MetaPropKind, ModuleDecl,
    ModuleExportName, ModuleItem, OptChainBase, OptChainExpr, Program, Stmt, UnaryExpr, UnaryOp,
};
use swc_ecma_parser::{Parser, StringInput, Syntax};
use swc_ecma_transforms_base::resolver;
use swc_ecma_visit::{Visit, VisitWith};

use super::Diagnostic;
use super::builtins::NODE_GLOBALS;

/// First line of every wrapped script. It sits on its own line, so the
/// bundler's source map shifts by exactly one generated line.
///
/// A classic script cannot contain `import.meta`, and packages built for
/// several runtimes do (Emscripten output reads `import.meta.url`). Each one
/// becomes [`IMPORT_META`], defined here: an object with a null prototype and
/// the bundle's URL, as in a module.
pub const WRAP_HEAD: &str = "globalThis.__sugarbun_entry = (async function () { \"use strict\"; \
     const $sugar$meta = Object.assign(Object.create(null), { url: \"sugarbun:bundle\" });\n";

/// What `import.meta` becomes: as long as `import.meta`, so the columns after
/// it on the line (one line of minified code can be the whole package) keep
/// matching the bundler's source map.
const IMPORT_META: &str = "$sugar$meta";
const _: () = assert!(IMPORT_META.len() == "import.meta".len());

/// The spans of every `import.meta` in the module.
#[derive(Default)]
struct ImportMetaFinder(Vec<swc_common::Span>);

impl Visit for ImportMetaFinder {
    fn visit_meta_prop_expr(&mut self, n: &MetaPropExpr) {
        if n.kind == MetaPropKind::ImportMeta {
            self.0.push(n.span);
        }
    }
}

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
    // (exported, local) for every named export.
    let mut named: Vec<(String, String)> = Vec::new();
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
                        } else {
                            named.push((name, export_name(&s.orig)));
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
                match &d.decl {
                    swc_ecma_ast::Decl::Fn(f) => {
                        named.push((f.ident.sym.to_string(), f.ident.sym.to_string()))
                    }
                    swc_ecma_ast::Decl::Class(c) => {
                        named.push((c.ident.sym.to_string(), c.ident.sym.to_string()))
                    }
                    swc_ecma_ast::Decl::Var(v) => {
                        let mut ids = Vec::new();
                        for decl in &v.decls {
                            pattern_names(&decl.name, &mut ids);
                        }
                        named.extend(ids.into_iter().map(|n| (n.clone(), n)));
                    }
                    _ => {}
                }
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

    let mut metas = ImportMetaFinder::default();
    module.visit_with(&mut metas);
    for span in metas.0 {
        edits.push((off(span.lo), off(span.hi), IMPORT_META.into()));
    }

    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut body = code.to_string();
    for (a, b, r) in edits {
        body.replace_range(a..b, &r);
    }
    let mut fields: Vec<String> = Vec::new();
    if let Some(name) = default_local {
        fields.push(format!("default: {name}"));
    }
    for (exported, local) in named {
        let key = serde_json::to_string(&exported).expect("a string serializes");
        fields.push(format!("{key}: {local}"));
    }
    let ret = if fields.is_empty() {
        "return {};".to_string()
    } else {
        format!("return {{ {} }};", fields.join(", "))
    };
    Ok(format!("{WRAP_HEAD}{body}\n{ret}\n}})();\n"))
}

/// Every name a binding pattern binds: `a`, `{ a, b: c }`, `[d, ...e]`.
fn pattern_names(p: &swc_ecma_ast::Pat, out: &mut Vec<String>) {
    use swc_ecma_ast::{ObjectPatProp, Pat};
    match p {
        Pat::Ident(i) => out.push(i.id.sym.to_string()),
        Pat::Array(a) => {
            for el in a.elems.iter().flatten() {
                pattern_names(el, out);
            }
        }
        Pat::Object(o) => {
            for prop in &o.props {
                match prop {
                    ObjectPatProp::KeyValue(kv) => pattern_names(&kv.value, out),
                    ObjectPatProp::Assign(a) => out.push(a.key.id.sym.to_string()),
                    ObjectPatProp::Rest(r) => pattern_names(&r.arg, out),
                }
            }
        }
        Pat::Assign(a) => pattern_names(&a.left, out),
        Pat::Rest(r) => pattern_names(&r.arg, out),
        _ => {}
    }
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

struct Hit {
    span: swc_common::Span,
    message: String,
    is_error: bool,
    name: String,
}

struct Finder {
    unresolved: SyntaxContext,
    hits: Vec<Hit>,
    /// Names a surrounding `typeof` test guards, innermost last.
    guarded: Vec<Vec<String>>,
}

/// Whether a source path is inside a package: any `node_modules` component.
pub(crate) fn is_dependency_path(path: &str) -> bool {
    path.split(['/', '\\']).any(|c| c == "node_modules")
}

fn unparen(mut e: &Expr) -> &Expr {
    while let Expr::Paren(p) = e {
        e = &p.expr;
    }
    e
}

fn is_undefined_literal(e: &Expr) -> bool {
    match unparen(e) {
        Expr::Unary(u) => u.op == UnaryOp::Void,
        Expr::Ident(i) => &*i.sym == "undefined",
        _ => false,
    }
}

fn is_null_literal(e: &Expr) -> bool {
    matches!(unparen(e), Expr::Lit(Lit::Null(_)))
}

fn str_lit(e: &Expr) -> Option<String> {
    match unparen(e) {
        Expr::Lit(Lit::Str(s)) => Some(s.value.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// The last statement of `s` (or `s` itself) leaves the enclosing function.
fn always_exits(s: &Stmt) -> bool {
    match s {
        Stmt::Throw(_) | Stmt::Return(_) => true,
        Stmt::Block(b) => b.stmts.last().is_some_and(always_exits),
        Stmt::If(i) => i.alt.as_deref().is_some_and(always_exits) && always_exits(&i.cons),
        _ => false,
    }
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

    fn typeof_operand(&self, e: &Expr) -> Option<String> {
        match unparen(e) {
            Expr::Unary(u) if u.op == UnaryOp::TypeOf => self.node_global(&u.arg),
            _ => None,
        }
    }

    /// Names `X` for which `test` is certainly true when `X` is not defined:
    /// `typeof X === "undefined"`, `typeof X !== "object"`, and `||` / `&&`
    /// combinations of those.
    fn true_when_undefined(&self, test: &Expr) -> Vec<String> {
        use swc_ecma_ast::BinaryOp::*;
        let Expr::Bin(b) = unparen(test) else {
            return vec![];
        };
        match b.op {
            LogicalOr => {
                let mut l = self.true_when_undefined(&b.left);
                l.extend(self.true_when_undefined(&b.right));
                l
            }
            LogicalAnd => {
                let r = self.true_when_undefined(&b.right);
                self.true_when_undefined(&b.left)
                    .into_iter()
                    .filter(|n| r.contains(n))
                    .collect()
            }
            EqEq | EqEqEq | NotEq | NotEqEq => {
                let (name, lit) =
                    match (self.typeof_operand(&b.left), self.typeof_operand(&b.right)) {
                        (Some(n), _) => (n, str_lit(&b.right)),
                        (_, Some(n)) => (n, str_lit(&b.left)),
                        _ => return vec![],
                    };
                let Some(lit) = lit else { return vec![] };
                let equal = matches!(b.op, EqEq | EqEqEq);
                if (lit == "undefined") == equal {
                    vec![name]
                } else {
                    vec![]
                }
            }
            _ => vec![],
        }
    }

    /// `if (typeof X === "undefined") { ...; throw/return }` with no `else`:
    /// the statements after it only run when `X` is defined.
    fn early_exit_guard(&self, s: &Stmt) -> Vec<String> {
        match s {
            Stmt::If(i) if i.alt.is_none() && always_exits(&i.cons) => {
                self.true_when_undefined(&i.test)
            }
            _ => vec![],
        }
    }

    /// The test of a downleveled `X?.`: `X == null`, `null == X`, or
    /// `X === null || X === void 0`.
    fn nullish_test(&self, test: &Expr) -> Option<String> {
        use swc_ecma_ast::BinaryOp::*;
        let Expr::Bin(b) = unparen(test) else {
            return None;
        };
        match b.op {
            EqEq => {
                if is_null_literal(&b.right) || is_undefined_literal(&b.right) {
                    self.node_global(&b.left)
                } else if is_null_literal(&b.left) || is_undefined_literal(&b.left) {
                    self.node_global(&b.right)
                } else {
                    None
                }
            }
            LogicalOr => {
                let side = |e: &Expr, null: bool| match unparen(e) {
                    Expr::Bin(x) if x.op == EqEqEq => {
                        let lit = if null {
                            is_null_literal(&x.right)
                        } else {
                            is_undefined_literal(&x.right)
                        };
                        if lit { self.node_global(&x.left) } else { None }
                    }
                    _ => None,
                };
                let l = side(&b.left, true)?;
                (side(&b.right, false)? == l).then_some(l)
            }
            _ => None,
        }
    }

    fn hit(&mut self, span: swc_common::Span, message: String, is_error: bool, name: &str) {
        self.hits.push(Hit {
            span,
            message,
            is_error,
            name: name.to_string(),
        });
    }
}

impl Visit for Finder {
    fn visit_unary_expr(&mut self, n: &UnaryExpr) {
        if n.op == UnaryOp::TypeOf
            && let Some(name) = self.node_global(&n.arg)
        {
            self.hit(
                n.span,
                format!("guarded check `typeof {name}`"),
                false,
                &name,
            );
            return;
        }
        n.visit_children_with(self);
    }

    fn visit_stmts(&mut self, stmts: &[Stmt]) {
        let mut pushed = 0;
        for s in stmts {
            s.visit_with(self);
            let names = self.early_exit_guard(s);
            if !names.is_empty() {
                self.guarded.push(names);
                pushed += 1;
            }
        }
        for _ in 0..pushed {
            self.guarded.pop();
        }
    }

    /// `globalThis.X` is `undefined` here rather than a ReferenceError, so it
    /// is treated as a guarded use.
    fn visit_member_expr(&mut self, n: &MemberExpr) {
        if let Expr::Ident(g) = unparen(&n.obj)
            && g.ctxt == self.unresolved
            && &*g.sym == "globalThis"
        {
            let prop = match &n.prop {
                MemberProp::Ident(i) => Some(i.sym.to_string()),
                MemberProp::Computed(c) => str_lit(&c.expr),
                MemberProp::PrivateName(_) => None,
            };
            if let Some(p) = prop.filter(|p| NODE_GLOBALS.contains(&p.as_str())) {
                self.hit(n.span, format!("guarded use `globalThis.{p}`"), false, &p);
            }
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
            self.hit(n.span, format!("guarded use `{name}?.`"), false, &name);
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
        // `X == null ? void 0 : X.y` is how bundlers lower `X?.y`.
        if is_undefined_literal(&n.cons)
            && let Some(name) = self.nullish_test(&n.test)
        {
            self.hit(
                n.test.span(),
                format!("guarded use `{name}?.` (compiled to `{name} == null ? void 0 : ...`)"),
                false,
                &name,
            );
            self.guarded.push(vec![name]);
            n.alt.visit_with(self);
            self.guarded.pop();
            return;
        }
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
            let name = i.sym.to_string();
            if self.is_guarded(&name) {
                self.hit(i.span, format!("guarded use of \"{name}\""), false, &name);
            } else {
                self.hit(
                    i.span,
                    format!("unbound Node global \"{name}\""),
                    true,
                    &name,
                );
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
            .map(|hit| {
                let Hit {
                    span,
                    message: msg,
                    is_error,
                    name,
                } = hit;
                let loc = cm.lookup_char_pos(span.lo);
                let line = loc.line as u32;
                let col = loc.col.0 as u32;
                let bundle_line = code
                    .lines()
                    .nth(line as usize - 1)
                    .map(|l| super::snippet(l, col as usize));
                let mapped = map.as_ref().and_then(|m| {
                    let tok = m.lookup_token(line - 1, col)?;
                    let src = tok.get_source()?.to_string();
                    let snippet = tok
                        .get_source_view()
                        .and_then(|v| v.get_line(tok.get_src_line()))
                        .map(|l| super::snippet(l, tok.get_src_col() as usize));
                    Some((src, tok.get_src_line() + 1, tok.get_src_col() + 1, snippet))
                });
                let from_dependency = mapped.as_ref().is_some_and(|m| is_dependency_path(&m.0));
                let (file, l, c, snippet) =
                    mapped.unwrap_or((display.to_string(), line, col + 1, bundle_line));
                // In a dependency, an unguarded Node global is a warning: it
                // throws a ReferenceError only if that code runs, and code
                // built for several runtimes reaches these names on its Node
                // path alone, behind checks layer 2 cannot see.
                if is_error && from_dependency && NODE_GLOBALS.contains(&name.as_str()) {
                    Diagnostic::warning(
                        &file,
                        l,
                        c,
                        format!(
                            "unbound Node global \"{name}\" in a dependency (a warning, not an error: \
                             it throws a ReferenceError only if this code runs)"
                        ),
                        snippet,
                    )
                } else if is_error {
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
    fn early_exit_guards_cover_the_rest_of_the_block() {
        // @ai-sdk/provider-utils: loadApiKey and loadOptionalSetting.
        let load_api_key = "function loadApiKey({ apiKey, environmentVariableName }) {
            if (typeof apiKey === 'string') return apiKey;
            if (typeof process === 'undefined') {
              throw new Error('Environment variables are not supported in this environment.');
            }
            apiKey = process.env[environmentVariableName];
            if (apiKey == null) throw new Error('missing');
            return apiKey;
        }";
        let load_optional =
            "function loadOptionalSetting({ settingValue, environmentVariableName }) {
            if (typeof settingValue === 'string') return settingValue;
            if (settingValue != null || typeof process === 'undefined') {
              return void 0;
            }
            settingValue = process.env[environmentVariableName];
            return settingValue;
        }";
        for ok in [
            load_api_key,
            load_optional,
            "function f() { if (typeof process == 'undefined') return; const e = process.env; return () => process.env.X; }",
            "function f() { if (typeof Buffer !== 'function') throw 1; return Buffer.from('x'); }",
            "function f() { if (typeof process === 'undefined' || !ok) { log(); return 1; } return process.env; }",
            "if (typeof process === 'undefined') throw new Error('no'); process.env.X;",
        ] {
            assert!(errors(ok).is_empty(), "{ok}: {:?}", errors(ok));
        }
        assert_eq!(warnings(load_api_key).len(), 2);
        for bad in [
            // No exit in the guarded branch.
            "function f() { if (typeof process === 'undefined') { log() } return process.env; }",
            // The test is true when process exists, not when it is missing.
            "function f() { if (typeof process !== 'undefined') return; return process.env; }",
            // Only certain when both sides are.
            "function f() { if (a && typeof process === 'undefined') return; return process.env; }",
            // A different name.
            "function f() { if (typeof Buffer === 'undefined') return; return process.env; }",
            // Before the guard.
            "function f() { const e = process.env; if (typeof process === 'undefined') return; }",
            // The guard does not leak out of its function.
            "function f() { if (typeof process === 'undefined') return; } process.env.X;",
            // An else branch means the statements after can run either way.
            "function f() { if (typeof process === 'undefined') log(); else return; return process.env; }",
        ] {
            assert_eq!(errors(bad).len(), 1, "{bad}: {:?}", errors(bad));
        }
    }

    #[test]
    fn global_this_access_is_a_warning() {
        let code = "const p = globalThis.process; const v = globalThis.process?.versions?.node; globalThis['Buffer'];";
        assert!(errors(code).is_empty(), "{:?}", errors(code));
        assert_eq!(warnings(code).len(), 3, "{:?}", warnings(code));
        assert!(warnings("globalThis.fetch; globalThis.foo;").is_empty());
        // A local named globalThis is not the global.
        assert!(warnings("function f(globalThis) { return globalThis.process }").is_empty());
    }

    #[test]
    fn downleveled_optional_chains_are_guarded() {
        // `ai`: wrapGatewayError, tsup's output for `process?.env.NODE_ENV`.
        for ok in [
            "const p = (process == null ? void 0 : process.env.NODE_ENV) === 'production';",
            "const p = process === null || process === void 0 ? void 0 : process.env;",
            "const p = null == process ? undefined : process.versions;",
        ] {
            assert!(errors(ok).is_empty(), "{ok}: {:?}", errors(ok));
            assert!(!warnings(ok).is_empty(), "{ok}");
        }
        for (bad, n) in [
            ("process == null ? process.env : 1", 2),
            ("process == null ? void 0 : Buffer.from(x)", 1),
            ("process == undefinedValue ? void 0 : process.env", 2),
            (
                "process === null || Buffer === void 0 ? void 0 : process.env",
                3,
            ),
        ] {
            assert_eq!(errors(bad).len(), n, "{bad}: {:?}", errors(bad));
        }
    }

    #[test]
    fn bare_node_globals_in_a_dependency_are_warnings() {
        let map = |src: &str| {
            format!(r#"{{"version":3,"sources":["{src}"],"names":[],"mappings":"AAAA,MAAM"}}"#)
        };
        let code = "Buffer.from(x); process.env.X;";
        let run = |src: &str| check_script(code, Some(&map(src)), "t.js");

        let dep = run("node_modules/@ai-sdk/gateway/dist/index.mjs");
        assert!(!dep.iter().any(|d| d.is_error()), "{dep:?}");
        for name in ["Buffer", "process"] {
            assert!(
                dep.iter()
                    .any(|d| !d.is_error()
                        && d.message.contains(&format!("\"{name}\" in a dependency"))),
                "{name}: {dep:?}"
            );
        }

        let own = run("src/tool.ts");
        assert_eq!(own.iter().filter(|d| d.is_error()).count(), 2, "{own:?}");
        // Without a source map nothing says it is a dependency.
        assert_eq!(errors(code).len(), 2);
    }

    #[test]
    fn wrap_rewrites_import_meta_in_place() {
        let esm = "const u = import.meta.url; function f() { return import.meta; }\nexport default () => [u, f()];\n";
        let w = wrap_esm(esm, "b.js").unwrap();
        assert!(!w.contains("import.meta"), "{w}");
        let body = w.lines().nth(1).unwrap();
        assert_eq!(
            body,
            "const u = $sugar$meta.url; function f() { return $sugar$meta; }"
        );
        // Same length, so source map columns after it still line up.
        assert_eq!(body.len(), esm.lines().next().unwrap().len());
        assert!(WRAP_HEAD.contains(&format!("{:?}", super::super::BUNDLE_URL)));
        assert!(errors(&w).is_empty(), "{:?}", errors(&w));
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
            w.contains("const a = 1;") && w.contains(r#"return { "a": a, "b": b };"#),
            "{w}"
        );
        let w = wrap_esm(
            "function f() {}\nexport { f as tool, f as default };\n",
            "b.js",
        )
        .unwrap();
        assert!(w.contains(r#"return { default: f, "tool": f };"#), "{w}");
        assert!(
            wrap_esm("const x = 1;\n", "b.js")
                .unwrap()
                .contains("return {};")
        );
        assert!(wrap_esm("import x from 'y';\nexport default x;\n", "b.js").is_err());
    }
}
