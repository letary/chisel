//! Struct classes, for a back end that compiles them (the tsundere engine: its ARCHITECTURE.md,
//! "Struct classes"). A class that implements the SDK's `Struct` (an empty interface, a global type
//! like `f64`: the vocabulary's `types.struct`) and declares its fields `f64` / `i32` gets one shape
//! for life in the engine, its fields read and written as unchecked numbers where the program says
//! a value is probably one. TypeScript sees an ordinary class: the text of the bundle is the same.
//!
//! - **Collected before stripping** ([`collect`]), as the number types are (`types.rs`), from each
//!   module right after the resolver: its classes (where each one's node starts, what it
//!   implements, its fields' types), its type aliases, its imports and exports of every kind (a
//!   type-only one too), and the types its bindings and its functions' results are annotated with.
//! - **Resolved across the modules** ([`resolve`]) once the graph is built: a type's name is what
//!   it refers to, through imports, re-exports and the inject entries for a global (free) name. A
//!   class is a struct's when what it implements is the inject entries' `Struct` (or the free name
//!   with no inject entry to find it in); a field's type is `f64` / `i32` when it is the inject
//!   entries' (or a module's alias of one). A binding or a result is **predicted** a struct when its
//!   type is the struct class, or an alias of a union that has it as its one struct member
//!   (`Vec3Like = Vec3 | readonly [number, number, number] | number[]`), followed through the
//!   modules that declare them. Each is kept by where its node starts, as the number types are; a
//!   prediction names its class by where the class's node starts.
//! - **Checked as written**: the modules that declare a struct class or a prediction are checked
//!   with the others (`types::checks`): the engine's rules (every field `f64` or `i32`, no
//!   `extends`, and where the module shows them, no class extending one, no `delete` of a field,
//!   no assignment to its prototype's members) are errors of the build at their place.
//! - **The other hints** (`types::Hint`), resolved the same way: a binding or a result declared
//!   `f64[]` / `i32[]` (`Array<f64>`, an alias of one: a dense array, which the engine makes the
//!   arrays stored into a variable so declared), `Vec3[]` (an array of struct instances), a typed
//!   array by its global name (`Float32Array`), an ordinary class whose fields are declared with
//!   hints (its fields' hints go in `Types::fields`, as a struct class's own do), an object literal
//!   type or an interface with such properties. A union predicts its one member that is an
//!   instance, else its one other hinted member.

use std::collections::{HashMap, HashSet};

use swc_core::common::{BytePos, SyntaxContext};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitWith};

use crate::graph::ModuleGraph;
use crate::types::{Hint, NumType, TypedArray};
use crate::vocab;

/// A type as an annotation writes it, for what it may refer to: a name (free: a global), a union
/// of types, or anything else.
#[derive(Clone, Debug)]
enum Raw {
    Ref(String, bool),
    Union(Vec<Raw>),
    /// `T[]`, `readonly T[]`, `Array<T>`, `ReadonlyArray<T>`.
    Array(Box<Raw>),
    /// An object literal type's properties.
    Object(Vec<(String, Raw)>),
    /// `number` (TypeScript's keyword: no hint for the engine, a number to chisel's inliner).
    Num,
    /// A tuple type (`readonly [number, number, number]`): an array, never a number.
    Tuple,
    Other,
}

/// A type-level declaration of a module, by its local name.
#[derive(Clone, Debug)]
enum Decl {
    /// A class declaration: where its node starts.
    Class(BytePos),
    Alias(Raw),
    /// An interface without type parameters or `extends`: its properties.
    Interface(Vec<(String, Raw)>),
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
}

