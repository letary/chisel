//! Typed classes, for a back end that compiles them (the tsundere engine: its docs/language.md,
//! "Typed fields"), and the other declared types a back end and chisel's own passes read.
//!
//! A **typed class** is a class with an instance field (not optional) declared `f64` / `i32`,
//! `f64[]` / `i32[]` or with another typed class (`Ray`'s `origin: Vec3`; rounds until none is
//! added): the engine keeps each number field's contract (every store converts, a typed read has
//! no test but its guard), and chisel's inliner trusts a declaration that names the class
//! (`Types::typed`, `inline.rs`). TypeScript sees an ordinary class: the text of the bundle is
//! the same. A class that implements the SDK's `Struct` (an empty interface, a global type like
//! `f64`: the vocabulary's `types.struct`) says one thing more, which no back end is told: a
//! field declared with it holds a value its object owns (`values.rs`, `Types::structs`).
//!
//! - **Collected before stripping** ([`collect`]), as the number types are (`types.rs`), from each
//!   module right after the resolver: its classes (where each one's node starts, what it
//!   implements, its fields' types), its type aliases, its imports and exports of every kind (a
//!   type-only one too), and the types its bindings and its functions' results are annotated with.
//! - **Resolved across the modules** ([`resolve`]) once the graph is built: a type's name is what
//!   it refers to, through imports, re-exports and the inject entries for a global (free) name. A
//!   class says `implements Struct` when what it implements is the inject entries' `Struct` (or
//!   the free name with no inject entry to find it in); a field's type is `f64` / `i32` when it is
//!   the inject entries' (or a module's alias of one). Each is kept by where its node starts, as
//!   the number types are.
//! - **Checked as written**: the modules that declare a typed class are checked with the others
//!   (`types::checks`): the engine's rules (a typed field has an initialiser and is not optional)
//!   are errors of the build at their place.
//! - **The hints** (`types::Hint`), resolved the same way: a binding or a result declared with a
//!   class whose fields are declared with hints (its fields' hints go in `Types::fields`) or types
//!   (a typed class: its hint stands without number hints), `f64[]` / `i32[]` (`Array<f64>`, an
//!   alias of one: a dense array, which the engine makes the arrays stored into a variable so
//!   declared), `Vec3[]` (an array of a typed class's instances), a typed array by its global name
//!   (`Float32Array`), an object literal type or an interface with such properties (one declared
//!   `f64` / `i32` and not optional is a typed number, `Hint::TypedNumber`, which stands without
//!   number hints too). A union predicts its one member that is an instance, else its one other
//!   hinted member (`Vec3Like = Vec3 | readonly [number, number, number] | number[]` is a `Vec3`).

use std::collections::{HashMap, HashSet};

use swc_core::common::{BytePos, SyntaxContext};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitWith};

use crate::graph::ModuleGraph;
use crate::types::{Hint, NumType, TypedArray};
use crate::vocab;

// What a callback is written against (a signature's parameters, an interface's members).
mod context;
pub use context::{Called, Context};

/// A type as an annotation writes it, for what it may refer to: a name (free: a global), a union
/// of types, or anything else.
#[derive(Clone, Debug)]
enum Raw {
    Ref(String, bool),
    Union(Vec<Raw>),
    /// `T[]`, `readonly T[]`, `Array<T>`, `ReadonlyArray<T>`.
    Array(Box<Raw>),
    /// An object literal type's properties, and its methods' results (a method signature, a
    /// property of a function type: what a call of it gives, which chisel's inference reads).
    Object(Vec<(String, Raw)>, Vec<(String, Raw)>),
    /// `number` (TypeScript's keyword: no hint for the engine, a number to chisel's inliner).
    Num,
    /// A tuple type (`readonly [number, number, number]`): an array, never a number.
    Tuple,
    /// A type no object of a class is: `boolean`, a literal type, `null`, `undefined`,
    /// a function type.
    Prim,
    /// `string`: as `Prim` to chisel, and the engine's hint of a string (`Hint::String`).
    Str,
    /// `undefined` or `null` (an optional property's other member): no object of a class either,
    /// and what a number may be absent as (`number | undefined` is a number's hint).
    Nil,
    /// An intersection (`A & { dir?: Vec2Like }`).
    Inter(Vec<Raw>),
    /// A map by its keys: `Record<K, V>`, or an object type of index signatures alone (`{ [k:
    /// string]: V }`, `true`). No instance of a class is one (a class has no index signature):
    /// what the inference reads (`View::map`); the other readers see what they saw before
    /// (anything, an object type that declares no property).
    Map(bool),
    Other,
}

/// A type-level declaration of a module, by its local name.
#[derive(Clone, Debug)]
enum Decl {
    /// A class declaration: where its node starts.
    Class(BytePos),
    Alias(Raw),
    /// An interface without type parameters or `extends`: its properties and its methods'
    /// results (as `Raw::Object`'s).
    Interface(Vec<(String, Raw)>, Vec<(String, Raw)>),
    /// Anything else that names a type.
    Other,
}

/// A name a module exports: its own (local) or another module's (`export { x } from "./y"`).
#[derive(Clone, Debug)]
enum Export {
    Local(String),
    From(String, String),
}

/// A class of a module (a declaration or an expression).
#[derive(Clone, Debug)]
struct ClassInfo {
    pos: BytePos,
    implements: Vec<Raw>,
    fields: Vec<(String, Raw)>,
    /// The fields declared optional (`target?: Vec3`), with no annotation, and with the SDK's
    /// `Shared<T>` (its name as written: the alias it refers to is resolved with the others).
    optional: HashSet<String>,
    unannotated: HashSet<String>,
    shared: Vec<(String, Raw, Raw)>,
    /// Where the name of its constructor's first parameter starts (`constructor(x: number | Vec3Like)`).
    ctor_first: Option<BytePos>,
    /// Its type parameters, each with its default (`class Aspect<K, P = Node>`).
    params: Vec<(String, Option<Raw>)>,
    /// The type arguments its `extends` clause gives its base (`extends Aspect<"mover", Node>`).
    super_args: Vec<Raw>,
}

/// What one module says of types (see the module comment), collected before they are stripped.
#[derive(Default, Debug)]
pub struct ModuleTypes {
    decls: HashMap<String, Decl>,
    imports: HashMap<String, (String, String)>,
    exports: HashMap<String, Export>,
    stars: Vec<String>,
    classes: Vec<ClassInfo>,
    bindings: Vec<(BytePos, Raw)>,
    results: Vec<(BytePos, Raw)>,
    optional: HashSet<BytePos>,
    contexts: context::Contexts,
}

