//! Static discovery of a toolkit's tools with the oxc parser. Nothing runs.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BindingPattern, Declaration, Expression, FormalParameter, FormalParameters, Function,
    ModuleDeclaration, PropertyKey, Statement, TSModuleReference, TSSignature, TSType, TSTypeName,
    VariableDeclaration, VariableDeclarationKind,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use serde_json::{Map, Value, json};

use super::jsdoc::{self, JsDoc};
use super::{
    InspectDiagnostic, Inspection, IntegrationDependency, MAX_ALLOW_NET, SANDBOX_MODULE, Severity,
    ToolPreview, import_allowed,
};

struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    fn new(src: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        Lines { starts }
    }

    /// 1-based line and column (in characters) of a byte offset.
    fn at(&self, src: &str, offset: u32) -> (u32, u32) {
        let off = (offset as usize).min(src.len());
        let line = self.starts.partition_point(|s| *s <= off) - 1;
        let col = src
            .get(self.starts[line]..off)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        (line as u32 + 1, col as u32 + 1)
    }
}

struct Inspector<'s> {
    src: &'s str,
    lines: Lines,
    diagnostics: Vec<InspectDiagnostic>,
}

impl Inspector<'_> {
    fn push(&mut self, severity: Severity, offset: u32, message: String) {
        let (line, column) = self.lines.at(self.src, offset);
        self.diagnostics.push(InspectDiagnostic {
            severity,
            message,
            line,
            column,
        });
    }

    fn error(&mut self, offset: u32, message: String) {
        self.push(Severity::Error, offset, message);
    }

    fn warning(&mut self, offset: u32, message: String) {
        self.push(Severity::Warning, offset, message);
    }

    fn error_at_line(&mut self, line: u32, message: String) {
        self.diagnostics.push(InspectDiagnostic {
            severity: Severity::Error,
            message,
            line,
            column: 1,
        });
    }

    fn check_import(&mut self, spec: &str, offset: u32) {
        if !import_allowed(spec) {
            self.error(
                offset,
                format!(
                    "import {spec:?} is not allowed in a toolkit; imports must be relative (./ or ../) or {SANDBOX_MODULE:?}"
                ),
            );
        }
    }
}

/// Dynamic `import()` and `require()` anywhere in the file.
struct ImportFinder<'i, 's> {
    inspector: &'i mut Inspector<'s>,
}

impl<'a> Visit<'a> for ImportFinder<'_, '_> {
    fn visit_import_expression(&mut self, it: &oxc_ast::ast::ImportExpression<'a>) {
        match &it.source {
            Expression::StringLiteral(s) => {
                let spec = s.value.as_str().unwrap_or("");
                self.inspector.check_import(spec, it.span.start);
            }
            _ => self.inspector.error(
                it.span.start,
                "import() with a computed specifier is not allowed in a toolkit".into(),
            ),
        }
        walk::walk_import_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &oxc_ast::ast::CallExpression<'a>) {
        if let Expression::Identifier(id) = &it.callee
            && id.name.as_str() == "require"
        {
            self.inspector.error(
                it.span.start,
                "require() is not allowed in a toolkit; use import".into(),
            );
        }
        walk::walk_call_expression(self, it);
    }
}

/// A function that may become a tool: where its JSDoc is looked for, and
/// its parameters.
struct Candidate<'f, 'a> {
    export_name: String,
    /// The statement the JSDoc sits above.
    doc_anchor: u32,
    /// Where the function itself starts, for diagnostics.
    at: u32,
    params: &'f FormalParameters<'a>,
}

/// The parameters of a function declaration with a body.
fn declared<'f, 'a>(f: &'f Function<'a>) -> Option<(u32, &'f FormalParameters<'a>)> {
    f.body.as_ref().map(|_| (f.span.start, &*f.params))
}

/// `const name = (...) => ...` and `const name = function (...) {...}`: the
/// binding name, where the function starts, and its parameters.
fn const_functions<'f, 'a>(
    v: &'f VariableDeclaration<'a>,
) -> Vec<(String, u32, &'f FormalParameters<'a>)> {
    if v.kind != VariableDeclarationKind::Const {
        return vec![];
    }
    v.declarations
        .iter()
        .filter_map(|d| {
            let BindingPattern::BindingIdentifier(id) = &d.id else {
                return None;
            };
            let (at, params) = match d.init.as_ref()? {
                Expression::ArrowFunctionExpression(a) => (a.span.start, &*a.params),
                Expression::FunctionExpression(f) => declared(f)?,
                _ => return None,
            };
            Some((id.name.as_str().to_string(), at, params))
        })
        .collect()
}

