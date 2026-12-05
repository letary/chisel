//! The module graph: parse every reachable module (resolver + TS-strip), and extract its imports,
//! exports, and the hygiene contexts (`SyntaxContext`) the linker keys on. The declared number
//! types are collected between the two (`types.rs`).
//!
//! Each module gets fresh resolver marks, so a top-level binding is globally identified by
//! `(name, top_level_ctxt)` and a free/global reference by `(name, unresolved_ctxt)`.

use std::collections::{HashMap, HashSet};

use swc_core::atoms::{Atom, Wtf8Atom};
use swc_core::common::sync::Lrc;
use swc_core::common::util::take::Take;
use swc_core::common::{BytePos, Mark, SourceMap, Span, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::transforms::base::resolver;
use swc_core::ecma::visit::{VisitMut, VisitMutWith};

use crate::flatten_ui;
use crate::host;
use crate::parse;
use crate::reactive_ui;
use crate::resolve;
use crate::tla;
use crate::types::{self, Types};
use crate::vocab::Vocab;

/// A specifier that imports a non-JS/TS file is an asset (`./hero.png`, `./model.glb`, `./font.ttf`)
/// when the map has no file of that path (one it has is a module: a `.json`'s text a JSON module).
fn is_asset_specifier(spec: &str) -> bool {
    let file = spec.rsplit('/').next().unwrap_or(spec);
    match file.rfind('.') {
        Some(i) => !matches!(&file[i + 1..], "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs"),
        None => false,
    }
}

/// Resolve an asset path to its URL (mapped, else the path itself).
fn asset_url(assets: &HashMap<String, String>, path: &str) -> String {
    assets.get(path).cloned().unwrap_or_else(|| path.to_string())
}

fn string_expr(s: &str) -> Expr {
    Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: Wtf8Atom::from(s), raw: None }))
}

/// `const <name> = <expr>` with the given binding context (so references resolve to it).
fn const_expr_item(name: &str, expr: Expr, ctxt: SyntaxContext) -> ModuleItem {
    let id = Ident::new(Atom::from(name), DUMMY_SP, ctxt);
    ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(VarDecl {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        kind: VarDeclKind::Const,
        declare: false,
        decls: vec![VarDeclarator {
            span: DUMMY_SP,
            name: Pat::Ident(BindingIdent { id, type_ann: None }),
            init: Some(Box::new(expr)),
            definite: false,
        }],
    }))))
}

/// `const <name> = "<url>"`.
fn const_string_item(name: &str, url: &str, ctxt: SyntaxContext) -> ModuleItem {
    const_expr_item(name, string_expr(url), ctxt)
}

/// The synthetic binding name an `export default <…>` is lowered to (one default per module, so a
/// fixed name is fine — `hygiene()` makes it globally unique across modules).
const DEFAULT_LOCAL: &str = "__chisel_default";

/// Lower an `export default` declaration to a normal top-level item: a named class/function keeps its
/// own binding; an anonymous one is bound to the synthetic default name.
fn default_decl_to_item(decl: DefaultDecl, ctxt: SyntaxContext) -> ModuleItem {
    match decl {
        DefaultDecl::Class(c) => match c.ident {
            Some(ident) => ModuleItem::Stmt(Stmt::Decl(Decl::Class(ClassDecl { ident, declare: false, class: c.class }))),
            None => const_expr_item(DEFAULT_LOCAL, Expr::Class(ClassExpr { ident: None, class: c.class }), ctxt),
        },
        DefaultDecl::Fn(f) => match f.ident {
            Some(ident) => ModuleItem::Stmt(Stmt::Decl(Decl::Fn(FnDecl { ident, declare: false, function: f.function }))),
            None => const_expr_item(DEFAULT_LOCAL, Expr::Fn(FnExpr { ident: None, function: f.function }), ctxt),
        },
        DefaultDecl::TsInterfaceDecl(_) => ModuleItem::Stmt(Stmt::Empty(EmptyStmt { span: DUMMY_SP })),
    }
}

/// Pre-parse `define` values into replacement expressions (numeric or boolean literals).
fn parse_define(define: &HashMap<String, String>) -> HashMap<String, Expr> {
    define
        .iter()
        .filter_map(|(k, v)| {
            let v = v.trim();
            let expr = match v {
                "true" | "false" => Some(Expr::Lit(Lit::Bool(Bool { span: DUMMY_SP, value: v == "true" }))),
                _ => v
                    .parse::<f64>()
                    .ok()
                    .map(|n| Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: n, raw: None }))),
            };
            expr.map(|e| (k.clone(), e))
        })
        .collect()
}

/// Replaces free identifiers matching a `define` key with the substituted value (esbuild `define:`).
struct DefineSubst<'a> {
    define: &'a HashMap<String, Expr>,
    unresolved_ctxt: SyntaxContext,
}
impl VisitMut for DefineSubst<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        if let Expr::Ident(id) = e {
            // Only a *free* reference (a top-level/local `DEG2RAD` const must be left alone).
            if id.ctxt == self.unresolved_ctxt {
                if let Some(repl) = self.define.get(id.sym.as_str()) {
                    *e = repl.clone();
                }
            }
        }
    }
}

/// The literal boolean value of an expression, if it is one (through parens).
fn bool_lit(e: &Expr) -> Option<bool> {
    match e {
        Expr::Lit(Lit::Bool(b)) => Some(b.value),
        Expr::Paren(p) => bool_lit(&p.expr),
        _ => None,
    }
}