fn raw(t: &TsType, unresolved: SyntaxContext) -> Raw {
    match t {
        TsType::TsTypeRef(r) if r.type_params.is_none() => match &r.type_name {
            TsEntityName::Ident(id) => Raw::Ref(id.sym.to_string(), id.ctxt == unresolved),
            _ => Raw::Other,
        },
        // The global `Array<T>` (a free name), `Record<K, V>`.
        TsType::TsTypeRef(r) => match (&r.type_name, r.type_params.as_deref().map(|p| &p.params[..])) {
            (TsEntityName::Ident(id), Some([e])) if id.ctxt == unresolved && matches!(id.sym.as_str(), "Array" | "ReadonlyArray") => Raw::Array(Box::new(raw(e, unresolved))),
            (TsEntityName::Ident(id), Some([_, _])) if id.ctxt == unresolved && id.sym == "Record" => Raw::Map(false),
            // A generic class is one class and one layout whatever its arguments are: they say nothing
            // here, and a field declared with a parameter is anything.
            (TsEntityName::Ident(id), _) => Raw::Ref(id.sym.to_string(), id.ctxt == unresolved),
            _ => Raw::Other,
        },
        TsType::TsTypeLit(l) if !l.members.is_empty() && l.members.iter().all(|m| matches!(m, TsTypeElement::TsIndexSignature(_))) => Raw::Map(true),
        TsType::TsArrayType(a) => Raw::Array(Box::new(raw(&a.elem_type, unresolved))),
        TsType::TsTypeOperator(o) if o.op == TsTypeOperatorOp::ReadOnly => raw(&o.type_ann, unresolved),
        TsType::TsTypeLit(l) => Raw::Object(props(&l.members, unresolved), methods(&l.members, unresolved)),
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(u)) => Raw::Union(u.types.iter().map(|t| raw(t, unresolved)).collect()),
        TsType::TsParenthesizedType(p) => raw(&p.type_ann, unresolved),
        TsType::TsKeywordType(k) if k.kind == TsKeywordTypeKind::TsNumberKeyword => Raw::Num,
        TsType::TsKeywordType(k) => match k.kind {
            TsKeywordTypeKind::TsAnyKeyword | TsKeywordTypeKind::TsUnknownKeyword | TsKeywordTypeKind::TsObjectKeyword | TsKeywordTypeKind::TsIntrinsicKeyword => Raw::Other,
            TsKeywordTypeKind::TsUndefinedKeyword | TsKeywordTypeKind::TsNullKeyword => Raw::Nil,
            TsKeywordTypeKind::TsStringKeyword => Raw::Str,
            _ => Raw::Prim,
        },
        TsType::TsLitType(_) | TsType::TsFnOrConstructorType(_) => Raw::Prim,
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsIntersectionType(i)) => Raw::Inter(i.types.iter().map(|t| raw(t, unresolved)).collect()),
        TsType::TsTupleType(_) => Raw::Tuple,
        _ => Raw::Other,
    }
}

/// `r` with the type parameters `names` taken for anything.
fn erase(r: Raw, names: &[String]) -> Raw {
    let all = |rs: Vec<Raw>| rs.into_iter().map(|r| erase(r, names)).collect();
    let props = |ps: Vec<(String, Raw)>| ps.into_iter().map(|(n, r)| (n, erase(r, names))).collect();
    match r {
        Raw::Ref(n, false) if names.contains(&n) => Raw::Other,
        Raw::Union(rs) => Raw::Union(all(rs)),
        Raw::Inter(rs) => Raw::Inter(all(rs)),
        Raw::Array(r) => Raw::Array(Box::new(erase(*r, names))),
        Raw::Object(ps, ms) => Raw::Object(props(ps), props(ms)),
        r => r,
    }
}

