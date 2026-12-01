//! Static discovery of a toolkit's tools with the oxc parser. Nothing runs.
//!
//! Only code facts come out: each tool's name, description, parameter
//! names, an input schema from the TypeScript types (or literal defaults),
//! and the raw JSDoc tags. What a tag such as `@allowNet` means is the
//! host's business.

use std::collections::{HashMap, HashSet};

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BindingPattern, Declaration, Expression, FormalParameter, FormalParameters, Function,
    ModuleDeclaration, PropertyKey, Statement, TSModuleReference, TSSignature, TSType, TSTypeName,
    UnaryOperator, VariableDeclaration, VariableDeclarationKind,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use serde_json::{Map, Value, json};

use super::jsdoc::{self, JsDoc};
use super::{InspectDiagnostic, Inspection, JsDocTag, Severity, ToolPreview, import_allowed};

struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    fn new(src: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        Lines { starts }
    }

    /// 1-based line and column of a byte offset. The column counts Unicode
    /// characters (not bytes) from the start of the line.
    fn at(&self, src: &str, offset: u32) -> (u32, u32) {
        let mut off = (offset as usize).min(src.len());
        while !src.is_char_boundary(off) {
            off -= 1;
        }
        let line = self.starts.partition_point(|s| *s <= off) - 1;
        let col = src[self.starts[line]..off].chars().count();
        (line as u32 + 1, col as u32 + 1)
    }
}