/// Folds boolean-literal branches after `define` substitution, so `if (EDITOR) { … }` under
/// `EDITOR: "false"` disappears from the AST *before* linking — anything referenced only from the
/// dead branch loses its last edge and is tree-shaken like ordinary unused code. Handles `!b`,
/// `b && x` / `b || x`, `b ? a : c`, and `if (b)` statements (bottom-up, so `if (!EDITOR)` folds
/// too). Caveat: `var`/function hoisting out of a dropped branch is not preserved — the SDK and
/// project code are `let`/`const` TS, where this cannot be observed. The host imports' presence
/// tests a level decides fold through it too (`host.rs`).
pub(crate) struct ConstFold;

impl VisitMut for ConstFold {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        let folded = match e {
            Expr::Unary(u) if u.op == UnaryOp::Bang => {
                bool_lit(&u.arg).map(|b| Expr::Lit(Lit::Bool(Bool { span: u.span, value: !b })))
            }
            Expr::Bin(b) if b.op == BinaryOp::LogicalAnd => {
                bool_lit(&b.left).map(|l| *(if l { b.right.take() } else { b.left.take() }))
            }
            Expr::Bin(b) if b.op == BinaryOp::LogicalOr => {
                bool_lit(&b.left).map(|l| *(if l { b.left.take() } else { b.right.take() }))
            }
            Expr::Cond(c) => bool_lit(&c.test).map(|t| *(if t { c.cons.take() } else { c.alt.take() })),
            _ => None,
        };
        if let Some(f) = folded {
            *e = f;
        }
    }

    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        s.visit_mut_children_with(self);
        if let Stmt::If(i) = s {
            if let Some(t) = bool_lit(&i.test) {
                *s = if t {
                    *i.cons.take()
                } else {
                    match i.alt.take() {
                        Some(alt) => *alt,
                        None => Stmt::Empty(EmptyStmt { span: i.span }),
                    }
                };
            }
        }
    }

    // Prune the empty statements folding leaves behind (statement lists + module top level).
    fn visit_mut_stmts(&mut self, stmts: &mut Vec<Stmt>) {
        stmts.visit_mut_children_with(self);
        stmts.retain(|s| !matches!(s, Stmt::Empty(_)));
    }

    fn visit_mut_module_items(&mut self, items: &mut Vec<ModuleItem>) {
        items.visit_mut_children_with(self);
        items.retain(|i| !matches!(i, ModuleItem::Stmt(Stmt::Empty(_))));
    }
}

/// Replaces `asset("./x")` calls with the asset's URL string (compile-time macro; the name is the
/// vocabulary's `assets.macro`).
struct AssetDesugar<'a> {
    assets: &'a HashMap<String, String>,
    macro_name: &'a str,
    unresolved_ctxt: SyntaxContext,
}
impl VisitMut for AssetDesugar<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        if let Expr::Call(call) = e {
            if let Callee::Expr(callee) = &call.callee {
                if let Expr::Ident(id) = &**callee {
                    if id.sym == self.macro_name && id.ctxt == self.unresolved_ctxt && call.args.len() == 1 && call.args[0].spread.is_none() {
                        if let Expr::Lit(Lit::Str(s)) = &*call.args[0].expr {
                            let url = asset_url(self.assets, s.value.as_str().unwrap_or(""));
                            *e = string_expr(&url);
                        }
                    }
                }
            }
        }
    }
}

/// A single value-level import specifier (`import { imported as local }`).
#[derive(Debug, Clone)]
pub struct ImportSpec {
    pub local: String,
    pub imported: String,
    /// The specifier's place in its module (`{ x }`'s `x`), where an error of the import is.
    pub span: Span,
}

/// One export entry, before cross-module origin resolution.
#[derive(Debug, Clone)]
pub enum RawExport {
    /// `export <decl>` or `export { local as name }` — a binding defined in this module.
    Local { local: String },
    /// `export { imported as name } from "./x"` — re-export from another module (resolved path).
    ReExport { source: String, imported: String },
    /// `export * as name from "./x"` — the namespace object of another module (resolved path).
    Namespace { source: String },
}

/// `export * from "./x"` (resolved path).
#[derive(Debug, Clone)]
pub struct StarReExport {
    pub source: String,
}

pub struct ModuleInfo {
    pub id: usize,
    pub path: String,
    /// A JSON module: the file's text is JSON, the module its value as the default export.
    pub json: bool,
    pub module: Module,
    pub unresolved_ctxt: SyntaxContext,
    pub top_level_ctxt: SyntaxContext,
    /// What each specifier the module writes resolved to (the key of a file of the map): those of
    /// its imports and re-exports of values and of types alike (the struct classes' types follow
    /// a type-only import, `structs.rs`). One that did not resolve is not here.
    pub resolved: HashMap<String, String>,
    /// Resolved import edges: (target module id, specifiers).
    pub imports: Vec<(usize, Vec<ImportSpec>)>,
    /// `import * as ns from "./x"`: the local name and the id of the module whose namespace it is
    /// (its edge is in `imports` too, with no specifier).
    pub namespaces: Vec<(String, usize)>,
    /// exportName → where it comes from.
    pub exports: HashMap<String, RawExport>,
    /// `export * from` sources (resolved paths).
    pub star_exports: Vec<StarReExport>,
    /// A host bridge's module (`host:<bridge>`, the bridge's name): no file, a binding per member
    /// the bundle imports (`host.rs`).
    pub host: Option<String>,
}

pub struct ModuleGraph {
    pub modules: Vec<ModuleInfo>,
    pub path_to_id: HashMap<String, usize>,
    /// The modules' declared number types (`types.rs`), and the modules that declare any.
    pub types: Types,
    pub typed: HashSet<usize>,
    /// What each module says of types, for the struct classes (`structs.rs`), by module id.
    pub type_info: Vec<crate::structs::ModuleTypes>,
    /// The declarations the inliner reads (`structs::Declared`), resolved once the graph is built.
    pub declared: crate::structs::Declared,
    /// The declared types as the owned values' sites read them (`structs::Typing`), made of
    /// `type_info` once the struct classes are resolved.
    pub typing: Option<crate::structs::Typing>,
    /// The entry module's id when it awaits at its top level (`tla.rs`): the linker makes its code
    /// the body of an async function.
    pub awaits: Option<usize>,
    /// Each module's rank in the order the graph discovers them ([`discovery`]), by id: the order
    /// a build's errors are reported in.
    pub ranks: Vec<usize>,
    /// The modules' ids in the order the linker puts their code in the bundle, every module of the
    /// graph (one whose code is all dropped too); empty until it has linked.
    pub order: Vec<usize>,
    /// The host table and the bridges' modules, with a `host` table (`host.rs`).
    pub host: Option<crate::host::Linked>,
}