/// The properties with a plain name and a type of an object literal type or an interface.
fn props(members: &[TsTypeElement], unresolved: SyntaxContext) -> Vec<(String, Raw)> {
    members
        .iter()
        .filter_map(|m| match m {
            // An optional property may be absent: its type and `undefined`.
            TsTypeElement::TsPropertySignature(p) => match (&*p.key, &p.type_ann) {
                (Expr::Ident(id), Some(t)) if p.optional => Some((id.sym.to_string(), Raw::Union(vec![raw(&t.type_ann, unresolved), Raw::Nil]))),
                (Expr::Ident(id), Some(t)) => Some((id.sym.to_string(), raw(&t.type_ann, unresolved))),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The methods with a plain name of an object literal type or an interface (a method signature, a
/// property of a function type), each with its declared result.
fn methods(members: &[TsTypeElement], unresolved: SyntaxContext) -> Vec<(String, Raw)> {
    members
        .iter()
        .filter_map(|m| match m {
            TsTypeElement::TsMethodSignature(s) => match (&*s.key, &s.type_ann) {
                (Expr::Ident(id), Some(t)) => Some((id.sym.to_string(), raw(&t.type_ann, unresolved))),
                _ => None,
            },
            TsTypeElement::TsPropertySignature(p) => match (&*p.key, p.type_ann.as_deref().map(|t| &*t.type_ann)) {
                (Expr::Ident(id), Some(TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(f)))) => Some((id.sym.to_string(), raw(&f.type_ann.type_ann, unresolved))),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn export_name(n: &ModuleExportName) -> String {
    match n {
        ModuleExportName::Ident(i) => i.sym.to_string(),
        ModuleExportName::Str(s) => s.value.as_str().unwrap_or("").to_string(),
    }
}

/// Collects what `module` says of types (after the resolver, before the types are stripped:
/// `unresolved` is its free names' context).
pub fn collect(module: &Module, unresolved: SyntaxContext) -> ModuleTypes {
    let mut t = ModuleTypes::default();
    let decl = |t: &mut ModuleTypes, d: &swc_core::ecma::ast::Decl, exported: bool| {
        let named = match d {
            swc_core::ecma::ast::Decl::Class(c) => Some((c.ident.sym.to_string(), Decl::Class(c.class.span.lo))),
            // (An alias with type parameters is what it is for any arguments.)
            swc_core::ecma::ast::Decl::TsTypeAlias(a) => {
                let params: Vec<String> = a.type_params.iter().flat_map(|d| &d.params).map(|p| p.name.sym.to_string()).collect();
                Some((a.id.sym.to_string(), Decl::Alias(erase(raw(&a.type_ann, unresolved), &params))))
            }
            swc_core::ecma::ast::Decl::TsInterface(i) if i.type_params.is_none() && i.extends.is_empty() => {
                Some((i.id.sym.to_string(), Decl::Interface(props(&i.body.body, unresolved), methods(&i.body.body, unresolved))))
            }
            swc_core::ecma::ast::Decl::TsInterface(i) => Some((i.id.sym.to_string(), Decl::Other)),
            _ => None,
        };
        if let Some((name, d)) = named {
            if exported {
                t.exports.insert(name.clone(), Export::Local(name.clone()));
            }
            t.decls.insert(name, d);
        }
    };
    for item in &module.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(d)) => decl(&mut t, d, false),
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) => decl(&mut t, &e.decl, true),
            ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(e)) => match &e.decl {
                DefaultDecl::Class(c) => {
                    if let Some(id) = &c.ident {
                        t.decls.insert(id.sym.to_string(), Decl::Class(c.class.span.lo));
                        t.exports.insert("default".into(), Export::Local(id.sym.to_string()));
                    }
                }
                DefaultDecl::TsInterfaceDecl(i) => {
                    t.decls.insert(i.id.sym.to_string(), Decl::Other);
                    t.exports.insert("default".into(), Export::Local(i.id.sym.to_string()));
                }
                DefaultDecl::Fn(_) => {}
            },
            ModuleItem::ModuleDecl(ModuleDecl::Import(i)) => {
                let src = i.src.value.as_str().unwrap_or("").to_string();
                for s in &i.specifiers {
                    let (local, imported) = match s {
                        ImportSpecifier::Named(n) => (n.local.sym.to_string(), n.imported.as_ref().map(export_name).unwrap_or_else(|| n.local.sym.to_string())),
                        ImportSpecifier::Default(d) => (d.local.sym.to_string(), "default".to_string()),
                        ImportSpecifier::Namespace(_) => continue,
                    };
                    t.imports.insert(local, (src.clone(), imported));
                }
            }
            ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(e)) => {
                let src = e.src.as_ref().map(|s| s.value.as_str().unwrap_or("").to_string());
                for s in &e.specifiers {
                    if let ExportSpecifier::Named(n) = s {
                        let orig = export_name(&n.orig);
                        let name = n.exported.as_ref().map(export_name).unwrap_or_else(|| orig.clone());
                        let x = match &src {
                            Some(src) => Export::From(src.clone(), orig),
                            None => Export::Local(orig),
                        };
                        t.exports.insert(name, x);
                    }
                }
            }
            ModuleItem::ModuleDecl(ModuleDecl::ExportAll(e)) => t.stars.push(e.src.value.as_str().unwrap_or("").to_string()),
            _ => {}
        }
    }
    let mut v = Annotations { t: &mut t, unresolved };
    module.visit_with(&mut v);
    t.contexts = context::collect(module, unresolved);
    t
}

/// The classes, and the annotations of bindings and results, at any depth.
struct Annotations<'a> {
    t: &'a mut ModuleTypes,
    unresolved: SyntaxContext,
}

impl Annotations<'_> {
    fn class(&mut self, c: &Class) {
        let implements = c.implements.iter().filter(|i| i.type_args.is_none()).filter_map(|i| match &*i.expr {
            Expr::Ident(id) => Some(Raw::Ref(id.sym.to_string(), id.ctxt == self.unresolved)),
            _ => None,
        });
        let implements: Vec<Raw> = implements.collect();
        let (mut fields, mut optional, mut unannotated, mut shared) = (Vec::new(), HashSet::new(), HashSet::new(), Vec::new());
        for m in &c.body {
            let ClassMember::ClassProp(p) = m else { continue };
            if p.is_static || p.declare || p.is_abstract {
                continue;
            }
            let PropName::Ident(name) = &p.key else { continue };
            let name = name.sym.to_string();
            if p.is_optional {
                optional.insert(name.clone());
            }
            let t = match &p.type_ann {
                None => {
                    unannotated.insert(name.clone());
                    // `hp = 100`: a number, as TypeScript infers it.
                    let literal = |e: &Expr| matches!(e, Expr::Lit(Lit::Num(_)));
                    match p.value.as_deref() {
                        Some(v) if literal(v) => Raw::Num,
                        Some(Expr::Unary(u)) if u.op == UnaryOp::Minus && literal(&u.arg) => Raw::Num,
                        _ => Raw::Other,
                    }
                }
                Some(t) => {
                    // A generic of one parameter may be the SDK's `Shared<T>` (resolved in
                    // `declared`): its base and its parameter.
                    if let TsType::TsTypeRef(TsTypeRef { type_name: TsEntityName::Ident(id), type_params: Some(ps), .. }) = &*t.type_ann {
                        if ps.params.len() == 1 {
                            shared.push((name.clone(), Raw::Ref(id.sym.to_string(), id.ctxt == self.unresolved), raw(&ps.params[0], self.unresolved)));
                        }
                    }
                    raw(&t.type_ann, self.unresolved)
                }
            };
            fields.push((name, t));
        }
        let ctor_first = c.body.iter().find_map(|m| match m {
            ClassMember::Constructor(k) => match k.params.first()? {
                ParamOrTsParamProp::Param(p) => match &p.pat {
                    Pat::Ident(b) => Some(b.id.span.lo),
                    Pat::Assign(a) => match &*a.left {
                        Pat::Ident(b) => Some(b.id.span.lo),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        });
        let params = c.type_params.iter().flat_map(|d| &d.params).map(|p| (p.name.sym.to_string(), p.default.as_deref().map(|t| raw(t, self.unresolved)))).collect();
        let super_args = c.super_type_params.iter().flat_map(|a| &a.params).map(|t| raw(t, self.unresolved)).collect();
        self.t.classes.push(ClassInfo { pos: c.span.lo, implements, fields, optional, unannotated, shared, ctor_first, params, super_args });
    }
}

impl Visit for Annotations<'_> {
    fn visit_class(&mut self, c: &Class) {
        self.class(c);
        c.visit_children_with(self);
    }
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        if let Some(t) = &b.type_ann {
            self.t.bindings.push((b.id.span.lo, raw(&t.type_ann, self.unresolved)));
            // An optional parameter (`p?: Vec3`) may be undefined (`Declared` leaves it out).
            if b.id.optional {
                self.t.optional.insert(b.id.span.lo);
            }
        }
    }
    /// `...rest: T[]`: the annotation is the pattern's, not the name's.
    fn visit_rest_pat(&mut self, r: &RestPat) {
        if let (Some(t), Pat::Ident(b)) = (&r.type_ann, &*r.arg) {
            self.t.bindings.push((b.id.span.lo, raw(&t.type_ann, self.unresolved)));
        }
        r.visit_children_with(self);
    }
    fn visit_function(&mut self, f: &Function) {
        if let Some(t) = &f.return_type {
            self.t.results.push((f.span.lo, raw(&t.type_ann, self.unresolved)));
        }
        f.visit_children_with(self);
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        if let Some(t) = &a.return_type {
            self.t.results.push((a.span.lo, raw(&t.type_ann, self.unresolved)));
        }
        a.visit_children_with(self);
    }
}

/// The bundle's typed classes and hints ([`resolve`]).
#[derive(Default, Debug)]
pub struct Structs {
    /// The fields in order with their types (`None`: neither `f64` nor `i32`) of each class that
    /// says `implements Struct`, by where its node starts (`types::Types::structs`).
    pub structs: HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    /// The hints of bindings and results, and the fields classes declare with hints
    /// (`types::Types::hints`, `hint_results`, `fields`).
    pub hints: HashMap<BytePos, Hint>,
    pub hint_results: HashMap<BytePos, Hint>,
    pub fields: HashMap<BytePos, Vec<(String, Hint)>>,
    /// A class's instance fields declared `f64` / `i32` and not optional
    /// (`types::Types::field_types`).
    pub field_types: HashMap<BytePos, Vec<(String, NumType)>>,
    /// The typed classes (`types::Types::typed`), each with its instance fields and their number
    /// types.
    pub typed: HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    /// The number types declared with a name a module imports (`import { f64 } from "./typed"`,
    /// as the SDK's own modules write them), which `types::collect` (free names and a module's
    /// own aliases) does not see: bindings and results.
    pub numbers: HashMap<BytePos, NumType>,
    pub number_results: HashMap<BytePos, NumType>,
    /// The modules that declare a typed class or a hint that is no number's (checked as written).
    pub modules: HashSet<usize>,
}

/// A type-level declaration, by its module and its local name.
type Origin = (usize, String);

struct Resolver<'a> {
    /// What each module's specifiers resolved to (`graph::ModuleInfo::resolved`), by module id.
    resolved: Specifiers<'a>,
    ids: &'a HashMap<String, usize>,
    infos: &'a [ModuleTypes],
    inject: &'a [usize],
}