fn raw(t: &TsType, unresolved: SyntaxContext) -> Raw {
    match t {
        TsType::TsTypeRef(r) if r.type_params.is_none() => match &r.type_name {
            TsEntityName::Ident(id) => Raw::Ref(id.sym.to_string(), id.ctxt == unresolved),
            _ => Raw::Other,
        },
        // The global `Array<T>` (a free name).
        TsType::TsTypeRef(r) => match (&r.type_name, r.type_params.as_deref().map(|p| &p.params[..])) {
            (TsEntityName::Ident(id), Some([e])) if id.ctxt == unresolved && matches!(id.sym.as_str(), "Array" | "ReadonlyArray") => Raw::Array(Box::new(raw(e, unresolved))),
            _ => Raw::Other,
        },
        TsType::TsArrayType(a) => Raw::Array(Box::new(raw(&a.elem_type, unresolved))),
        TsType::TsTypeOperator(o) if o.op == TsTypeOperatorOp::ReadOnly => raw(&o.type_ann, unresolved),
        TsType::TsTypeLit(l) => Raw::Object(props(&l.members, unresolved)),
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(u)) => Raw::Union(u.types.iter().map(|t| raw(t, unresolved)).collect()),
        TsType::TsParenthesizedType(p) => raw(&p.type_ann, unresolved),
        TsType::TsKeywordType(k) if k.kind == TsKeywordTypeKind::TsNumberKeyword => Raw::Num,
        TsType::TsTupleType(_) => Raw::Tuple,
        _ => Raw::Other,
    }
}