/// The most errors a build reports; how many more there are is its last line.
pub const MAX_ERRORS: usize = 50;

/// A build's errors as its failure, one a line: in the order of their modules' ranks
/// ([`discovery`]), then of their places in the module (`at`); at most [`MAX_ERRORS`] of them, then
/// `and <n> more errors`.
pub(crate) fn failure(mut errors: Vec<(usize, BytePos, String)>) -> anyhow::Error {
    errors.sort_by_key(|(rank, at, _)| (*rank, *at));
    let more = errors.len().saturating_sub(MAX_ERRORS);
    let mut lines: Vec<String> = errors.into_iter().take(MAX_ERRORS).map(|(_, _, message)| message).collect();
    if more > 0 {
        lines.push(format!("and {more} more error{}", if more == 1 { "" } else { "s" }));
    }
    anyhow::anyhow!("{}", lines.join("\n"))
}

/// The order a depth-first walk from the entries (the user's entry, then each inject entry)
/// discovers the modules in, each module's imports and re-exports followed in the order it writes
/// them (`edges`, by key): each key's rank. It does not depend on the order the modules are read
/// in.
fn discovery(entries: &[String], edges: &HashMap<String, Vec<String>>) -> HashMap<String, usize> {
    let mut rank: HashMap<String, usize> = HashMap::new();
    let mut stack: Vec<&str> = entries.iter().rev().map(String::as_str).collect();
    while let Some(key) = stack.pop() {
        if rank.contains_key(key) {
            continue;
        }
        rank.insert(key.to_string(), rank.len());
        if let Some(next) = edges.get(key) {
            stack.extend(next.iter().rev().map(String::as_str));
        }
    }
    rank
}

impl ModuleGraph {
    pub fn get(&self, id: usize) -> &ModuleInfo {
        &self.modules[id]
    }
}

/// A module specifier / string literal as `&str`. Module paths are always valid UTF-8, so the
/// WTF-8 fallback never fires in practice.
fn as_str(a: &swc_core::atoms::Wtf8Atom) -> &str {
    a.as_str().unwrap_or("")
}

fn export_name(n: &ModuleExportName) -> String {
    match n {
        ModuleExportName::Ident(i) => i.sym.to_string(),
        ModuleExportName::Str(s) => as_str(&s.value).to_string(),
    }
}