/// The modules' resolved specifiers, the graph's own or a copy (`Typing`'s).
enum Specifiers<'a> {
    Graph(&'a ModuleGraph),
    Copy(&'a [HashMap<String, String>]),
}

impl<'a> Resolver<'a> {
    fn of(graph: &'a ModuleGraph, infos: &'a [ModuleTypes], inject: &'a [usize]) -> Resolver<'a> {
        Resolver { resolved: Specifiers::Graph(graph), ids: &graph.path_to_id, infos, inject }
    }

    /// The module a specifier of module `m` names.
    fn target(&self, m: usize, spec: &str) -> Option<usize> {
        let resolved = match &self.resolved {
            Specifiers::Graph(g) => &g.modules.get(m)?.resolved,
            Specifiers::Copy(c) => c.get(m)?,
        };
        self.ids.get(resolved.get(spec)?).copied()
    }

    /// What the name `name` refers to in module `m` (`free`: a global's, the inject entries').
    fn origin(&self, m: usize, name: &str, free: bool, depth: usize) -> Option<Origin> {
        if depth > 32 {
            return None;
        }
        if free {
            return self.inject.iter().find_map(|i| self.export(*i, name, depth + 1));
        }
        let info = self.infos.get(m)?;
        if info.decls.contains_key(name) {
            return Some((m, name.to_string()));
        }
        let (spec, imported) = info.imports.get(name)?;
        self.export(self.target(m, spec)?, imported, depth + 1)
    }

    /// What module `m` exports as `name`.
    fn export(&self, m: usize, name: &str, depth: usize) -> Option<Origin> {
        if depth > 32 {
            return None;
        }
        let info = self.infos.get(m)?;
        match info.exports.get(name) {
            Some(Export::Local(l)) => self.origin(m, l, false, depth + 1),
            Some(Export::From(spec, n)) => self.export(self.target(m, spec)?, n, depth + 1),
            None => info.stars.iter().find_map(|s| self.export(self.target(m, s)?, name, depth + 1)),
        }
    }

    fn decl(&self, o: &Origin) -> Option<&Decl> {
        self.infos.get(o.0)?.decls.get(&o.1)
    }

    /// Whether `t` (written in module `m`) is the marker `name` of the vocabulary: the inject
    /// entries' declaration of it, a module's alias of it, or the free name when no inject entry
    /// has it.
    fn is(&self, m: usize, t: &Raw, name: &str, marker: Option<&Origin>, depth: usize) -> bool {
        let Raw::Ref(n, free) = t else { return false };
        if depth > 16 {
            return false;
        }
        if *free && marker.is_none() {
            return !name.is_empty() && n == name;
        }
        let Some(o) = self.origin(m, n, *free, 0) else { return false };
        if Some(&o) == marker {
            return true;
        }
        match self.decl(&o) {
            Some(Decl::Alias(a)) => self.is(o.0, &a.clone(), name, marker, depth + 1),
            _ => false,
        }
    }

    /// The class `t` (written in module `m`) names exactly: a class, or an alias of one (a union is
    /// no class), by where its node starts.
    fn class_named(&self, m: usize, t: &Raw, depth: usize) -> Option<BytePos> {
        if depth > 16 {
            return None;
        }
        let Raw::Ref(n, free) = t else { return None };
        let o = self.origin(m, n, *free, 0)?;
        match self.decl(&o)? {
            Decl::Class(pos) => Some(*pos),
            Decl::Alias(a) => self.class_named(o.0, &a.clone(), depth + 1),
            _ => None,
        }
    }

    /// The hint `t` (written in module `m`) is (see the module comment): `hinted` the classes with
    /// fields declared with hints, `typed` the typed classes, `num` the number type a type is
    /// (`f64` / `i32` through the markers).
    fn hint(&self, m: usize, t: &Raw, k: &HintKeys, depth: usize) -> Option<Hint> {
        if depth > 16 {
            return None;
        }
        match t {
            Raw::Ref(n, free) => match self.origin(m, n, *free, 0) {
                Some(o) => match self.decl(&o)? {
                    Decl::Class(pos) if k.hinted.contains(pos) || k.typed.contains(pos) => Some(Hint::Class(*pos)),
                    Decl::Alias(a) => self.hint(o.0, &a.clone(), k, depth + 1),
                    Decl::Interface(fields, _) => self.object(o.0, &fields.clone(), k, depth + 1),
                    _ => None,
                },
                // A global no inject entry declares: a typed array by its constructor's name.
                None if *free => TypedArray::of_name(n).map(Hint::Typed),
                None => None,
            },
            Raw::Array(e) => match (k.num)(m, e) {
                Some(n) => Some(Hint::Dense(n)),
                None => match self.hint(m, e, k, depth + 1) {
                    Some(Hint::Class(pos)) if k.typed.contains(&pos) => Some(Hint::ClassArray(pos)),
                    _ => Some(Hint::Array),
                },
            },
            Raw::Object(fields, _) => self.object(m, fields, k, depth + 1),
            Raw::Union(ts) => {
                // Numbers and `undefined` / `null` alone: a number. With anything else a number
                // member says nothing (`number | string`, `number | Vec3`).
                let hints: Vec<Option<Hint>> = ts.iter().map(|t| self.hint(m, t, k, depth + 1)).collect();
                let number = |h: &Option<Hint>| *h == Some(Hint::Number);
                if hints.iter().any(number) && hints.iter().zip(ts).all(|(h, t)| number(h) || matches!(t, Raw::Nil)) {
                    return Some(Hint::Number);
                }
                union_hint(hints.into_iter().flatten().filter(|h| *h != Hint::Number).collect())
            }
            Raw::Num => Some(Hint::Number),
            Raw::Tuple => Some(Hint::Array),
            Raw::Str => Some(Hint::String),
            Raw::Prim | Raw::Nil | Raw::Inter(_) | Raw::Map(_) | Raw::Other => None,
        }
    }

    /// The hint of an object type: each property's. A property declared `f64` / `i32` and not
    /// optional is a contract (`Hint::TypedNumber`); an optional one (`props` made it a union with
    /// `undefined`, as `f64 | undefined` is) a number's hint.
    fn object(&self, m: usize, fields: &[(String, Raw)], k: &HintKeys, depth: usize) -> Option<Hint> {
        let prop = |t: &Raw| match (k.num)(m, t) {
            Some(n) => Some(Hint::TypedNumber(n)),
            None => self.field_hint(m, t, k, depth),
        };
        let fields: Vec<(String, Hint)> = fields.iter().filter_map(|(n, t)| Some((n.clone(), prop(t)?))).collect();
        (!fields.is_empty()).then_some(Hint::Object(fields))
    }

    /// The hint of a class's field (or an optional property) declared `t`: `f64` / `i32` there are
    /// numbers' hints too (a class's typed fields go to the engine as types besides:
    /// `field_types`; an object type's own are `object`'s).
    fn field_hint(&self, m: usize, t: &Raw, k: &HintKeys, depth: usize) -> Option<Hint> {
        if (k.num)(m, t).is_some() { Some(Hint::Number) } else { self.hint(m, t, k, depth) }
    }
}

/// What `Resolver::hint` resolves against.
struct HintKeys<'a> {
    hinted: &'a HashSet<BytePos>,
    /// The typed classes: a class hint whatever their fields' hints.
    typed: &'a HashSet<BytePos>,
    num: &'a dyn Fn(usize, &Raw) -> Option<NumType>,
}

/// What a union predicts: its one member that is an instance (a class's, an object type's), else
/// its one member of any other hint (`Vec3Like = Vec3 | readonly [number, number, number] |
/// number[]` is a `Vec3`). The engine's rule (its `structs::union_hint`).
fn union_hint(hints: Vec<Hint>) -> Option<Hint> {
    let (inst, other): (Vec<Hint>, Vec<Hint>) = hints.into_iter().partition(|h| matches!(h, Hint::Class(_) | Hint::Object(_)));
    // An object type that says only which properties are numbers yields to a class beside it
    // (`P | { x: number; m: f64 }` is a `P`).
    let (plain, inst): (Vec<Hint>, Vec<Hint>) = inst.into_iter().partition(|h| matches!(h, Hint::Object(ps) if ps.iter().all(|(_, h)| matches!(h, Hint::Number | Hint::TypedNumber(_)))));
    let one = |mut v: Vec<Hint>| {
        v.dedup();
        (v.len() == 1).then(|| v.pop().unwrap())
    };
    if !inst.is_empty() {
        one(inst)
    } else if !plain.is_empty() {
        one(plain)
    } else {
        one(other)
    }
}

/// The typed classes and the hints of the bundle, and the classes that say `implements Struct`
/// (see the module comment): `infos` are the modules' collected types, by module id; `inject` the
/// inject entries.
pub fn resolve(graph: &ModuleGraph, infos: &[ModuleTypes], inject: &[usize], names: &vocab::Types) -> Structs {
    let r = Resolver::of(graph, infos, inject);
    let marker = |name: &str| (!name.is_empty()).then(|| inject.iter().find_map(|i| r.export(*i, name, 0))).flatten();
    let (struct_marker, f64_marker, i32_marker) = (marker(&names.struct_name), marker(&names.f64), marker(&names.i32));
    let mut out = Structs::default();
    for (m, info) in infos.iter().enumerate() {
        for c in &info.classes {
            if c.pos.is_dummy() || !c.implements.iter().any(|t| r.is(m, t, &names.struct_name, struct_marker.as_ref(), 0)) {
                continue;
            }
            let kind = |t: &Raw| {
                if r.is(m, t, &names.f64, f64_marker.as_ref(), 0) {
                    Some(NumType::F64)
                } else if r.is(m, t, &names.i32, i32_marker.as_ref(), 0) {
                    Some(NumType::I32)
                } else {
                    None
                }
            };
            out.structs.insert(c.pos, c.fields.iter().map(|(n, t)| (n.clone(), kind(t))).collect());
        }
    }
    hints(&r, infos, names, &marker, &mut out);
    out
}

/// The hints of the bundle (see the module comment): the typed classes (rounds until none is
/// added), each class's fields declared with a hint (a class is a hinted one, which a type can
/// name, once one of its fields is, or once it is a typed class: rounds until none is added), then
/// the bindings' and the results'.
fn hints(r: &Resolver, infos: &[ModuleTypes], names: &vocab::Types, marker: &dyn Fn(&str) -> Option<Origin>, out: &mut Structs) {
    let (f64_marker, i32_marker) = (marker(&names.f64), marker(&names.i32));
    let num = |m: usize, t: &Raw| {
        if r.is(m, t, &names.f64, f64_marker.as_ref(), 0) {
            Some(NumType::F64)
        } else if r.is(m, t, &names.i32, i32_marker.as_ref(), 0) {
            Some(NumType::I32)
        } else {
            None
        }
    };
    // A class's fields declared `f64` / `i32` (not optional) are types, as they are in a
    // TypeScript source the engine compiles: its module is checked (a typed field without an
    // initialiser is an error there), and the tree keeps each one's contract where it defines the
    // field with an initialiser. Such a class is a typed class; so is one with a field (not
    // optional) declared `f64[]` / `i32[]` or with another typed class: rounds until none is added.
    let mut typed_set: HashSet<BytePos> = HashSet::new();
    loop {
        let mut added = Vec::new();
        for (m, info) in infos.iter().enumerate() {
            for c in info.classes.iter().filter(|c| !c.pos.is_dummy() && !typed_set.contains(&c.pos)) {
                let typed_field = |t: &Raw| match t {
                    Raw::Array(e) => num(m, e).is_some(),
                    t => num(m, t).is_some() || r.class_named(m, t, 0).is_some_and(|p| typed_set.contains(&p)),
                };
                if c.fields.iter().any(|(n, t)| !c.optional.contains(n) && typed_field(t)) {
                    added.push(c.pos);
                }
            }
        }
        if added.is_empty() {
            break;
        }
        typed_set.extend(added);
    }
    for (m, info) in infos.iter().enumerate() {
        for c in info.classes.iter().filter(|c| typed_set.contains(&c.pos)) {
            let kind = |n: &String, t: &Raw| if c.optional.contains(n) { None } else { num(m, t) };
            out.typed.insert(c.pos, c.fields.iter().map(|(n, t)| (n.clone(), kind(n, t))).collect());
            let numbers: Vec<(String, NumType)> = c.fields.iter().filter_map(|(n, t)| Some((n.clone(), kind(n, t)?))).collect();
            if !numbers.is_empty() {
                out.field_types.insert(c.pos, numbers);
            }
            out.modules.insert(m);
        }
    }
    let mut hinted_set: HashSet<BytePos> = HashSet::new();
    let mut fields: HashMap<BytePos, (usize, Vec<(String, Hint)>)> = HashMap::new();
    for _ in 0..8 {
        let keys = HintKeys { hinted: &hinted_set, typed: &typed_set, num: &num };
        fields.clear();
        for (m, info) in infos.iter().enumerate() {
            for c in info.classes.iter().filter(|c| !c.pos.is_dummy()) {
                let hinted: Vec<(String, Hint)> = c.fields.iter().filter_map(|(n, t)| Some((n.clone(), r.field_hint(m, t, &keys, 0)?))).collect();
                if !hinted.is_empty() {
                    fields.insert(c.pos, (m, hinted));
                }
            }
        }
        let now: HashSet<BytePos> = fields.keys().copied().collect();
        if now == hinted_set {
            break;
        }
        hinted_set = now;
    }
    let keys = HintKeys { hinted: &hinted_set, typed: &typed_set, num: &num };
    // (A module that declares only numbers is not one the check reads: `Types::declared`.)
    let by_class: HashMap<BytePos, Vec<(String, Hint)>> = fields.iter().map(|(pos, (_, f))| (*pos, f.clone())).collect();
    for (pos, (m, f)) in fields {
        if f.iter().any(|(_, h)| !h.numbers_only(&by_class, 0)) {
            out.modules.insert(m);
        }
        out.fields.insert(pos, f);
    }
    for (m, info) in infos.iter().enumerate() {
        // A number type through an imported name (`types::collect` has the others).
        for (at, t) in &info.bindings {
            if let (Raw::Ref(_, false), Some(n)) = (t, num(m, t)) {
                out.numbers.insert(*at, n);
                out.modules.insert(m);
            }
        }
        for (at, t) in &info.results {
            if let (Raw::Ref(_, false), Some(n)) = (t, num(m, t)) {
                out.number_results.insert(*at, n);
                out.modules.insert(m);
            }
        }
        for (at, t) in &info.bindings {
            match r.hint(m, t, &keys, 0) {
                None => {}
                Some(h) => {
                    if !h.numbers_only(&by_class, 0) {
                        out.modules.insert(m);
                    }
                    out.hints.insert(*at, h);
                }
            }
        }
        for (at, t) in &info.results {
            match r.hint(m, t, &keys, 0) {
                None => {}
                Some(h) => {
                    if !h.numbers_only(&by_class, 0) {
                        out.modules.insert(m);
                    }
                    out.hint_results.insert(*at, h);
                }
            }
        }
    }
}

/// What chisel's own inliner (`inline.rs`) reads of the declarations, beside what the engine is
/// handed: the class a binding, a function's result, a class's field or an array's elements is
/// declared as EXACTLY (a class of any kind, by where its node starts; a union is no class: a
/// `Vec3Like` may be a tuple), the bindings and results declared a number (`number`, `f64`, `i32`),
/// and the bindings declared with a type that is never a number (a class, an interface, an object
/// type, an array, a tuple, a typed array, a union of those: their `typeof` is not "number").
/// TypeScript's declarations are trusted, as the engine's hints trust them, never checked: a
/// program that goes around them (`as any`) goes around them here too.
#[derive(Default, Debug, Clone)]
pub struct Declared {
    /// A binding (by where its name starts) → the class (by where its node starts).
    pub bindings: HashMap<BytePos, BytePos>,
    /// A function's result (by where its node starts) → the class.
    pub results: HashMap<BytePos, BytePos>,
    /// A binding declared `C[]` → the class of its elements.
    pub elements: HashMap<BytePos, BytePos>,
    /// A class → its fields declared with a class, by name.
    pub fields: HashMap<BytePos, HashMap<String, BytePos>>,
    /// A class → its fields declared a number (`number`, `f64`, `i32`).
    pub number_fields: HashMap<BytePos, HashSet<String>>,
    pub numbers: HashSet<BytePos>,
    pub number_results: HashSet<BytePos>,
    pub objects: HashSet<BytePos>,
    /// What the owned values (`values.rs`) read of a class's fields beside their classes: the fields
    /// declared optional, those declared with the SDK's `Shared<T>` (a reference by the author's
    /// word: its class is in `fields` all the same), and those with no annotation.
    pub optional_fields: HashMap<BytePos, HashSet<String>>,
    pub shared_fields: HashMap<BytePos, HashSet<String>>,
    pub unannotated_fields: HashMap<BytePos, HashSet<String>>,
    /// The classes whose constructor's first parameter is declared with a type that names the class
    /// itself (`constructor(x: number | Vec3Like = 0, …)`): `new C(v)` takes an instance or what is
    /// like one.
    pub like_ctor: HashSet<BytePos>,
    /// Locals a pass made, by their identity (no place: a made binding has none, and a place a
    /// table keys on would be another declaration's), → the class their value is an instance of
    /// (`aspects.rs`: a loop's element). Read by the owned values (`values.rs`) alone; never handed
    /// to a back end.
    pub instances: HashMap<(swc_core::atoms::Atom, SyntaxContext), BytePos>,
}

impl Resolver<'_> {
    /// The class `t` (written in module `m`) is exactly: a class's name, or an alias of one.
    fn exact(&self, m: usize, t: &Raw, depth: usize) -> Option<BytePos> {
        let Raw::Ref(n, free) = t else { return None };
        if depth > 16 {
            return None;
        }
        let o = self.origin(m, n, *free, 0)?;
        match self.decl(&o)? {
            Decl::Class(pos) => Some(*pos),
            Decl::Alias(a) => self.exact(o.0, &a.clone(), depth + 1),
            _ => None,
        }
    }

    /// Whether `t` (written in module `m`) names the class at `class`: the class, an alias of it, a
    /// union that has it as a member.
    fn names_class(&self, m: usize, t: &Raw, class: BytePos, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match t {
            Raw::Ref(n, free) => match self.origin(m, n, *free, 0).and_then(|o| Some((o.0, self.decl(&o)?.clone()))) {
                Some((_, Decl::Class(pos))) => pos == class,
                Some((om, Decl::Alias(a))) => self.names_class(om, &a, class, depth + 1),
                _ => false,
            },
            Raw::Union(ts) => ts.iter().any(|t| self.names_class(m, t, class, depth + 1)),
            _ => false,
        }
    }

    /// Whether `t` (written in module `m`) is never a number: an object type of any kind, or a
    /// union of them.
    fn never_number(&self, m: usize, t: &Raw, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match t {
            Raw::Array(_) | Raw::Tuple | Raw::Object(..) | Raw::Map(true) => true,
            Raw::Union(ts) => !ts.is_empty() && ts.iter().all(|t| self.never_number(m, t, depth + 1)),
            Raw::Ref(n, free) => match self.origin(m, n, *free, 0) {
                Some(o) => match self.decl(&o) {
                    Some(Decl::Class(_)) | Some(Decl::Interface(..)) => true,
                    Some(Decl::Alias(a)) => self.never_number(o.0, &a.clone(), depth + 1),
                    _ => false,
                },
                None => *free && TypedArray::of_name(n).is_some(),
            },
            Raw::Num | Raw::Prim | Raw::Str | Raw::Nil | Raw::Inter(_) | Raw::Map(false) | Raw::Other => false,
        }
    }
}