/// Read the tools out of `source` without running it. `filename` picks
/// TypeScript or JavaScript by extension (TypeScript when it has none).
pub fn inspect_source(source: &str, filename: &str) -> Inspection {
    let source_type = SourceType::from_path(filename)
        .unwrap_or_else(|_| SourceType::ts())
        .with_module(true);
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();
    let mut ins = Inspector {
        src: source,
        lines: Lines::new(source),
        diagnostics: Vec::new(),
    };
    for d in ret.diagnostics.iter() {
        let offset = d.labels.first().map(|l| l.offset()).unwrap_or(0);
        ins.error(offset, format!("syntax error: {}", d.message));
    }
    if ret.fatal_error || !ret.diagnostics.is_empty() {
        return Inspection {
            tools: vec![],
            diagnostics: ins.diagnostics,
        };
    }
    let program = &ret.program;

    let jsdocs: Vec<Span> = program
        .comments
        .iter()
        .filter(|c| c.is_block() && c.span.source_text(source).starts_with("/**"))
        .map(|c| c.span)
        .collect();

    // Top-level functions an `export { name }` list may refer to:
    // name -> (statement start, function start, parameters).
    let mut local_fns: HashMap<String, (u32, u32, &FormalParameters)> = HashMap::new();
    for stmt in &program.body {
        match stmt {
            Statement::FunctionDeclaration(f) => {
                if let (Some(name), Some((at, params))) = (f.name(), declared(f)) {
                    local_fns.insert(name.as_str().to_string(), (stmt.span().start, at, params));
                }
            }
            Statement::VariableDeclaration(v) => {
                for (name, at, params) in const_functions(v) {
                    local_fns.insert(name, (stmt.span().start, at, params));
                }
            }
            _ => {}
        }
    }

    let mut candidates: Vec<Candidate> = Vec::new();
    for stmt in &program.body {
        let Some(decl) = stmt.as_module_declaration() else {
            continue;
        };
        match decl {
            ModuleDeclaration::ImportDeclaration(d) => {
                ins.check_import(d.source.value.as_str().unwrap_or(""), d.span.start)
            }
            ModuleDeclaration::ExportAllDeclaration(d) => {
                ins.check_import(d.source.value.as_str().unwrap_or(""), d.span.start);
                ins.warning(
                    d.span.start,
                    "re-exports are not inspected; export the tool's function from this file"
                        .into(),
                );
            }
            ModuleDeclaration::ExportFromDeclaration(d) => {
                ins.check_import(d.source.value.as_str().unwrap_or(""), d.span.start);
                ins.warning(
                    d.span.start,
                    "re-exports are not inspected; export the tool's function from this file"
                        .into(),
                );
            }
            ModuleDeclaration::ExportDeclaration(d) => match &d.declaration {
                Declaration::FunctionDeclaration(f) => {
                    if let (Some(name), Some((at, params))) = (f.name(), declared(f)) {
                        candidates.push(Candidate {
                            export_name: name.as_str().to_string(),
                            doc_anchor: d.span.start,
                            at,
                            params,
                        });
                    }
                }
                Declaration::VariableDeclaration(v) => {
                    for (name, at, params) in const_functions(v) {
                        candidates.push(Candidate {
                            export_name: name,
                            doc_anchor: d.span.start,
                            at,
                            params,
                        });
                    }
                }
                Declaration::TSImportEqualsDeclaration(i) => {
                    if let TSModuleReference::ExternalModuleReference(r) = &i.module_reference {
                        ins.check_import(r.expression.value.as_str().unwrap_or(""), i.span.start);
                    }
                }
                _ => {}
            },
            ModuleDeclaration::ExportNamedDeclaration(d) => {
                for s in &d.specifiers {
                    let local = s.local.name();
                    if let Some((anchor, at, params)) = local_fns.get(local.as_str()) {
                        candidates.push(Candidate {
                            export_name: s.exported.name().as_str().to_string(),
                            doc_anchor: *anchor,
                            at: *at,
                            params,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    for stmt in &program.body {
        if let Statement::TSImportEqualsDeclaration(i) = stmt
            && let TSModuleReference::ExternalModuleReference(r) = &i.module_reference
        {
            ins.check_import(r.expression.value.as_str().unwrap_or(""), i.span.start);
        }
    }
    ImportFinder {
        inspector: &mut ins,
    }
    .visit_program(program);

    let mut tools: Vec<ToolPreview> = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    for c in &candidates {
        let doc_span = doc_before(source, &jsdocs, c.doc_anchor);
        let doc = doc_span
            .map(|s| jsdoc::parse(s.source_text(source)))
            .unwrap_or_default();
        let doc_line = doc_span
            .map(|s| ins.lines.at(source, s.start).0)
            .unwrap_or(0);
        let Some(tool) = build_tool(&mut ins, c, &doc, doc_line) else {
            continue;
        };
        if !names.insert(tool.name.clone()) {
            ins.error(c.at, format!("duplicate tool name {:?}", tool.name));
            continue;
        }
        tools.push(tool);
    }
    if candidates.is_empty() {
        ins.diagnostics.push(InspectDiagnostic {
            severity: Severity::Error,
            message: "No exported functions found in source".into(),
            line: 0,
            column: 0,
        });
    }
    ins.diagnostics
        .sort_by_key(|d| (d.line == 0, d.line, d.column));
    Inspection {
        tools,
        diagnostics: ins.diagnostics,
    }
}

/// The JSDoc block that ends right before `anchor`, with only whitespace
/// between them.
fn doc_before(src: &str, jsdocs: &[Span], anchor: u32) -> Option<Span> {
    jsdocs
        .iter()
        .rev()
        .find(|s| s.end <= anchor)
        .filter(|s| {
            src.get(s.end as usize..anchor as usize)
                .is_some_and(|gap| gap.trim().is_empty())
        })
        .copied()
}

fn valid_tool_name(n: &str) -> bool {
    let mut chars = n.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && n.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn build_tool(
    ins: &mut Inspector,
    c: &Candidate,
    doc: &JsDoc,
    doc_line: u32,
) -> Option<ToolPreview> {
    let at = c.at;
    let mut ok = true;
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut param_docs: HashMap<String, String> = HashMap::new();
    let mut tags: Vec<String> = Vec::new();
    let mut category = None;
    let mut icon = None;
    let mut timeline_source = None;
    let mut require_approval = false;
    let mut allow_net: Vec<String> = Vec::new();
    let mut deps: Vec<IntegrationDependency> = Vec::new();

    for tag in &doc.tags {
        let line = doc_line + tag.line;
        let text = tag.text.trim();
        match tag.name.as_str() {
            "name" => name = Some(text.to_string()),
            "description" if !text.is_empty() => description = Some(text.to_string()),
            "param" => {
                if let Some((n, d)) = jsdoc::param(text) {
                    param_docs.insert(n, d);
                }
            }
            "tags" => {
                let parts: Vec<&str> = if text.contains(',') {
                    text.split(',').collect()
                } else {
                    text.split_whitespace().collect()
                };
                for p in parts.into_iter().map(str::trim).filter(|p| !p.is_empty()) {
                    if !tags.iter().any(|t| t == p) {
                        tags.push(p.to_string());
                    }
                }
            }
            "category" | "group" if !text.is_empty() => category = Some(text.to_string()),
            "icon" if !text.is_empty() => icon = Some(text.to_string()),
            "timelineSource" if !text.is_empty() => timeline_source = Some(text.to_string()),
            "requireApproval" => match text {
                "" | "true" => require_approval = true,
                "false" => require_approval = false,
                other => {
                    ins.error_at_line(
                        line,
                        format!("@requireApproval takes true or false, not {other:?}"),
                    );
                    ok = false;
                }
            },
            "allowNet" => match parse_allow_net(text) {
                Ok(hosts) => allow_net = hosts,
                Err(m) => {
                    ins.error_at_line(line, format!("@allowNet on {}: {m}", c.export_name));
                    ok = false;
                }
            },
            "sourceType" => {
                ins.error_at_line(
                    line,
                    "@sourceType is not allowed in toolkit source; the host sets it".into(),
                );
                ok = false;
            }
            t if t.starts_with("integrationDependencies.") => {
                let id = &t["integrationDependencies.".len()..];
                if id.is_empty()
                    || !id
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || "_-.".contains(ch))
                {
                    ins.error_at_line(line, format!("@{t}: invalid integration id {id:?}"));
                    ok = false;
                } else if text != "required" && text != "optional" {
                    ins.error_at_line(
                        line,
                        format!("@{t} takes required or optional, not {text:?}"),
                    );
                    ok = false;
                } else if deps.iter().any(|d| d.integration_id == id) {
                    ins.error_at_line(line, format!("@{t} is declared twice"));
                    ok = false;
                } else {
                    deps.push(IntegrationDependency {
                        integration_id: id.to_string(),
                        mode: text.to_string(),
                    });
                }
            }
            _ => {}
        }
    }

    let name = name.unwrap_or_else(|| c.export_name.clone());
    if !valid_tool_name(&name) {
        ins.error(
            at,
            format!("tool name {name:?} must match ^[A-Za-z_][A-Za-z0-9_]{{0,127}}$"),
        );
        ok = false;
    }
    let description = description
        .or_else(|| (!doc.body.is_empty()).then(|| doc.body.clone()))
        .unwrap_or_else(|| c.export_name.replace('_', " "));

    let mut param_names = Vec::new();
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (i, p) in c.params.items.iter().enumerate() {
        let Some((pname, has_default)) = param_name(p) else {
            ins.error(
                p.span.start,
                format!(
                    "parameter {} of {} is destructured; tool parameters must be plain names",
                    i + 1,
                    c.export_name
                ),
            );
            ok = false;
            continue;
        };
        let mut schema = match &p.type_annotation {
            Some(t) => type_schema(&t.type_annotation),
            None => json!({ "type": "string" }),
        };
        if let (Some(d), Value::Object(o)) = (param_docs.get(&pname), &mut schema)
            && !d.is_empty()
        {
            o.insert("description".into(), Value::String(d.clone()));
        }
        if !(p.optional || has_default) {
            required.push(Value::String(pname.clone()));
        }
        properties.insert(pname.clone(), schema);
        param_names.push(pname);
    }
    if let Some(rest) = &c.params.rest {
        ins.error(
            rest.span.start,
            format!(
                "{} has a rest parameter; tool parameters must be plain names",
                c.export_name
            ),
        );
        ok = false;
    }
    if !ok {
        return None;
    }
    Some(ToolPreview {
        export_name: c.export_name.clone(),
        name,
        description,
        args_schema: json!({
            "type": "object",
            "properties": Value::Object(properties),
            "required": required,
        }),
        param_names,
        integration_dependencies: deps,
        network_allowlist: allow_net,
        tags,
        category,
        icon,
        timeline_source,
        require_approval,
        line: ins.lines.at(ins.src, c.doc_anchor).0,
    })
}

/// The parameter's name and whether it has a default, or `None` when it is
/// destructured.
fn param_name(p: &FormalParameter) -> Option<(String, bool)> {
    match &p.pattern {
        BindingPattern::BindingIdentifier(b) => {
            Some((b.name.as_str().to_string(), p.initializer.is_some()))
        }
        BindingPattern::AssignmentPattern(a) => match &a.left {
            BindingPattern::BindingIdentifier(b) => Some((b.name.as_str().to_string(), true)),
            _ => None,
        },
        _ => None,
    }
}

fn type_schema(t: &TSType) -> Value {
    match t {
        TSType::TSStringKeyword(_) => json!({ "type": "string" }),
        TSType::TSNumberKeyword(_) => json!({ "type": "number" }),
        TSType::TSBooleanKeyword(_) => json!({ "type": "boolean" }),
        TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_) | TSType::TSVoidKeyword(_) => {
            json!({})
        }
        TSType::TSParenthesizedType(p) => type_schema(&p.type_annotation),
        TSType::TSArrayType(a) => json!({ "type": "array", "items": type_schema(&a.element_type) }),
        TSType::TSTypeLiteral(lit) => {
            let mut props = Map::new();
            let mut req = Vec::new();
            let mut extra: Option<Value> = None;
            for m in &lit.members {
                match m {
                    TSSignature::TSPropertySignature(ps) => {
                        let Some(key) = property_key(&ps.key) else {
                            continue;
                        };
                        let s = ps
                            .type_annotation
                            .as_ref()
                            .map(|t| type_schema(&t.type_annotation))
                            .unwrap_or_else(|| json!({ "type": "string" }));
                        if !ps.optional {
                            req.push(Value::String(key.clone()));
                        }
                        props.insert(key, s);
                    }
                    TSSignature::TSIndexSignature(ix) => {
                        extra = Some(type_schema(&ix.type_annotation.type_annotation));
                    }
                    _ => {}
                }
            }
            let mut o = json!({ "type": "object", "properties": props, "required": req });
            if let Some(e) = extra {
                o["additionalProperties"] = e;
            }
            o
        }
        TSType::TSTypeReference(r) => {
            let name = match &r.type_name {
                TSTypeName::IdentifierReference(i) => i.name.as_str(),
                _ => "",
            };
            let args: Vec<&TSType> = r
                .type_arguments
                .as_ref()
                .map(|a| a.params.iter().collect())
                .unwrap_or_default();
            match (name, args.as_slice()) {
                ("integer", []) => json!({ "type": "integer" }),
                ("Record", [TSType::TSStringKeyword(_), v]) => {
                    json!({ "type": "object", "additionalProperties": type_schema(v) })
                }
                ("Array", [item]) => json!({ "type": "array", "items": type_schema(item) }),
                _ => json!({ "type": "string" }),
            }
        }
        _ => json!({ "type": "string" }),
    }
}

fn property_key(k: &PropertyKey) -> Option<String> {
    match k {
        PropertyKey::StaticIdentifier(i) => Some(i.name.as_str().to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(str::to_string),
        _ => None,
    }
}

const PRIVATE_SUFFIXES: &[&str] = &["localhost", "local", "internal", "lan", "home.arpa"];

/// `@allowNet` is a JSON array or a comma list of public DNS hostnames.
fn parse_allow_net(text: &str) -> Result<Vec<String>, String> {
    let raw: Vec<String> = if text.trim_start().starts_with('[') {
        serde_json::from_str::<Vec<String>>(text)
            .map_err(|e| format!("not a JSON array of strings: {e}"))?
    } else {
        text.split(',').map(str::to_string).collect()
    };
    let mut hosts: Vec<String> = Vec::new();
    for h in raw {
        let h = h.trim().to_ascii_lowercase();
        if h.is_empty() {
            continue;
        }
        check_host(&h)?;
        if !hosts.contains(&h) {
            hosts.push(h);
        }
    }
    if hosts.is_empty() {
        return Err("lists no hosts".into());
    }
    if hosts.len() > MAX_ALLOW_NET {
        return Err(format!(
            "lists {} hosts; at most {MAX_ALLOW_NET} are allowed",
            hosts.len()
        ));
    }
    Ok(hosts)
}

fn check_host(h: &str) -> Result<(), String> {
    let bare = h.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<IpAddr>().is_ok() {
        return Err(format!(
            "{h:?} is an IP address; only DNS hostnames are allowed"
        ));
    }
    if h.contains('*') {
        return Err(format!("{h:?} is a wildcard; list exact hostnames"));
    }
    if h.contains("://") || h.contains('/') || h.contains(':') || h.contains('@') {
        return Err(format!(
            "{h:?} is not a bare hostname (no scheme, port, path, or user)"
        ));
    }
    let name = h.trim_end_matches('.');
    if PRIVATE_SUFFIXES
        .iter()
        .any(|s| name == *s || name.ends_with(&format!(".{s}")))
    {
        return Err(format!("{h:?} is not a public hostname"));
    }
    let labels: Vec<&str> = name.split('.').collect();
    let valid_label = |l: &&str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    if name.len() > 253
        || labels.len() < 2
        || !labels.iter().all(valid_label)
        || labels
            .last()
            .is_some_and(|t| t.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(format!("{h:?} is not a public DNS hostname"));
    }
    Ok(())
}