struct Inspector<'s> {
    src: &'s str,
    lines: Lines,
    modules: &'s [String],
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

    fn check_import(&mut self, spec: &str, offset: u32) {
        if !import_allowed(spec, self.modules) {
            self.error(
                offset,
                format!("'source' contains disallowed external import '{spec}'"),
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
/// No bare imports are allowed.
pub fn inspect_source(source: &str, filename: &str) -> Inspection {
    inspect_source_with(source, filename, &[])
}

/// [`inspect_source`], also allowing imports of the embedder's virtual
/// modules named in `modules`.
pub fn inspect_source_with(source: &str, filename: &str, modules: &[String]) -> Inspection {
    use crate::prepare::{
        budget,
        process::{self, Output, Request},
    };
    let failure = |message: String| Inspection {
        tools: vec![],
        diagnostics: vec![InspectDiagnostic {
            severity: Severity::Error,
            message,
            line: 0,
            column: 0,
        }],
    };
    if source.len() > budget::MAX_SOURCE_BYTES
        || filename.len() > 4096
        || modules.len() > budget::MAX_MODULES
        || modules.iter().any(|n| n.len() > 4096)
    {
        return failure("inspection exceeds preparation input budget".into());
    }
    if process::isolated() {
        return match process::request(
            || {
                Ok(Request::Inspect {
                    source: source.into(),
                    name: filename.into(),
                    modules: modules.to_vec(),
                })
            },
            &mut |_| {},
        ) {
            Ok(Output::Inspection(i)) => i,
            Ok(_) => unreachable!(),
            Err(e) => failure(e.to_string()),
        };
    }
    inspect_source_impl(source, filename, modules)
}

/// Instrumentation-only parser. The fuzz harness supplies its own resource
/// and process limits; normal builds do not expose this bypass.
#[cfg(fuzzing)]
#[doc(hidden)]
pub fn inspect_source_for_fuzzing(source: &str, filename: &str) -> Inspection {
    inspect_source_impl(source, filename, &[])
}

fn inspect_source_impl(source: &str, filename: &str, modules: &[String]) -> Inspection {
    let source_type = SourceType::from_path(filename)
        .unwrap_or_else(|_| SourceType::ts())
        .with_module(true);
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();
    let mut ins = Inspector {
        src: source,
        lines: Lines::new(source),
        modules,
        diagnostics: Vec::new(),
    };
    for d in ret.diagnostics.iter() {
        let offset = d.labels.first().map(|l| l.offset()).unwrap_or(0);
        let (line, column) = ins.lines.at(source, offset);
        let msg = d.message.trim_end_matches('.');
        ins.error(
            offset,
            format!(
                "JavaScript syntax error at line {line}, column {column}: {msg}. Correct the function and validate again."
            ),
        );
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
    let comments: Vec<Span> = program.comments.iter().map(|c| c.span).collect();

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
    // Exported names with a body-less signature: (name, offset, declare).
    let mut signatures: Vec<(String, u32, bool)> = Vec::new();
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
            ModuleDeclaration::ExportDefaultDeclaration(d) => ins.error(
                d.span.start,
                "export default is not supported in a toolkit; export each tool by name".into(),
            ),
            ModuleDeclaration::ExportDeclaration(d) => match &d.declaration {
                Declaration::FunctionDeclaration(f) => {
                    let Some(name) = f.name() else { continue };
                    match declared(f) {
                        Some((at, params)) => candidates.push(Candidate {
                            export_name: name.as_str().to_string(),
                            doc_anchor: d.span.start,
                            at,
                            params,
                        }),
                        None => {
                            signatures.push((name.as_str().to_string(), d.span.start, f.declare))
                        }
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
                        let exported = s.exported.name().as_str().to_string();
                        if exported == "default" {
                            ins.error(
                                d.span.start,
                                "export default is not supported in a toolkit; export each tool by name"
                                    .into(),
                            );
                            continue;
                        }
                        candidates.push(Candidate {
                            export_name: exported,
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

    let overloaded: HashSet<String> = signatures
        .iter()
        .filter(|(_, _, declare)| !declare)
        .map(|(n, _, _)| n.clone())
        .collect();
    for (name, at, declare) in &signatures {
        if *declare {
            ins.error(
                *at,
                format!(
                    "export declare function {name} has no implementation; a tool must be a function with a body"
                ),
            );
        }
    }
    let mut reported_overloads: HashSet<String> = HashSet::new();
    for (name, at, declare) in &signatures {
        if !declare && reported_overloads.insert(name.clone()) {
            ins.error(
                *at,
                format!(
                    "exported function {name} is overloaded; a tool must have exactly one signature"
                ),
            );
        }
    }

    let mut tools: Vec<ToolPreview> = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    for c in &candidates {
        if overloaded.contains(&c.export_name) {
            continue;
        }
        let doc_span = doc_before(source, &jsdocs, &comments, c.doc_anchor);
        let doc = doc_span
            .map(|s| jsdoc::parse(s.source_text(source)))
            .unwrap_or_default();
        let Some(tool) = build_tool(&mut ins, c, &doc) else {
            continue;
        };
        if !names.insert(tool.name.clone()) {
            ins.error(
                c.at,
                format!("Duplicate tool name '{}' in module", tool.name),
            );
            continue;
        }
        tools.push(tool);
    }
    if candidates.is_empty() && signatures.is_empty() {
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

/// The JSDoc block nearest above `anchor`. Only whitespace and ordinary
/// comments (`//`, `/* */`) may sit between them.
fn doc_before(src: &str, jsdocs: &[Span], comments: &[Span], anchor: u32) -> Option<Span> {
    let doc = jsdocs.iter().rev().find(|s| s.end <= anchor)?;
    let mut pos = doc.end;
    for c in comments
        .iter()
        .filter(|c| c.start >= doc.end && c.end <= anchor)
    {
        if !src.get(pos as usize..c.start as usize)?.trim().is_empty() {
            return None;
        }
        pos = c.end;
    }
    src.get(pos as usize..anchor as usize)?
        .trim()
        .is_empty()
        .then_some(*doc)
}

fn valid_tool_name(n: &str) -> bool {
    let mut chars = n.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && n.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_param_name(n: &str) -> bool {
    let mut chars = n.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn build_tool(ins: &mut Inspector, c: &Candidate, doc: &JsDoc) -> Option<ToolPreview> {
    let at = c.at;
    let mut ok = true;
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut param_docs: HashMap<String, String> = HashMap::new();
    for tag in &doc.tags {
        let text = tag.text.trim();
        match tag.name.as_str() {
            "name" if !text.is_empty() => name = Some(text.to_string()),
            "description" if !text.is_empty() => description = Some(text.to_string()),
            "param" => {
                if let Some((n, d)) = jsdoc::param(text) {
                    param_docs.insert(n, d);
                }
            }
            _ => {}
        }
    }

    let name = name.unwrap_or_else(|| c.export_name.clone());
    if !valid_tool_name(&name) {
        ins.error(
            at,
            format!("Invalid tool name '{name}' for export '{}'", c.export_name),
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
        let Some((pname, default)) = param_name(p) else {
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
        if !valid_param_name(&pname) {
            ins.error(
                p.span.start,
                format!(
                    "Function '{}' has invalid parameter name '{pname}'",
                    c.export_name
                ),
            );
            ok = false;
            continue;
        }
        let mut schema = match (&p.type_annotation, default) {
            (Some(t), _) => type_schema(&t.type_annotation),
            (None, Some(d)) => literal_schema(d).unwrap_or_else(|| json!({ "type": "string" })),
            (None, None) => json!({ "type": "string" }),
        };
        if let (Some(d), Value::Object(o)) = (param_docs.get(&pname), &mut schema)
            && !d.is_empty()
        {
            o.insert("description".into(), Value::String(d.clone()));
        }
        if !(p.optional || default.is_some()) {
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
        args_schema: object_schema(properties, required),
        param_names,
        jsdoc_tags: doc
            .tags
            .iter()
            .map(|t| JsDocTag {
                name: t.name.clone(),
                text: t.text.clone(),
            })
            .collect(),
        line: ins.lines.at(ins.src, c.doc_anchor).0,
    })
}

/// `{"type": "object", "properties": ..., "required": ...}`, without
/// `required` when nothing is.
fn object_schema(properties: Map<String, Value>, required: Vec<Value>) -> Value {
    let mut o = json!({ "type": "object", "properties": properties });
    if !required.is_empty() {
        o["required"] = Value::Array(required);
    }
    o
}

/// The parameter's name and default value, or `None` when it is
/// destructured.
fn param_name<'p, 'a>(p: &'p FormalParameter<'a>) -> Option<(String, Option<&'p Expression<'a>>)> {
    match &p.pattern {
        BindingPattern::BindingIdentifier(b) => {
            Some((b.name.as_str().to_string(), p.initializer.as_deref()))
        }
        BindingPattern::AssignmentPattern(a) => match &a.left {
            BindingPattern::BindingIdentifier(b) => {
                Some((b.name.as_str().to_string(), Some(&a.right)))
            }
            _ => None,
        },
        _ => None,
    }
}

/// The schema an untyped parameter gets from a literal default.
fn literal_schema(e: &Expression) -> Option<Value> {
    match e {
        Expression::NumericLiteral(_) => Some(json!({ "type": "number" })),
        Expression::UnaryExpression(u)
            if matches!(
                u.operator,
                UnaryOperator::UnaryNegation | UnaryOperator::UnaryPlus
            ) && matches!(u.argument, Expression::NumericLiteral(_)) =>
        {
            Some(json!({ "type": "number" }))
        }
        Expression::StringLiteral(_) => Some(json!({ "type": "string" })),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
            Some(json!({ "type": "string" }))
        }
        Expression::BooleanLiteral(_) => Some(json!({ "type": "boolean" })),
        Expression::ParenthesizedExpression(p) => literal_schema(&p.expression),
        Expression::ArrayExpression(a) => {
            let first = a
                .elements
                .first()
                .and_then(|el| el.as_expression())
                .and_then(literal_schema);
            Some(match first {
                Some(items) => json!({ "type": "array", "items": items }),
                None => json!({ "type": "array" }),
            })
        }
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
            match extra {
                Some(e) if props.is_empty() => {
                    json!({ "type": "object", "additionalProperties": e })
                }
                Some(e) => {
                    let mut o = object_schema(props, req);
                    o["additionalProperties"] = e;
                    o
                }
                None => object_schema(props, req),
            }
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
                ("Record", [_, v]) => {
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