/// The declarations the inliner reads ([`Declared`]), resolved across the modules as [`resolve`]
/// resolves the struct classes.
pub fn declared(graph: &ModuleGraph, infos: &[ModuleTypes], inject: &[usize], names: &vocab::Types) -> Declared {
    let r = Resolver::of(graph, infos, inject);
    let marker = |name: &str| (!name.is_empty()).then(|| inject.iter().find_map(|i| r.export(*i, name, 0))).flatten();
    let (f64_marker, i32_marker) = (marker(&names.f64), marker(&names.i32));
    let shared_marker = marker(&names.shared);
    let num = |m: usize, t: &Raw| matches!(t, Raw::Num) || r.is(m, t, &names.f64, f64_marker.as_ref(), 0) || r.is(m, t, &names.i32, i32_marker.as_ref(), 0);
    let mut out = Declared::default();
    for (m, info) in infos.iter().enumerate() {
        for c in info.classes.iter().filter(|c| !c.pos.is_dummy()) {
            let mut fields: HashMap<String, BytePos> = c.fields.iter().filter_map(|(n, t)| Some((n.clone(), r.exact(m, t, 0)?))).collect();
            // `Shared<T>`: a field that holds a `T` the author shares (a reference, `values.rs`).
            let mut shared = HashSet::new();
            for (n, base, inner) in &c.shared {
                if r.is(m, base, &names.shared, shared_marker.as_ref(), 0) {
                    shared.insert(n.clone());
                    if let Some(k) = r.exact(m, inner, 0) {
                        fields.insert(n.clone(), k);
                    }
                }
            }
            if !fields.is_empty() {
                out.fields.insert(c.pos, fields);
            }
            let numbers: HashSet<String> = c.fields.iter().filter(|(_, t)| num(m, t)).map(|(n, _)| n.clone()).collect();
            if !numbers.is_empty() {
                out.number_fields.insert(c.pos, numbers);
            }
            if !c.optional.is_empty() {
                out.optional_fields.insert(c.pos, c.optional.clone());
            }
            if !c.unannotated.is_empty() {
                out.unannotated_fields.insert(c.pos, c.unannotated.clone());
            }
            if !shared.is_empty() {
                out.shared_fields.insert(c.pos, shared);
            }
            if let Some(first) = c.ctor_first {
                if info.bindings.iter().any(|(at, t)| *at == first && r.names_class(m, t, c.pos, 0)) {
                    out.like_ctor.insert(c.pos);
                }
            }
        }
        for (at, t) in &info.bindings {
            if info.optional.contains(at) {
                continue;
            }
            if let Some(c) = r.exact(m, t, 0) {
                out.bindings.insert(*at, c);
            }
            if let Raw::Array(e) = t {
                if let Some(c) = r.exact(m, e, 0) {
                    out.elements.insert(*at, c);
                }
            }
            if num(m, t) {
                out.numbers.insert(*at);
            } else if r.never_number(m, t, 0) {
                out.objects.insert(*at);
            }
        }
        for (at, t) in &info.results {
            if let Some(c) = r.exact(m, t, 0) {
                out.results.insert(*at, c);
            }
            if num(m, t) {
                out.number_results.insert(*at);
            }
        }
    }
    out
}