/// The `SyntaxContext` resolver assigned to this module's top-level scope, read off the first
/// top-level binding (robust against any drift in how marks map to contexts). `None` if the module
/// declares nothing (e.g. a pure re-export hub like `inject.ts`), in which case it's never the
/// origin of a reference and the value is unused.
fn first_top_binding_ctxt(module: &Module) -> Option<SyntaxContext> {
    for item in &module.body {
        let decl = match item {
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) => Some(&e.decl),
            ModuleItem::Stmt(Stmt::Decl(d)) => Some(d),
            _ => None,
        };
        if let Some(d) = decl {
            match d {
                Decl::Class(c) => return Some(c.ident.ctxt),
                Decl::Fn(f) => return Some(f.ident.ctxt),
                Decl::Var(v) => {
                    for dd in &v.decls {
                        if let Pat::Ident(b) = &dd.name {
                            return Some(b.id.ctxt);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Names bound by a top-level `Decl` (the simple cases the SDK / user code use).
fn decl_names(decl: &Decl) -> Vec<String> {
    match decl {
        Decl::Class(c) => vec![c.ident.sym.to_string()],
        Decl::Fn(f) => vec![f.ident.sym.to_string()],
        Decl::Var(v) => v
            .decls
            .iter()
            .filter_map(|d| match &d.name {
                Pat::Ident(b) => Some(b.id.sym.to_string()),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// The specifiers of a module's import and export declarations, each once, in order: values'
/// and types' alike; not a host import's (`host:<bridge>`, no file: never resolved).
fn specifiers(module: &Module) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in &module.body {
        let src = match item {
            ModuleItem::ModuleDecl(ModuleDecl::Import(i)) => Some(&i.src),
            ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(e)) => e.src.as_ref(),
            ModuleItem::ModuleDecl(ModuleDecl::ExportAll(e)) => Some(&e.src),
            _ => None,
        };
        if let Some(s) = src.map(|s| as_str(&s.value)).filter(|s| host::bridge_of(s).is_none()) {
            if !out.iter().any(|o| o == s) {
                out.push(s.to_string());
            }
        }
    }
    out
}

/// The bridge a host import's specifier names (`spec`, `host:<bridge>`), or why there is none.
fn host_bridge<'a>(linked: Option<&'a host::Linked>, spec: &str, bridge: &str) -> Result<&'a host::Bridge, String> {
    let Some(l) = linked else {
        return Err(format!("\"{spec}\" is a host import, and the request has no `host` table naming its bridge"));
    };
    l.table.bridges.get(bridge).ok_or_else(|| {
        let known: Vec<&str> = l.table.bridges.keys().map(String::as_str).collect();
        format!("there is no host bridge \"{bridge}\" (the `host` table names {})", if known.is_empty() { "none".to_string() } else { known.join(", ") })
    })
}

/// Whether `member` is a member of `bridge` a module may import: one the table names, and no data
/// property.
fn host_member(b: &host::Bridge, bridge: &str, member: &str) -> Result<(), String> {
    match b.members.get(member) {
        None => Err(format!("the host bridge \"{bridge}\" has no member \"{member}\"")),
        Some(m) if m.property => Err(format!("\"{member}\" of the host bridge \"{bridge}\" is a data property, read on its global (`{}.{member}`): it is not imported", b.global)),
        Some(_) => Ok(()),
    }
}

/// Build the graph from `entries` (the user entry first, then any SDK inject entries); each import
/// resolved by `imports` (the client's resolver, else chisel's rules). An error (a module that does
/// not parse, an import that does not resolve, …) does not stop the walk: every module it can
/// reach is read, and the build fails with all of them ([`failure`]). With a host table
/// (`host_table`), a host import (`host:<bridge>`) is the bridge's module, which the graph makes
/// (`host.rs`), and in the compatibility mode a member read on a bridge's global is that import.
pub fn build(
    cm: &Lrc<SourceMap>,
    imports: &resolve::Resolver,
    entries: &[String],
    assets: &HashMap<String, String>,
    define: &HashMap<String, String>,
    reactive_ui: bool,
    flatten_ui: bool,
    vocab: &Vocab,
    host_table: Option<&host::Host>,
) -> anyhow::Result<ModuleGraph> {
    let define_exprs = parse_define(define);
    // The host table's bridges (`host.rs`), and the members each module names of each bridge (an
    // import, a re-export, a read in the compatibility mode), and the bridges an import names.
    let mut linked = host_table.map(host::Linked::new);
    let mut requested: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
    let mut named: std::collections::BTreeSet<String> = Default::default();

    let mut modules: Vec<ModuleInfo> = Vec::new();
    let mut path_to_id: HashMap<String, usize> = HashMap::new();
    // Each entry holds the raw (string-source) imports/exports until all paths are interned.
    let mut raw_imports: Vec<Vec<(String, Vec<ImportSpec>)>> = Vec::new();
    let mut raw_namespaces: Vec<Vec<(String, String)>> = Vec::new();

    let mut types = Types::default();
    let mut typed = HashSet::new();
    let mut awaits = false;
    let mut type_info = Vec::new();

    // The errors, each in its module (its key) at its place there; the modules with no text or
    // that do not parse; what each module read imports, in the order it writes it (`discovery`).
    let mut errors: Vec<(String, BytePos, String)> = Vec::new();
    let mut failed: HashSet<String> = HashSet::new();
    let mut edges: HashMap<String, Vec<String>> = HashMap::new();

    let mut queue: Vec<String> = Vec::new();
    let enqueue = |q: &mut Vec<String>, seen: &HashMap<String, usize>, p: String| {
        if !seen.contains_key(&p) && !q.contains(&p) {
            q.push(p);
        }
    };
    for e in entries {
        enqueue(&mut queue, &path_to_id, e.clone());
    }

    while let Some(path) = queue.pop() {
        if path_to_id.contains_key(&path) || failed.contains(&path) {
            continue;
        }
        let Some(src) = imports.text(&path) else {
            errors.push((path.clone(), BytePos(0), format!("Module not found: {path}")));
            failed.insert(path);
            continue;
        };
        let src: &str = &src;

        let (mut module, json) = match parse::load(cm, &path, src) {
            Ok(m) => m,
            Err(e) => {
                errors.push((path.clone(), BytePos(0), format!("{e:#}")));
                failed.insert(path);
                continue;
            }
        };
        // The bundle is one script, so a module-scope `await` would only fail at load time
        // (SyntaxError, the whole program dead): the entry's may wait (the linker wraps it), any
        // other module's is rejected here with a source position, before any transform, so the
        // span is the user's.
        if entries.first() == Some(&path) {
            awaits |= tla::find_top_level_await(&module).is_some();
        } else if let Some(span) = tla::find_top_level_await(&module) {
            errors.push((path.clone(), span.lo, tla::error(cm, &path, span)));
        }
        // Every specifier resolved once, before the types are stripped (a type-only import goes
        // with them): the client's resolver is asked once a module and a specifier.
        let mut resolved: HashMap<String, String> = HashMap::new();
        let mut missed: HashMap<String, resolve::Miss> = HashMap::new();
        for spec in specifiers(&module) {
            match imports.resolve(&path, &spec) {
                Ok(target) => _ = resolved.insert(spec, target),
                Err(miss) => _ = missed.insert(spec, miss),
            }
        }
        // Where a message of the module is: `path:line:col`.
        let at = |span: Span| parse::place(cm, &path, span);
        // What an import of the module's values resolves to, or why it does not, at the place of
        // its specifier.
        let target_of = |spec: &str, span: Span| -> Result<String, (BytePos, String)> {
            match (resolved.get(spec), missed.get(spec)) {
                (Some(t), _) => Ok(t.clone()),
                (None, Some(miss)) => Err((span.lo, format!("{}: {}", at(span), miss.message()))),
                (None, None) => Err((span.lo, format!("{}: cannot find module \"{spec}\"", at(span)))),
            }
        };
        // The module's errors, each at its place; what it imports and re-exports from, in order.
        let mut failures: Vec<(BytePos, String)> = Vec::new();
        let mut out: Vec<String> = Vec::new();
        let unresolved_mark = Mark::new();
        let top_level_mark = Mark::new();
        module.visit_mut_with(&mut resolver(unresolved_mark, top_level_mark, true));
        let unresolved_ctxt = SyntaxContext::empty().apply_mark(unresolved_mark);
        // The declared number types, while the annotations are there to read.
        if types::collect(&module, unresolved_ctxt, &vocab.types, &mut types) {
            typed.insert(modules.len());
        }
        type_info.push(crate::structs::collect(&module, unresolved_ctxt));
        parse::strip_types(&mut module, unresolved_mark, top_level_mark);

        let top_level_ctxt =
            first_top_binding_ctxt(&module).unwrap_or_else(|| SyntaxContext::empty().apply_mark(top_level_mark));

        // Desugar `asset("./x")` calls to their URL string (compile-time macro).
        module.visit_mut_with(&mut AssetDesugar { assets, macro_name: &vocab.assets.macro_name, unresolved_ctxt });
        // Substitute `define`d free globals (DEG2RAD/RAD2DEG → numeric literals, EDITOR → a
        // boolean), then fold the branches boolean defines decide.
        if !define_exprs.is_empty() {
            module.visit_mut_with(&mut DefineSubst { define: &define_exprs, unresolved_ctxt });
            if define_exprs.values().any(|e| matches!(e, Expr::Lit(Lit::Bool(_)))) {
                module.visit_mut_with(&mut ConstFold);
            }
        }

        let mut imports: Vec<(String, Vec<ImportSpec>)> = Vec::new();
        let mut namespaces: Vec<(String, String)> = Vec::new();
        let mut exports: HashMap<String, RawExport> = HashMap::new();
        let mut star_exports: Vec<StarReExport> = Vec::new();
        // Asset default-imports (`import hero from './hero.png'`) with no backing module become
        // `const hero = "<url>"`.
        let mut asset_consts: Vec<(usize, String, String)> = Vec::new();
        // `export default <…>` item indices to lower to a named binding after the scan.
        let mut default_decls: Vec<usize> = Vec::new();

        for (item_idx, item) in module.body.iter().enumerate() {
            let ModuleItem::ModuleDecl(decl) = item else { continue };
            match decl {
                ModuleDecl::Import(imp) => {
                    if imp.type_only {
                        continue;
                    }
                    let spec_str = as_str(&imp.src.value);
                    // A host import (`host:<bridge>`): the bridge's module, which is no file.
                    if let Some(bridge) = host::bridge_of(spec_str) {
                        let b = match host_bridge(linked.as_ref(), spec_str, bridge) {
                            Ok(b) => b,
                            Err(why) => {
                                failures.push((imp.src.span.lo, format!("{}: {why}", at(imp.src.span))));
                                continue;
                            }
                        };
                        let mut specs = Vec::new();
                        for s in &imp.specifiers {
                            match s {
                                ImportSpecifier::Named(n) if !n.is_type_only => {
                                    let member = n.imported.as_ref().map(export_name).unwrap_or_else(|| n.local.sym.to_string());
                                    if let Err(why) = host_member(b, bridge, &member) {
                                        failures.push((n.span.lo, format!("{}: {why}", at(n.span))));
                                        continue;
                                    }
                                    requested.entry(bridge.to_string()).or_default().insert(member.clone());
                                    specs.push(ImportSpec { local: n.local.sym.to_string(), imported: member, span: n.span });
                                }
                                ImportSpecifier::Named(_) => {}
                                ImportSpecifier::Default(d) => failures.push((d.span.lo, format!("{}: a host import names its members (`import {{ … }} from \"{spec_str}\"`): the bridge has no default export", at(d.span)))),
                                ImportSpecifier::Namespace(n) => failures.push((n.span.lo, format!("{}: a host import names its members (`import {{ … }} from \"{spec_str}\"`), not the bridge as a namespace", at(n.span)))),
                            }
                        }
                        let target = format!("{}{bridge}", host::SCHEME);
                        named.insert(bridge.to_string());
                        out.push(target.clone());
                        imports.push((target, specs));
                        continue;
                    }
                    // An asset specifier with NO backing module, but a URL in the caller's `assets`
                    // map (standalone / local testing) → a compile-time URL constant. In production
                    // the asset is a real `export default "<url>"` module (resolved below as a
                    // normal default import). With NEITHER, the asset simply isn't there — that's
                    // an error, not a fallback: baking the raw specifier in as a string produced a
                    // reference nothing resolves at runtime, and no diagnostic anywhere. (A
                    // specifier the client's resolver refused is no asset: its error stands.)
                    if matches!(missed.get(spec_str), Some(resolve::Miss::NotFound(_))) && is_asset_specifier(spec_str) {
                        if let [ImportSpecifier::Default(d)] = imp.specifiers.as_slice() {
                            let Some(url) = assets.get(spec_str) else {
                                failures.push((imp.src.span.lo, format!("{}: asset not found: {spec_str} (no module of that path, and no URL in `assets`)", at(imp.src.span))));
                                continue;
                            };
                            asset_consts.push((item_idx, d.local.sym.to_string(), url.clone()));
                            continue;
                        }
                    }
                    let mut specs = Vec::new();
                    let mut ns_local = None;
                    for s in &imp.specifiers {
                        match s {
                            ImportSpecifier::Named(n) if !n.is_type_only => {
                                let imported = n.imported.as_ref().map(export_name).unwrap_or_else(|| n.local.sym.to_string());
                                specs.push(ImportSpec { local: n.local.sym.to_string(), imported, span: n.span });
                            }
                            ImportSpecifier::Named(_) => {}
                            // `import x from './m'` → bind `x` to module `m`'s default export.
                            ImportSpecifier::Default(d) => {
                                specs.push(ImportSpec { local: d.local.sym.to_string(), imported: "default".to_string(), span: d.span });
                            }
                            // `import * as ns from './m'` → `ns` is module `m`'s namespace object
                            // (the linker reads `ns.name` as the binding, `link.rs`).
                            ImportSpecifier::Namespace(n) => ns_local = Some(n.local.sym.to_string()),
                        }
                    }
                    let target = match target_of(spec_str, imp.src.span) {
                        Ok(t) => t,
                        Err(miss) => {
                            failures.push(miss);
                            continue;
                        }
                    };
                    if let Some(local) = ns_local {
                        namespaces.push((local, target.clone()));
                    }
                    out.push(target.clone());
                    enqueue(&mut queue, &path_to_id, target.clone());
                    // Record the edge even for a side-effect-only import (`import './setup'`, no
                    // specifiers) so the target stays reachable from the entry and is treated as user
                    // code (its top-level side effects are kept, not dropped as if it were the SDK).
                    imports.push((target, specs));
                }
                ModuleDecl::ExportDecl(e) => {
                    for name in decl_names(&e.decl) {
                        exports.insert(name.clone(), RawExport::Local { local: name });
                    }
                }
                ModuleDecl::ExportNamed(e) => {
                    if e.type_only {
                        continue;
                    }
                    // `export { setPosition } from "host:gl"`: a member of a bridge passed on.
                    if let Some((src, bridge)) = e.src.as_ref().and_then(|s| Some((s, host::bridge_of(as_str(&s.value))?))) {
                        let spec_str = as_str(&src.value);
                        let b = match host_bridge(linked.as_ref(), spec_str, bridge) {
                            Ok(b) => b,
                            Err(why) => {
                                failures.push((src.span.lo, format!("{}: {why}", at(src.span))));
                                continue;
                            }
                        };
                        let target = format!("{}{bridge}", host::SCHEME);
                        for s in &e.specifiers {
                            match s {
                                ExportSpecifier::Named(n) if !n.is_type_only => {
                                    let member = export_name(&n.orig);
                                    if let Err(why) = host_member(b, bridge, &member) {
                                        failures.push((n.span.lo, format!("{}: {why}", at(n.span))));
                                        continue;
                                    }
                                    let name = n.exported.as_ref().map(export_name).unwrap_or_else(|| member.clone());
                                    requested.entry(bridge.to_string()).or_default().insert(member.clone());
                                    exports.insert(name, RawExport::ReExport { source: target.clone(), imported: member });
                                }
                                ExportSpecifier::Named(_) => {}
                                ExportSpecifier::Namespace(n) => failures.push((n.span.lo, format!("{}: a host bridge passes on its members by name (`export {{ … }} from \"{spec_str}\"`), not as a namespace", at(n.span)))),
                                ExportSpecifier::Default(d) => failures.push((d.exported.span.lo, format!("{}: a host bridge has no default export", at(d.exported.span)))),
                            }
                        }
                        named.insert(bridge.to_string());
                        out.push(target);
                        continue;
                    }
                    let resolved_src = match e.src.as_ref().map(|s| target_of(as_str(&s.value), s.span)) {
                        Some(Ok(t)) => Some(t),
                        Some(Err(miss)) => {
                            failures.push(miss);
                            continue;
                        }
                        None => None,
                    };
                    if let Some(rs) = &resolved_src {
                        out.push(rs.clone());
                        enqueue(&mut queue, &path_to_id, rs.clone());
                    }
                    for s in &e.specifiers {
                        match s {
                            ExportSpecifier::Named(n) if !n.is_type_only => {
                                let orig = export_name(&n.orig);
                                let name = n.exported.as_ref().map(export_name).unwrap_or_else(|| orig.clone());
                                match &resolved_src {
                                    Some(rs) => {
                                        exports.insert(name, RawExport::ReExport { source: rs.clone(), imported: orig });
                                    }
                                    None => {
                                        exports.insert(name, RawExport::Local { local: orig });
                                    }
                                }
                            }
                            ExportSpecifier::Named(_) => {}
                            // `export * as name from './m'`: module `m`'s namespace object.
                            ExportSpecifier::Namespace(n) => match &resolved_src {
                                Some(rs) => _ = exports.insert(export_name(&n.name), RawExport::Namespace { source: rs.clone() }),
                                None => failures.push((n.span.lo, format!("{}: `export * as {}` names no module", at(n.span), export_name(&n.name)))),
                            },
                            ExportSpecifier::Default(d) => failures.push((
                                d.exported.span.lo,
                                format!("{}: `export <name> from` (a default export specifier) is not JavaScript; write `export {{ default as <name> }} from`", at(d.exported.span)),
                            )),
                        }
                    }
                }
                ModuleDecl::ExportAll(e) => {
                    if e.type_only {
                        continue;
                    }
                    if host::bridge_of(as_str(&e.src.value)).is_some() {
                        failures.push((e.src.span.lo, format!("{}: a host bridge passes on its members by name (`export {{ … }} from \"{}\"`), not all of them", at(e.src.span), as_str(&e.src.value))));
                        continue;
                    }
                    let rs = match target_of(as_str(&e.src.value), e.src.span) {
                        Ok(t) => t,
                        Err(miss) => {
                            failures.push(miss);
                            continue;
                        }
                    };
                    out.push(rs.clone());
                    enqueue(&mut queue, &path_to_id, rs.clone());
                    star_exports.push(StarReExport { source: rs });
                }
                // `export default <expr>` → `const __chisel_default = <expr>`; the value can be a
                // runtime expression (a shader URL template reading `_creator.backend`, `SvgSource(…)`).
                ModuleDecl::ExportDefaultExpr(_) => {
                    exports.insert("default".to_string(), RawExport::Local { local: DEFAULT_LOCAL.to_string() });
                    default_decls.push(item_idx);
                }
                // `export default class/function …` → a named decl keeps its name; an anonymous one
                // is bound to the synthetic default name.
                ModuleDecl::ExportDefaultDecl(d) => {
                    let local = match &d.decl {
                        DefaultDecl::Class(c) => Some(c.ident.as_ref().map(|i| i.sym.to_string()).unwrap_or_else(|| DEFAULT_LOCAL.to_string())),
                        DefaultDecl::Fn(f) => Some(f.ident.as_ref().map(|i| i.sym.to_string()).unwrap_or_else(|| DEFAULT_LOCAL.to_string())),
                        DefaultDecl::TsInterfaceDecl(_) => None, // type-only, dropped on strip
                    };
                    if let Some(local) = local {
                        exports.insert("default".to_string(), RawExport::Local { local });
                        default_decls.push(item_idx);
                    }
                }
                ModuleDecl::TsImportEquals(_) | ModuleDecl::TsExportAssignment(_) | ModuleDecl::TsNamespaceExport(_) => {}
            }
        }

        // Rewrite asset default-imports: `import hero from './x.png'` → `const hero = "<url>"`.
        // HOISTED to the top of the body, not left where the import stood: an `import` binding is
        // visible to the whole module wherever it sits, a `const` is not. A tool that appends its
        // generated imports (the lecodes asset macro does, to keep source-map line numbers exact)
        // would otherwise get a const declared *after* its own use — a TDZ ReferenceError at boot.
        // A string const depends on nothing, so the front of the module is always a legal home.
        let hoisted: Vec<ModuleItem> = asset_consts
            .iter()
            .map(|(idx, name, url)| {
                module.body[*idx] = ModuleItem::Stmt(Stmt::Empty(EmptyStmt { span: DUMMY_SP }));
                const_string_item(name, url, top_level_ctxt)
            })
            .collect();

        // Lower `export default <…>` items to plain top-level bindings.
        for idx in default_decls {
            let taken = std::mem::replace(&mut module.body[idx], ModuleItem::Stmt(Stmt::Empty(EmptyStmt { span: DUMMY_SP })));
            module.body[idx] = match taken {
                ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(e)) => const_expr_item(DEFAULT_LOCAL, *e.expr, top_level_ctxt),
                ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(d)) => default_decl_to_item(d.decl, top_level_ctxt),
                other => other, // unreachable, but keep the body intact
            };
        }

        // Both loops above address `module.body` by index, so the hoist lands only now.
        if !hoisted.is_empty() {
            module.body.splice(0..0, hoisted);
        }

        errors.extend(failures.into_iter().map(|(at, message)| (path.clone(), at, message)));
        edges.insert(path.clone(), out);

        let id = modules.len();
        path_to_id.insert(path.clone(), id);
        raw_imports.push(imports);
        raw_namespaces.push(namespaces);
        modules.push(ModuleInfo {
            id,
            path,
            json,
            module,
            unresolved_ctxt,
            top_level_ctxt,
            resolved,
            imports: Vec::new(),
            namespaces: Vec::new(),
            exports,
            star_exports,
            host: None,
        });
    }

    // The compatibility mode: a member read by name on a bridge's global is its import, in every
    // module (a member some module writes stays the global's everywhere).
    if let Some(l) = linked.as_mut().filter(|l| l.table.compat) {
        let globals = host::Globals::new(l);
        let mut written = HashSet::new();
        for m in &modules {
            host::writes(&m.module, m.unresolved_ctxt, &globals, &mut written);
        }
        let mut stats = host::Stats::default();
        for m in modules.iter_mut() {
            let mut c = host::Compat { globals: &globals, unresolved: m.unresolved_ctxt, written: &written, used: &mut requested, stats: &mut stats, errors: Vec::new() };
            m.module.visit_mut_with(&mut c);
            let found = std::mem::take(&mut c.errors);
            errors.extend(found.into_iter().map(|(span, message)| (m.path.clone(), span.lo, format!("{}: {message}", parse::place(cm, &m.path, span)))));
        }
        l.stats = stats;
    }

    // Every module read: the build fails with all their errors.
    let rank = discovery(entries, &edges);
    let rank_of = |key: &str| rank.get(key).copied().unwrap_or(usize::MAX);
    if !errors.is_empty() {
        return Err(failure(errors.into_iter().map(|(key, at, message)| (rank_of(&key), at, message)).collect()));
    }
    // A module for each bridge the modules name: a binding per member they name (`host.rs`).
    if let Some(l) = linked.as_mut() {
        let bridges: std::collections::BTreeSet<String> = named.into_iter().chain(requested.keys().cloned()).collect();
        for bridge in bridges {
            let id = modules.len();
            let (top, unresolved, members) = {
                let hm = l.modules.get_mut(&bridge).expect("a bridge of the table");
                hm.id = id;
                hm.members = requested.remove(&bridge).unwrap_or_default();
                (hm.top, hm.unresolved, hm.members.len())
            };
            l.stats.members += members;
            let (module, exports) = l.module_of(&bridge);
            let path = format!("{}{bridge}", host::SCHEME);
            path_to_id.insert(path.clone(), id);
            raw_imports.push(Vec::new());
            raw_namespaces.push(Vec::new());
            type_info.push(Default::default());
            let exports = exports.into_iter().map(|(name, local)| (name, RawExport::Local { local })).collect();
            modules.push(ModuleInfo { id, path, json: false, module, unresolved_ctxt: unresolved, top_level_ctxt: top, resolved: HashMap::new(), imports: Vec::new(), namespaces: Vec::new(), exports, star_exports: Vec::new(), host: Some(bridge) });
        }
    }
    let ranks = modules.iter().map(|m| rank_of(&m.path)).collect();

    // Second pass: intern import-target paths to module ids.
    for (i, raw) in raw_imports.into_iter().enumerate() {
        let mut resolved = Vec::new();
        for (src, specs) in raw {
            let target = *path_to_id
                .get(&src)
                .ok_or_else(|| anyhow::anyhow!("internal: unresolved module {src}"))?;
            resolved.push((target, specs));
        }
        modules[i].imports = resolved;
    }
    for (i, raw) in raw_namespaces.into_iter().enumerate() {
        modules[i].namespaces = raw.into_iter().map(|(local, src)| (local, path_to_id[&src])).collect();
    }

    let awaits = entries.first().filter(|_| awaits).map(|e| path_to_id[e]);
    let mut graph = ModuleGraph { modules, path_to_id, types, typed, type_info, declared: Default::default(), typing: None, awaits, ranks, order: Vec::new(), host: linked };

    // Reactive-UI desugaring (memoized children maps + auto-wrapped signal reads), over the WHOLE
    // graph: a signal imported from another module is a signal where it is read. Keys on free
    // (unresolved) references to the injected globals, so SDK modules are inert.
    if reactive_ui {
        reactive_ui::apply_graph(&mut graph, &vocab.ui, &vocab.signals);
    }
    // Flatten literal array args of UI factory calls into variadic args (the runtime flattens
    // array arguments one level either way; this saves an allocation per call site). Runs
    // after reactive_ui so its position-based decisions see the original call shapes, and so the
    // reactive text it makes of a container's signal-reading template child is raw-lowered too.
    if flatten_ui {
        for m in &mut graph.modules {
            flatten_ui::apply(m.unresolved_ctxt, &mut m.module, &vocab.ui);
        }
    }

    Ok(graph)
}

/// What a local name of `m` imports: a binding another module exports (its id and the name it
/// exports it as), or a module's namespace (`import * as ns`).
enum Imported<'a> {
    Name(usize, &'a str),
    Namespace(usize),
}

fn import_origin<'a>(m: &'a ModuleInfo, local: &str) -> Option<Imported<'a>> {
    for (tid, specs) in &m.imports {
        for s in specs {
            if s.local == local {
                return Some(Imported::Name(*tid, &s.imported));
            }
        }
    }
    m.namespaces.iter().find(|(l, _)| l == local).map(|(_, t)| Imported::Namespace(*t))
}

/// What a module's export is, followed through the imports and re-exports that pass it on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A top-level binding: its module's id and its name there.
    Binding(usize, String),
    /// The namespace object of a module (`import * as ns`, `export * as ns from`), by its id.
    Namespace(usize),
}

/// Why a module has no export of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoExport {
    /// Nothing exports it.
    Missing,
    /// Its re-exports lead back to themselves (`export { x } from "./b"` in `a`, and the same of
    /// `a` in `b`).
    Cycle,
}

