//! Parsing + TS type-stripping. SWC gives us an owned (`'static`) AST, which is what we want for a
//! bundler that moves nodes between modules and mutates them freely (no arena lifetimes to fight).

use swc_core::common::sync::Lrc;
use swc_core::common::util::take::Take;
use swc_core::common::{FileName, Mark, SourceMap, Span, Spanned, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::parser::{lexer::Lexer, Parser, StringInput, Syntax, TsSyntax};
use swc_core::ecma::transforms::typescript::strip;
use swc_core::ecma::visit::{VisitMut, VisitMutWith};

/// One shared source map for the whole bundle (spans / diagnostics resolve against it).
pub fn source_map() -> Lrc<SourceMap> {
    Default::default()
}

/// A place in a module, as every message of the build names one: `path:line:col`, the line and
/// the column 1-based, of the module as written (`path` alone where the span has no place).
pub fn place(cm: &SourceMap, path: &str, span: Span) -> String {
    match cm.try_lookup_char_pos(span.lo) {
        Ok(l) if !span.is_dummy() => format!("{path}:{}:{}", l.line, l.col.0 + 1),
        _ => path.to_string(),
    }
}

/// What a syntax error says after its place: `path:line:col: syntax error: <the parser's message>`
/// (a module's TypeScript, a `.json` file's JSON). [`crate::Problem::kind`] knows one by it.
pub const SYNTAX_ERROR: &str = "syntax error: ";

/// Parse one TS/TSX source into a `Module`. A syntax error is `path:line:col: syntax error: <SWC's
/// message>`.
pub fn parse_module(cm: &Lrc<SourceMap>, name: &str, src: &str) -> anyhow::Result<Module> {
    let fm = cm.new_source_file(Lrc::new(FileName::Custom(name.to_string())), src.to_string());
    let syntax = Syntax::Typescript(TsSyntax {
        tsx: name.ends_with("tsx") || name.ends_with("jsx"),
        ..Default::default()
    });
    let lexer = Lexer::new(syntax, EsVersion::Es2022, StringInput::from(&*fm), None);
    let mut parser = Parser::new_from(lexer);
    parser
        .parse_module()
        .map_err(|e| anyhow::anyhow!("{}: {SYNTAX_ERROR}{}", place(cm, name, e.span()), e.kind().msg()))
}

/// A module of the map: a `.json` file whose text is JSON is a JSON module, `export default
/// <value>` (as ES's JSON modules: the value `JSON.parse` gives, the default export alone); any
/// other is parsed as TypeScript (a `.json` key whose text is a module, `export default { … }`, as
/// a client that translated its JSON already hands it over, is that module). A `.json` text that is
/// neither is JSON's syntax error at its place (`syntax error: not JSON: <what>`).
pub fn load_module(cm: &Lrc<SourceMap>, name: &str, src: &str) -> anyhow::Result<Module> {
    load(cm, name, src).map(|(module, _)| module)
}

/// [`load_module`], and whether the module is a JSON module (the file's text JSON).
pub fn load(cm: &Lrc<SourceMap>, name: &str, src: &str) -> anyhow::Result<(Module, bool)> {
    if !name.to_ascii_lowercase().ends_with(".json") {
        return parse_module(cm, name, src).map(|m| (m, false));
    }
    let text = src.strip_prefix('\u{feff}').unwrap_or(src);
    match serde_json::from_str::<serde::de::IgnoredAny>(text) {
        Ok(_) => json_module(cm, name, text).map(|m| (m, true)),
        Err(json) => parse_module(cm, name, src).map(|m| (m, false)).map_err(|_| {
            let what = json.to_string();
            let what = what.strip_suffix(&format!(" at line {} column {}", json.line(), json.column())).unwrap_or(&what);
            anyhow::anyhow!("{name}:{}:{}: {SYNTAX_ERROR}not JSON: {what}", json.line(), json.column())
        }),
    }
}

/// `export default <the JSON value>`, the value an expression of the module's own text (its places
/// the file's), with every key `__proto__` a computed one: in a literal it would set the
/// prototype, where `JSON.parse` makes an own property of it.
fn json_module(cm: &Lrc<SourceMap>, name: &str, text: &str) -> anyhow::Result<Module> {
    let fm = cm.new_source_file(Lrc::new(FileName::Custom(name.to_string())), text.to_string());
    let lexer = Lexer::new(Syntax::Es(Default::default()), EsVersion::Es2022, StringInput::from(&*fm), None);
    let mut expr = Parser::new_from(lexer).parse_expr().map_err(|e| anyhow::anyhow!("{}: {SYNTAX_ERROR}{}", place(cm, name, e.span()), e.kind().msg()))?;
    struct OwnProto;
    impl VisitMut for OwnProto {
        fn visit_mut_prop_name(&mut self, key: &mut PropName) {
            let proto = match key {
                PropName::Str(s) => s.value.as_str() == Some("__proto__"),
                PropName::Ident(i) => i.sym == "__proto__",
                _ => false,
            };
            if proto {
                let span = key.span();
                *key = PropName::Computed(ComputedPropName { span, expr: Box::new(Expr::Lit(Lit::Str(Str { span, value: "__proto__".into(), raw: None }))) });
            }
        }
    }
    expr.visit_mut_with(&mut OwnProto);
    let span = expr.span();
    Ok(Module { span: DUMMY_SP, body: vec![ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(ExportDefaultExpr { span, expr }))], shebang: None })
}

/// Strip TypeScript types in place. Must run inside a `GLOBALS` scope, after `resolver`.
/// `strip` is a `Pass` (operates on `Program`), so we bridge the `Module` through one.
pub fn strip_types(module: &mut Module, unresolved: Mark, top_level: Mark) {
    let mut program = Program::Module(module.take());
    program.mutate(strip(unresolved, top_level));
    *module = match program {
        Program::Module(m) => m,
        Program::Script(_) => unreachable!("strip never turns a Module into a Script"),
    };
}