/// How many of the hints of `types` (`Types::hints`, `hint_results`, `fields`, `field_types`) have
/// their node in `module` (in the minified tree), for a back end's report.
pub fn hints_present(module: &Module, types: &crate::types::Types) -> usize {
    struct Present<'a>(&'a crate::types::Types, HashSet<BytePos>);
    impl Visit for Present<'_> {
        fn visit_class(&mut self, c: &Class) {
            if self.0.fields.contains_key(&c.span.lo) || self.0.field_types.contains_key(&c.span.lo) {
                self.1.insert(c.span.lo);
            }
            c.visit_children_with(self);
        }
        fn visit_binding_ident(&mut self, b: &BindingIdent) {
            if self.0.hints.contains_key(&b.id.span.lo) {
                self.1.insert(b.id.span.lo);
            }
        }
        fn visit_function(&mut self, f: &Function) {
            if self.0.hint_results.contains_key(&f.span.lo) {
                self.1.insert(f.span.lo);
            }
            f.visit_children_with(self);
        }
        fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
            if self.0.hint_results.contains_key(&a.span.lo) {
                self.1.insert(a.span.lo);
            }
            a.visit_children_with(self);
        }
    }
    let mut p = Present(types, HashSet::new());
    module.visit_with(&mut p);
    p.1.len()
}