/// The properties with a plain name and a type of an object literal type or an interface.
fn props(members: &[TsTypeElement], unresolved: SyntaxContext) -> Vec<(String, Raw)> {
    members
        .iter()
        .filter_map(|m| match m {
            TsTypeElement::TsPropertySignature(p) => match (&*p.key, &p.type_ann) {
                (Expr::Ident(id), Some(t)) => Some((id.sym.to_string(), raw(&t.type_ann, unresolved))),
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
            swc_core::ecma::ast::Decl::TsTypeAlias(a) if a.type_params.is_none() => Some((a.id.sym.to_string(), Decl::Alias(raw(&a.type_ann, unresolved)))),
            swc_core::ecma::ast::Decl::TsTypeAlias(a) => Some((a.id.sym.to_string(), Decl::Other)),
            swc_core::ecma::ast::Decl::TsInterface(i) if i.type_params.is_none() && i.extends.is_empty() => {
                Some((i.id.sym.to_string(), Decl::Interface(props(&i.body.body, unresolved))))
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
        let fields = c
            .body
            .iter()
            .filter_map(|m| match m {
                ClassMember::ClassProp(p) if !p.is_static && !p.declare && !p.is_abstract => {
                    let PropName::Ident(name) = &p.key else { return None };
                    let t = p.type_ann.as_ref().map_or(Raw::Other, |t| raw(&t.type_ann, self.unresolved));
                    Some((name.sym.to_string(), t))
                }
                _ => None,
            })
            .collect();
        self.t.classes.push(ClassInfo { pos: c.span.lo, implements, fields });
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

/// The bundle's struct classes and predictions ([`resolve`]).
#[derive(Default, Debug)]
pub struct Structs {
    /// Each struct class's fields in order with their types (`None`: neither `f64` nor `i32`), by
    /// where its node starts.
    pub structs: HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    /// The predicted bindings (by where their names start) and functions' results (by where their
    /// nodes start), each the struct class by where its node starts.
    pub predicted: HashMap<BytePos, BytePos>,
    pub predicted_results: HashMap<BytePos, BytePos>,
    /// The other hints of bindings and results, and the fields classes declare with hints
    /// (`types::Types::hints`, `hint_results`, `fields`).
    pub hints: HashMap<BytePos, Hint>,
    pub hint_results: HashMap<BytePos, Hint>,
    pub fields: HashMap<BytePos, Vec<(String, Hint)>>,
    /// The number types declared with a name a module imports (`import { f64 } from "./typed"`,
    /// as the SDK's own modules write them), which `types::collect` (free names and a module's
    /// own aliases) does not see: bindings and results.
    pub numbers: HashMap<BytePos, NumType>,
    pub number_results: HashMap<BytePos, NumType>,
    /// The modules that declare a struct class or a prediction (checked as written).
    pub modules: HashSet<usize>,
}

/// A type-level declaration, by its module and its local name.
type Origin = (usize, String);

struct Resolver<'a> {
    graph: &'a ModuleGraph,
    infos: &'a [ModuleTypes],
    inject: &'a [usize],
    exists: &'a dyn Fn(&str) -> bool,
}

impl Resolver<'_> {
    /// The module a specifier of module `m` names.
    fn target(&self, m: usize, spec: &str) -> Option<usize> {
        let path = crate::resolve::resolve(self.exists, &self.graph.modules[m].path, spec).ok()?;
        self.graph.path_to_id.get(&path).copied()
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

    /// The struct classes `t` (written in module `m`) names: a class, an alias, a union's members.
    fn structs_of(&self, m: usize, t: &Raw, structs: &HashMap<BytePos, Vec<(String, Option<NumType>)>>, out: &mut HashSet<BytePos>, depth: usize) {
        if depth > 16 {
            return;
        }
        match t {
            Raw::Ref(n, free) => {
                let Some(o) = self.origin(m, n, *free, 0) else { return };
                match self.decl(&o) {
                    Some(Decl::Class(pos)) if structs.contains_key(pos) => _ = out.insert(*pos),
                    Some(Decl::Alias(a)) => self.structs_of(o.0, &a.clone(), structs, out, depth + 1),
                    _ => {}
                }
            }
            Raw::Union(ts) => ts.iter().for_each(|t| self.structs_of(m, t, structs, out, depth + 1)),
            Raw::Array(_) | Raw::Object(_) | Raw::Num | Raw::Tuple | Raw::Other => {}
        }
    }

    /// The hint `t` (written in module `m`) is (see the module comment): `structs` the struct
    /// classes, `hinted` the other classes with fields declared with hints, `num` the number
    /// type a type is (`f64` / `i32` through the markers).
    fn hint(&self, m: usize, t: &Raw, k: &HintKeys, depth: usize) -> Option<Hint> {
        if depth > 16 {
            return None;
        }
        match t {
            Raw::Ref(n, free) => match self.origin(m, n, *free, 0) {
                Some(o) => match self.decl(&o)? {
                    Decl::Class(pos) if k.structs.contains_key(pos) => Some(Hint::Struct(*pos)),
                    Decl::Class(pos) if k.hinted.contains(pos) => Some(Hint::Class(*pos)),
                    Decl::Alias(a) => self.hint(o.0, &a.clone(), k, depth + 1),
                    Decl::Interface(fields) => self.object(o.0, &fields.clone(), k, depth + 1),
                    _ => None,
                },
                // A global no inject entry declares: a typed array by its constructor's name.
                None if *free => TypedArray::of_name(n).map(Hint::Typed),
                None => None,
            },
            Raw::Array(e) => match (k.num)(m, e) {
                Some(n) => Some(Hint::Dense(n)),
                None => match self.hint(m, e, k, depth + 1)? {
                    Hint::Struct(pos) => Some(Hint::Elements(pos)),
                    _ => None,
                },
            },
            Raw::Object(fields) => self.object(m, fields, k, depth + 1),
            Raw::Union(ts) => union_hint(ts.iter().filter_map(|t| self.hint(m, t, k, depth + 1)).collect()),
            Raw::Num | Raw::Tuple | Raw::Other => None,
        }
    }

    fn object(&self, m: usize, fields: &[(String, Raw)], k: &HintKeys, depth: usize) -> Option<Hint> {
        let fields: Vec<(String, Hint)> = fields.iter().filter_map(|(n, t)| Some((n.clone(), self.hint(m, t, k, depth)?))).collect();
        (!fields.is_empty()).then_some(Hint::Object(fields))
    }
}

/// What `Resolver::hint` resolves against.
struct HintKeys<'a> {
    structs: &'a HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    hinted: HashSet<BytePos>,
    num: &'a dyn Fn(usize, &Raw) -> Option<NumType>,
}

/// What a union predicts: its one member that is an instance (a struct's, a class's, an object
/// type's), else its one member of any other hint (`Vec3Like = Vec3 | readonly [number, number,
/// number] | number[]` is a `Vec3`). The engine's rule (its `structs::union_hint`).
fn union_hint(hints: Vec<Hint>) -> Option<Hint> {
    let (inst, other): (Vec<Hint>, Vec<Hint>) = hints.into_iter().partition(|h| matches!(h, Hint::Struct(_) | Hint::Class(_) | Hint::Object(_)));
    let one = |mut v: Vec<Hint>| {
        v.dedup();
        (v.len() == 1).then(|| v.pop().unwrap())
    };
    if !inst.is_empty() { one(inst) } else { one(other) }
}

/// The struct classes and the predictions of the bundle (see the module comment): `infos` are the
/// modules' collected types, by module id; `inject` the inject entries; `exists` whether a path
/// is a file of the bundle's.
pub fn resolve(graph: &ModuleGraph, infos: &[ModuleTypes], inject: &[usize], names: &vocab::Types, exists: &dyn Fn(&str) -> bool) -> Structs {
    let r = Resolver { graph, infos, inject, exists };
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
            out.modules.insert(m);
        }
    }
    hints(&r, infos, names, &marker, &mut out);
    if out.structs.is_empty() {
        return out;
    }
    let structs = out.structs.clone();
    for (m, info) in infos.iter().enumerate() {
        let one = |t: &Raw| {
            let mut found = HashSet::new();
            r.structs_of(m, t, &structs, &mut found, 0);
            if found.len() == 1 { found.into_iter().next() } else { None }
        };
        for (at, t) in &info.bindings {
            if let Some(c) = one(t) {
                out.predicted.insert(*at, c);
                out.modules.insert(m);
            }
        }
        for (at, t) in &info.results {
            if let Some(c) = one(t) {
                out.predicted_results.insert(*at, c);
                out.modules.insert(m);
            }
        }
    }
    out
}

/// The hints of the bundle (see the module comment): each class's fields declared with one (a
/// class is a hinted one, which a type can name, once one of its fields is: rounds until none
/// is added), then the bindings' and the results' that are no struct class's prediction.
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
    let structs = out.structs.clone();
    let mut keys = HintKeys { structs: &structs, hinted: HashSet::new(), num: &num };
    let mut fields: HashMap<BytePos, (usize, Vec<(String, Hint)>)> = HashMap::new();
    for _ in 0..8 {
        fields.clear();
        for (m, info) in infos.iter().enumerate() {
            for c in info.classes.iter().filter(|c| !c.pos.is_dummy()) {
                let hinted: Vec<(String, Hint)> = c.fields.iter().filter_map(|(n, t)| Some((n.clone(), r.hint(m, t, &keys, 0)?))).collect();
                if !hinted.is_empty() {
                    fields.insert(c.pos, (m, hinted));
                }
            }
        }
        let now: HashSet<BytePos> = fields.keys().copied().filter(|p| !keys.structs.contains_key(p)).collect();
        if now == keys.hinted {
            break;
        }
        keys.hinted = now;
    }
    for (pos, (m, f)) in fields {
        out.fields.insert(pos, f);
        out.modules.insert(m);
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
                Some(Hint::Struct(_)) | None => {}
                Some(h) => {
                    out.hints.insert(*at, h);
                    out.modules.insert(m);
                }
            }
        }
        for (at, t) in &info.results {
            match r.hint(m, t, &keys, 0) {
                Some(Hint::Struct(_)) | None => {}
                Some(h) => {
                    out.hint_results.insert(*at, h);
                    out.modules.insert(m);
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
/// TypeScript's declarations are trusted, as the engine's predictions trust them, never checked: a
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

    /// Whether `t` (written in module `m`) is never a number: an object type of any kind, or a
    /// union of them.
    fn never_number(&self, m: usize, t: &Raw, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match t {
            Raw::Array(_) | Raw::Tuple | Raw::Object(_) => true,
            Raw::Union(ts) => !ts.is_empty() && ts.iter().all(|t| self.never_number(m, t, depth + 1)),
            Raw::Ref(n, free) => match self.origin(m, n, *free, 0) {
                Some(o) => match self.decl(&o) {
                    Some(Decl::Class(_)) | Some(Decl::Interface(_)) => true,
                    Some(Decl::Alias(a)) => self.never_number(o.0, &a.clone(), depth + 1),
                    _ => false,
                },
                None => *free && TypedArray::of_name(n).is_some(),
            },
            Raw::Num | Raw::Other => false,
        }
    }
}

/// The declarations the inliner reads ([`Declared`]), resolved across the modules as [`resolve`]
/// resolves the struct classes.
pub fn declared(graph: &ModuleGraph, infos: &[ModuleTypes], inject: &[usize], names: &vocab::Types, exists: &dyn Fn(&str) -> bool) -> Declared {
    let r = Resolver { graph, infos, inject, exists };
    let marker = |name: &str| (!name.is_empty()).then(|| inject.iter().find_map(|i| r.export(*i, name, 0))).flatten();
    let (f64_marker, i32_marker) = (marker(&names.f64), marker(&names.i32));
    let num = |m: usize, t: &Raw| matches!(t, Raw::Num) || r.is(m, t, &names.f64, f64_marker.as_ref(), 0) || r.is(m, t, &names.i32, i32_marker.as_ref(), 0);
    let mut out = Declared::default();
    for (m, info) in infos.iter().enumerate() {
        for c in info.classes.iter().filter(|c| !c.pos.is_dummy()) {
            let fields: HashMap<String, BytePos> = c.fields.iter().filter_map(|(n, t)| Some((n.clone(), r.exact(m, t, 0)?))).collect();
            if !fields.is_empty() {
                out.fields.insert(c.pos, fields);
            }
            let numbers: HashSet<String> = c.fields.iter().filter(|(_, t)| num(m, t)).map(|(n, _)| n.clone()).collect();
            if !numbers.is_empty() {
                out.number_fields.insert(c.pos, numbers);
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

/// How many of the hints of `types` (`Types::hints`, `hint_results`, `fields`) have their node in
/// `module` (in the minified tree), for a back end's report.
pub fn hints_present(module: &Module, types: &crate::types::Types) -> usize {
    struct Present<'a>(&'a crate::types::Types, HashSet<BytePos>);
    impl Visit for Present<'_> {
        fn visit_class(&mut self, c: &Class) {
            if self.0.fields.contains_key(&c.span.lo) {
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

/// How many of the struct classes and of the predictions of `types` have their node in `module`
/// (in the minified tree: those the minifier kept the place of), and how many reads of a struct's
/// field name the bundler made itself (fusion's: a node with no place), for a back end's report.
pub fn present(module: &Module, types: &crate::types::Types) -> (usize, usize, usize) {
    struct Present<'a>(&'a crate::types::Types, HashSet<BytePos>, HashSet<BytePos>, usize, HashSet<String>);
    impl Visit for Present<'_> {
        fn visit_member_expr(&mut self, m: &MemberExpr) {
            if m.span.lo.is_dummy() && matches!(&m.prop, MemberProp::Ident(f) if self.4.contains(f.sym.as_str())) {
                self.3 += 1;
            }
            m.visit_children_with(self);
        }
        fn visit_class(&mut self, c: &Class) {
            if self.0.structs.contains_key(&c.span.lo) {
                self.1.insert(c.span.lo);
            }
            c.visit_children_with(self);
        }
        fn visit_binding_ident(&mut self, b: &BindingIdent) {
            if self.0.predicted.contains_key(&b.id.span.lo) {
                self.2.insert(b.id.span.lo);
            }
        }
        fn visit_function(&mut self, f: &Function) {
            if self.0.predicted_results.contains_key(&f.span.lo) {
                self.2.insert(f.span.lo);
            }
            f.visit_children_with(self);
        }
        fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
            if self.0.predicted_results.contains_key(&a.span.lo) {
                self.2.insert(a.span.lo);
            }
            a.visit_children_with(self);
        }
    }
    let fields = types.structs.values().flatten().map(|(n, _)| n.clone()).collect();
    let mut p = Present(types, HashSet::new(), HashSet::new(), 0, fields);
    module.visit_with(&mut p);
    (p.1.len(), p.2.len(), p.3)
}