/// Follow `export`/re-export chains to the concrete binding that defines `name` in `module`.
/// Returns `(module_id, local_name)` — a real top-level binding (a namespace is none: see
/// [`resolve_origin`]).
pub fn resolve_export(graph: &ModuleGraph, module: usize, name: &str) -> Option<(usize, String)> {
    match resolve_origin(graph, module, name) {
        Ok(Origin::Binding(m, local)) => Some((m, local)),
        _ => None,
    }
}

/// What `module` exports as `name`, as ES resolves an export: its own binding, an import it passes
/// on, an explicit re-export, a namespace, else the first `export *` source that has it (never for
/// `default`, which `export *` does not pass on). Two `export *` sources of different bindings of
/// one name are not an ambiguity here: the first one in the module wins.
pub fn resolve_origin(graph: &ModuleGraph, module: usize, name: &str) -> Result<Origin, NoExport> {
    resolve_origin_in(graph, module, name, &mut Vec::new())
}

fn resolve_origin_in(graph: &ModuleGraph, module: usize, name: &str, seen: &mut Vec<(usize, String)>) -> Result<Origin, NoExport> {
    if seen.iter().any(|(m, n)| *m == module && n == name) {
        return Err(NoExport::Cycle);
    }
    seen.push((module, name.to_string()));
    let m = &graph.modules[module];
    if let Some(exp) = m.exports.get(name) {
        return match exp {
            RawExport::Local { local } => match import_origin(m, local) {
                // `export { x }` where `x` is itself imported (`import { x } from "./y"`): follow on.
                Some(Imported::Name(tid, imported)) => resolve_origin_in(graph, tid, imported, seen),
                Some(Imported::Namespace(t)) => Ok(Origin::Namespace(t)),
                None => Ok(Origin::Binding(module, local.clone())),
            },
            RawExport::ReExport { source, imported } => {
                let src_id = *graph.path_to_id.get(source).ok_or(NoExport::Missing)?;
                resolve_origin_in(graph, src_id, imported, seen)
            }
            RawExport::Namespace { source } => graph.path_to_id.get(source).map(|t| Origin::Namespace(*t)).ok_or(NoExport::Missing),
        };
    }
    if name == "default" {
        return Err(NoExport::Missing);
    }
    // Fall back to `export *` sources; a source that leads back here has nothing to add.
    for star in &m.star_exports {
        let Some(&src_id) = graph.path_to_id.get(&star.source) else { continue };
        let depth = seen.len();
        if let Ok(found) = resolve_origin_in(graph, src_id, name, seen) {
            return Ok(found);
        }
        seen.truncate(depth);
    }
    Err(NoExport::Missing)
}

/// Every name `module` exports (an `export *` source's too, but its `default`), as the keys of its
/// namespace object are: sorted by their UTF-16 code units, as `Array.prototype.sort` sorts.
pub fn export_names(graph: &ModuleGraph, module: usize) -> Vec<String> {
    fn add(graph: &ModuleGraph, module: usize, star: bool, seen: &mut HashSet<usize>, out: &mut Vec<String>) {
        if !seen.insert(module) {
            return;
        }
        let m = &graph.modules[module];
        for name in m.exports.keys() {
            if !(star && name == "default") && !out.contains(name) {
                out.push(name.clone());
            }
        }
        for s in &m.star_exports {
            if let Some(&src) = graph.path_to_id.get(&s.source) {
                add(graph, src, true, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    add(graph, module, false, &mut HashSet::new(), &mut out);
    out.retain(|n| resolve_origin(graph, module, n).is_ok());
    out.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    out
}