// ---- the declared types, for the owned values ------------------------------------------------------

/// The declared types of the bindings, the functions' results and the classes' fields, as the
/// owned values' sites read them (`values.rs`) and chisel's inference reads them (`infer.rs`):
/// what a receiver declared with an interface, an object type or a union may be, and what its
/// property is declared. It owns what it resolves with (the modules' paths and types), so the
/// pass may hold it while it changes the modules.
#[derive(Default)]
pub struct Typing {
    resolved: Vec<HashMap<String, String>>,
    ids: HashMap<String, usize>,
    inject: Vec<usize>,
    infos: Vec<ModuleTypes>,
    bindings: HashMap<BytePos, (usize, usize)>,
    results: HashMap<BytePos, (usize, usize)>,
    fields: HashMap<BytePos, (usize, usize)>,
    /// The module of each function (`context.rs`).
    functions: HashMap<BytePos, usize>,
    /// The parameters a callback's signature types, by where each name starts (`infer::contexts`).
    pub contexts: HashMap<BytePos, Ty>,
    /// The inject entries' `f64` / `i32` (what a number type is, `hint`).
    f64_marker: Option<Origin>,
    i32_marker: Option<Origin>,
    names: vocab::Types,
}

/// A declared type, in the module that writes it.
#[derive(Clone, Debug)]
pub struct Ty(usize, Raw);

impl Ty {
    /// A text that two types written alike in one module share (`infer.rs` interns them by it).
    pub fn key(&self) -> String {
        format!("{}:{:?}", self.0, self.1)
    }
}

/// What a declared type is, finer than [`Members`] (`infer.rs`): the classes, object types,
/// arrays and typed arrays it names, and its other members by kind.
#[derive(Default, Debug)]
pub struct View {
    pub any: bool,
    pub classes: Vec<BytePos>,
    pub objects: Vec<Ty>,
    pub arrays: Vec<Ty>,
    pub typed: Vec<TypedArray>,
    /// `number` (`f64`, `i32`: aliases of it).
    pub num: bool,
    pub str: bool,
    /// `undefined` / `null`.
    pub nil: bool,
    /// Anything else no object of a class is: a boolean, a literal type, a function type, a tuple.
    pub other: bool,
    /// A map by its keys (`Record<K, V>`, an index signature): an object no class's instance is.
    pub map: bool,
}

/// What a declared type may be: anything (`any`, `unknown`, a generic, a name not resolved), the
/// classes it names, the object types and interfaces (their properties), the arrays (their
/// elements), or values no object of a class is (numbers, strings, a typed array).
#[derive(Default, Debug)]
pub struct Members {
    pub any: bool,
    pub classes: Vec<BytePos>,
    pub objects: Vec<Ty>,
    pub arrays: Vec<Ty>,
    pub prims: bool,
}

impl Typing {
    /// The table of `graph` (its `type_info`, which it takes); `names` the vocabulary's.
    pub fn take(graph: &mut ModuleGraph, inject: &[usize], names: &vocab::Types) -> Typing {
        let infos = std::mem::take(&mut graph.type_info);
        let mut t = Typing {
            resolved: graph.modules.iter().map(|m| m.resolved.clone()).collect(),
            ids: graph.path_to_id.clone(),
            inject: inject.to_vec(),
            infos,
            bindings: HashMap::new(),
            results: HashMap::new(),
            fields: HashMap::new(),
            functions: HashMap::new(),
            contexts: HashMap::new(),
            f64_marker: None,
            i32_marker: None,
            names: names.clone(),
        };
        for (m, info) in t.infos.iter().enumerate() {
            for (i, (at, _)) in info.bindings.iter().enumerate() {
                t.bindings.insert(*at, (m, i));
            }
            for (i, (at, _)) in info.results.iter().enumerate() {
                t.results.insert(*at, (m, i));
            }
            for (i, c) in info.classes.iter().enumerate() {
                t.fields.insert(c.pos, (m, i));
            }
            t.functions.extend(info.contexts.functions().map(|at| (at, m)));
        }
        let marker = |name: &str| (!name.is_empty()).then(|| t.with(|r| t.inject.iter().find_map(|i| r.export(*i, name, 0)))).flatten();
        (t.f64_marker, t.i32_marker) = (marker(&names.f64), marker(&names.i32));
        t
    }

    fn with<R>(&self, f: impl FnOnce(&Resolver) -> R) -> R {
        let r = Resolver { resolved: Specifiers::Copy(&self.resolved), ids: &self.ids, infos: &self.infos, inject: &self.inject };
        f(&r)
    }

    /// The places of the declared bindings (by where their names start) and functions' results (by
    /// where their nodes start).
    pub fn declared_bindings(&self) -> impl Iterator<Item = BytePos> + '_ {
        self.bindings.keys().copied()
    }

    pub fn declared_results(&self) -> impl Iterator<Item = BytePos> + '_ {
        self.results.keys().copied()
    }

    /// The instance fields of the class at `class` with a plain name, in order: each one's declared
    /// type (`None`: no annotation) and whether it is optional.
    pub fn class_fields(&self, class: BytePos) -> Option<Vec<(String, Option<Ty>, bool)>> {
        let (m, i) = *self.fields.get(&class)?;
        let c = &self.infos[m].classes[i];
        Some(c.fields.iter().map(|(n, t)| (n.clone(), (!c.unannotated.contains(n)).then(|| Ty(m, t.clone())), c.optional.contains(n))).collect())
    }

    /// What `t` is (see [`View`]).
    pub fn view(&self, t: &Ty) -> View {
        let mut out = View::default();
        self.with(|r| collect_view(r, t.0, &t.1, &mut out, 0));
        out
    }

    /// The hint `t` gives as an annotation would (`resolve`'s rules): of a binding or a result, or
    /// (`field`) of a property or a class's field, where `f64` / `i32` are numbers' hints too.
    /// `hinted` are the classes with hinted fields, `typed` the typed classes.
    pub fn hint(&self, t: &Ty, hinted: &HashSet<BytePos>, typed: &HashSet<BytePos>, field: bool) -> Option<Hint> {
        self.with(|r| {
            let num = |m: usize, t: &Raw| {
                if r.is(m, t, &self.names.f64, self.f64_marker.as_ref(), 0) {
                    Some(NumType::F64)
                } else if r.is(m, t, &self.names.i32, self.i32_marker.as_ref(), 0) {
                    Some(NumType::I32)
                } else {
                    None
                }
            };
            let keys = HintKeys { hinted, typed, num: &num };
            if field { r.field_hint(t.0, &t.1, &keys, 0) } else { r.hint(t.0, &t.1, &keys, 0) }
        })
    }

    /// The type a binding is declared with (by where its name starts).
    pub fn binding(&self, at: BytePos) -> Option<Ty> {
        let (m, i) = *self.bindings.get(&at)?;
        Some(Ty(m, self.infos[m].bindings[i].1.clone()))
    }

    /// The type a function's result is declared with (by where its node starts).
    pub fn result(&self, at: BytePos) -> Option<Ty> {
        let (m, i) = *self.results.get(&at)?;
        Some(Ty(m, self.infos[m].results[i].1.clone()))
    }

    /// The type the field `name` of the class at `class` is declared with.
    pub fn field(&self, class: BytePos, name: &str) -> Option<Ty> {
        let (m, i) = *self.fields.get(&class)?;
        let c = &self.infos[m].classes[i];
        if let Some((_, _, inner)) = c.shared.iter().find(|(n, _, _)| n == name) {
            return Some(Ty(m, inner.clone()));
        }
        c.fields.iter().find(|(n, _)| n == name).map(|(_, t)| Ty(m, t.clone()))
    }

    /// A member's declared type `t`, declared by the last class of `chain`, as it is on an instance
    /// of the first (`chain[i]` extends `chain[i + 1]`): a type parameter of the declaring class is
    /// the argument the subclass's `extends` clause gives it, the parameter's default where the
    /// clause gives none, through each level where the argument is in turn a parameter of the
    /// subclass (`System<K, S = Scene> extends Aspect<K, S>`). A parameter no class of the chain
    /// gives (the first class's own) is what it was: a type that may be anything.
    pub fn instantiate(&self, chain: &[BytePos], t: Ty) -> Ty {
        let info = |c: &BytePos| self.fields.get(c).map(|(m, i)| (*m, &self.infos[*m].classes[*i]));
        let mut at = t.clone();
        for k in (0..chain.len()).rev() {
            let Raw::Ref(name, false) = &at.1 else { return at };
            let Some((m, class)) = info(&chain[k]) else { return t };
            // A name of the declaring class's module that is one of its parameters.
            let Some(pi) = class.params.iter().position(|(n, _)| n == name).filter(|_| at.0 == m) else { return at };
            if k == 0 {
                return t;
            }
            let Some((cm, child)) = info(&chain[k - 1]) else { return t };
            at = match (child.super_args.get(pi), &class.params[pi].1) {
                (Some(arg), _) => Ty(cm, arg.clone()),
                // The default, unless it names another parameter of its class.
                (None, Some(d)) if !matches!(d, Raw::Ref(n, false) if class.params.iter().any(|(p, _)| p == n)) => return Ty(m, d.clone()),
                _ => return t,
            };
        }
        at
    }

    /// What `t` may be (see [`Members`]).
    pub fn members(&self, t: &Ty) -> Members {
        let mut out = Members::default();
        self.with(|r| collect_members(r, t.0, &t.1, &mut out, 0));
        out
    }

    /// The type the property `name` of an object member of [`Members`] is declared with; `None`
    /// where it declares none.
    pub fn prop(&self, t: &Ty, name: &str) -> Option<Ty> {
        match &t.1 {
            Raw::Object(props, _) => props.iter().find(|(n, _)| n == name).map(|(_, r)| Ty(t.0, r.clone())),
            Raw::Inter(parts) => parts.iter().find_map(|p| {
                let m = self.members(&Ty(t.0, p.clone()));
                m.objects.iter().find_map(|o| self.prop(o, name))
            }),
            _ => None,
        }
    }

    /// The declared result of the method `name` of an object member of [`Members`] (a method
    /// signature, a property of a function type); `None` where it declares none.
    pub fn method(&self, t: &Ty, name: &str) -> Option<Ty> {
        match &t.1 {
            Raw::Object(_, methods) => methods.iter().find(|(n, _)| n == name).map(|(_, r)| Ty(t.0, r.clone())),
            Raw::Inter(parts) => parts.iter().find_map(|p| {
                let m = self.members(&Ty(t.0, p.clone()));
                m.objects.iter().find_map(|o| self.method(o, name))
            }),
            _ => None,
        }
    }

    /// The properties an object member of [`Members`] requires (an object of it has each); `None`
    /// where that is not known.
    pub fn required(&self, t: &Ty) -> Option<Vec<String>> {
        let optional = |r: &Raw| matches!(r, Raw::Union(ts) if ts.iter().any(|t| matches!(t, Raw::Prim | Raw::Str | Raw::Nil)));
        match &t.1 {
            Raw::Object(props, _) => Some(props.iter().filter(|(_, r)| !optional(r)).map(|(n, _)| n.clone()).collect()),
            Raw::Inter(parts) => {
                let mut out = Vec::new();
                for p in parts {
                    let m = self.members(&Ty(t.0, p.clone()));
                    if m.any {
                        return None;
                    }
                    for o in &m.objects {
                        out.extend(self.required(o)?);
                    }
                }
                Some(out)
            }
            _ => None,
        }
    }

    /// The elements' type of an array type (one, and nothing else).
    pub fn element(&self, t: &Ty) -> Option<Ty> {
        let m = self.members(t);
        if m.any || !m.classes.is_empty() || !m.objects.is_empty() || m.arrays.len() != 1 {
            return None;
        }
        m.arrays.into_iter().next()
    }
}

fn collect_view(r: &Resolver, m: usize, t: &Raw, out: &mut View, depth: usize) {
    if depth > 12 {
        out.any = true;
        return;
    }
    match t {
        Raw::Ref(n, free) => match r.origin(m, n, *free, 0) {
            Some(o) => match r.decl(&o).cloned() {
                Some(Decl::Class(pos)) => out.classes.push(pos),
                Some(Decl::Alias(a)) => collect_view(r, o.0, &a, out, depth + 1),
                Some(Decl::Interface(props, methods)) => out.objects.push(Ty(o.0, Raw::Object(props, methods))),
                _ => out.any = true,
            },
            None if *free => match TypedArray::of_name(n) {
                Some(k) => out.typed.push(k),
                None => out.any = true,
            },
            None => out.any = true,
        },
        Raw::Union(ts) => ts.iter().for_each(|t| collect_view(r, m, t, out, depth + 1)),
        Raw::Inter(_) | Raw::Object(..) => out.objects.push(Ty(m, t.clone())),
        Raw::Array(e) => out.arrays.push(Ty(m, (**e).clone())),
        Raw::Num => out.num = true,
        Raw::Str => out.str = true,
        Raw::Nil => out.nil = true,
        Raw::Prim | Raw::Tuple => out.other = true,
        Raw::Map(_) => out.map = true,
        Raw::Other => out.any = true,
    }
}

fn collect_members(r: &Resolver, m: usize, t: &Raw, out: &mut Members, depth: usize) {
    if depth > 12 {
        out.any = true;
        return;
    }
    match t {
        Raw::Ref(n, free) => match r.origin(m, n, *free, 0) {
            Some(o) => match r.decl(&o).cloned() {
                Some(Decl::Class(pos)) => out.classes.push(pos),
                Some(Decl::Alias(a)) => collect_members(r, o.0, &a, out, depth + 1),
                Some(Decl::Interface(props, methods)) => out.objects.push(Ty(o.0, Raw::Object(props, methods))),
                _ => out.any = true,
            },
            None if *free && TypedArray::of_name(n).is_some() => out.prims = true,
            None => out.any = true,
        },
        Raw::Union(ts) => ts.iter().for_each(|t| collect_members(r, m, t, out, depth + 1)),
        Raw::Inter(_) => out.objects.push(Ty(m, t.clone())),
        Raw::Object(..) => out.objects.push(Ty(m, t.clone())),
        Raw::Array(e) => out.arrays.push(Ty(m, (**e).clone())),
        Raw::Num | Raw::Prim | Raw::Str | Raw::Nil | Raw::Tuple => out.prims = true,
        // An index signature is an object type that declares no property; `Record<K, V>` anything.
        Raw::Map(true) => out.objects.push(Ty(m, Raw::Object(Vec::new(), Vec::new()))),
        Raw::Map(false) | Raw::Other => out.any = true,
    }
}
