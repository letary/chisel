//! The declared number types `f64` / `i32` of a bundle's modules, for a back end that compiles
//! typed code (the tsundere engine: `Tree::types`). TypeScript sees both as aliases of `number`;
//! the engine compiles a variable, a parameter or a result declared with one of them to unchecked
//! number instructions, after checking every flow into it. The text of the bundle carries none of
//! this: the types are stripped with the rest of TypeScript's syntax, and travel beside the tree.
//!
//! - **Collected before stripping** ([`collect`]), from each module right after the resolver, so a
//!   type's name is known for what it refers to: the SDK's alias is the global one (a free name,
//!   the vocabulary's `types.f64` / `types.i32`), a type the module declares under that name is
//!   not, and a module's own alias of the global one (`type Meters = f64`, chains of them) is. An
//!   alias another module exports is not followed. Each type is kept by where its node starts,
//!   which the linker and the minifier keep, as they keep the places real names are found by
//!   (`real_names.rs`): a variable's or a parameter's name (its `BindingIdent`), a function's node
//!   (a `Function`, an `ArrowExpr`) for its result. A class's fields are `structs.rs`'s: a typed
//!   class's in `Types::field_types` (its typed fields, resolved through the modules).
//! - **The gates** ([`gates`]): `f64(x)` / `i32(x)` are the SDK's functions (`+x`, `x | 0`), which
//!   the minifier renames like any other, so the table names their declarations, found from the
//!   inject entries through the vocabulary; the engine compiles a call of one to the conversion.
//! - **Kept as calls in the back end's tree** ([`protected`]): the minifier would inline a gate as
//!   `+x` (which the engine's rules read as a dynamic value) and a function called once into its
//!   caller (its parameters and result gone). The tree a back end compiles is minified a second
//!   time with each call of a gate or of a function with declared types marked
//!   `/*#__NOINLINE__*/` for the minifier (`emit.rs`), so such a function stays a module-level
//!   declaration called by name, which is what the engine can type. The text is the first
//!   minification, the minifier's own: the same text as without types; a bundle with no such call
//!   is minified once.
//! - **Checked as written** ([`checks`]): the modules that declare types, or import a function that
//!   does, as parsed and stripped, before linking, with the signatures of their typed imports; a
//!   back end with the engine checks them by its rules, and an error fails the build at its place
//!   in the module (`Hooks::check`).
//! - **The gates nobody wrote** ([`imply`]): a typed place converts what flows into it, so a
//!   module may say `const x: f64 = o.x` with no `f64(...)`. The check names each such value
//!   ([`Implied`]) and chisel writes the gate's call around it in the module, before linking:
//!   `const x = f64(o.x)`; `n += e` on an `i32` whose result is no int32 becomes `n = i32(n + e)`.
//!   From there on the program is the one with its gates written, for the text of every engine
//!   and for the tree alike.
//! - **Typed classes** are `structs.rs`'s: a class with instance fields declared `f64` / `i32`,
//!   `f64[]` / `i32[]` or with another typed class (`Types::typed`), collected beside these,
//!   resolved across the modules, and carried in the same table: its number fields as
//!   `Types::field_types`, a binding or a result declared with it as a `Hint::Class`. Whether a
//!   class says `implements Struct` is no concern of the table: it makes a class's fields values
//!   their owner holds (`values.rs`), nothing else.

use std::collections::{HashMap, HashSet};

use swc_core::common::sync::Lrc;
use swc_core::common::{BytePos, SourceMap, Span, Spanned, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::graph::{resolve_export, ModuleGraph};
use crate::vocab;

/// A declared number type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NumType {
    F64,
    I32,
}

/// The element type of a typed array a hint names (`Float32Array` ...: the global constructors'
/// names, which chisel knows as JS's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypedArray {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
}

impl TypedArray {
    /// The typed array a global constructor's name is.
    pub fn of_name(name: &str) -> Option<TypedArray> {
        Some(match name {
            "Int8Array" => TypedArray::Int8,
            "Uint8Array" => TypedArray::Uint8,
            "Uint8ClampedArray" => TypedArray::Uint8Clamped,
            "Int16Array" => TypedArray::Int16,
            "Uint16Array" => TypedArray::Uint16,
            "Int32Array" => TypedArray::Int32,
            "Uint32Array" => TypedArray::Uint32,
            "Float32Array" => TypedArray::Float32,
            "Float64Array" => TypedArray::Float64,
            _ => return None,
        })
    }
}

/// What a place is predicted to hold, for the engine (its `Hint`): a dense array (`f64[]`,
/// `i32[]`, `Array<f64>`), a typed array, an array of a typed class's instances (`Vec3[]`), an
/// instance of a class whose fields are declared with hints or types, an object of an annotated
/// type (an object literal type, an interface).
#[derive(Clone, Debug, PartialEq)]
pub enum Hint {
    /// An instance of a typed class or of a class whose fields are declared with hints.
    Class(BytePos),
    Object(Vec<(String, Hint)>),
    Dense(NumType),
    /// An array of instances of a typed class (`Types::typed`: the engine's `Hint::ClassArray`).
    ClassArray(BytePos),
    Typed(TypedArray),
    /// An array of any other elements, or a tuple (`Enemy[]`, `unknown[]`, `[number, string]`):
    /// only its `length` is predicted, an int32 (the engine's `Hint::Array`).
    Array,
    /// A string (`string`): its `length` an int32 and `charCodeAt` a number (the engine's
    /// `Hint::String`).
    String,
    /// A number by its declaration: `number` on a variable, a parameter, a result, a property of
    /// an object type or a field of an ordinary class (`f64` / `i32` on such a field too, and on an
    /// optional property). The engine reads such a place as a number in arithmetic (its
    /// `Hint::Number`).
    Number,
    /// A property of an object type or an interface declared `f64` / `i32` and not optional (`x?:
    /// f64`, `f64 | undefined` are `Number`s), only in a `Hint::Object`: a number of the type by the
    /// declaration's contract (the engine's `Hint::Typed`: a typed field's read off a predicted
    /// object, a literal of the type made in a typed layout). A type, not a number's hint: a build
    /// without `number_hints` keeps it.
    TypedNumber(NumType),
}

impl Hint {
    /// Whether the hint says only where numbers are: `number`, an object type or a class
    /// (`fields`: the classes' hinted fields) whose hinted properties are all such (a property's
    /// `f64` / `i32`, `TypedNumber`, says a type).
    pub fn numbers_only(&self, fields: &HashMap<BytePos, Vec<(String, Hint)>>, depth: usize) -> bool {
        match self {
            Hint::Number => true,
            Hint::Object(ps) => ps.iter().all(|(_, h)| h.numbers_only(fields, depth + 1)),
            Hint::Class(c) if depth < 8 => fields.get(c).is_some_and(|f| f.iter().all(|(_, h)| h.numbers_only(fields, depth + 1))),
            _ => false,
        }
    }
}

/// The declared types of a bundle, each by where its node starts (see the module comment).
#[derive(Clone, Debug, Default)]
pub struct Types {
    /// A variable's or a parameter's type, by where its name starts.
    pub bindings: HashMap<BytePos, NumType>,
    /// A function's result, by where its node starts (a `Function`, an `ArrowExpr`).
    pub results: HashMap<BytePos, NumType>,
    /// The gate functions, by where their `Function` node starts: the type each converts to.
    pub gates: HashMap<BytePos, NumType>,
    /// The classes that say `implements Struct` (the vocabulary's `types.struct`), by where each
    /// one's node starts: its fields and their types (`structs.rs`). The candidates of the value
    /// types (`values.rs`): the marker says a field declared with the class holds a value its
    /// object owns. Nothing else reads it; a back end is told nothing of it.
    pub structs: HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    /// The hints (`Hint`): a binding (by where its name starts) or a function's result (by where
    /// its node starts) declared with one (`structs.rs`).
    pub hints: HashMap<BytePos, Hint>,
    pub hint_results: HashMap<BytePos, Hint>,
    /// The fields a class declares with a hint, by where the class's node starts, in order.
    pub fields: HashMap<BytePos, Vec<(String, Hint)>>,
    /// The instance fields a class declares `f64` / `i32` and not optional, by where the class's
    /// node starts, in order: a contract the engine keeps as it
    /// keeps a TypeScript source's (its docs/language.md, "Typed fields": every store converts,
    /// where the tree defines the field with an initialiser; a hint where it does not). A type,
    /// not a number's hint: a build without `number_hints` keeps it.
    pub field_types: HashMap<BytePos, Vec<(String, NumType)>>,
    /// The typed classes, by where each one's node starts: a class with an instance field (not
    /// optional) declared `f64` / `i32`, `f64[]` / `i32[]` or with another typed class (`Ray`'s
    /// `origin: Vec3`), with its instance fields in order, each with its number type (`None`:
    /// neither, or optional). What chisel's inliner trusts a declaration of and may dissolve
    /// (`inline.rs`); the engine gets each one's number fields as `field_types`. A binding or a
    /// result declared with one is a `Hint::Class` even without number hints.
    pub typed: HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    /// The entries chisel inferred (`infer.rs`) where nothing was written: each one's rule, by its
    /// place (a binding's, a result's), and a class's field's by the class's place and the name.
    /// What the debug dump says of an entry ([`dump`]); the engine is told nothing of it.
    pub inferred: HashMap<BytePos, &'static str>,
    pub inferred_fields: HashMap<(BytePos, String), &'static str>,
    /// The function a call `x.m(...)` or a read `x.p` most likely reaches, by where the member's
    /// name starts (`infer::targets`): a hint the engine may inline the function's body behind a
    /// guard by (its `TypeTable::targets`), never trusted.
    pub targets: HashMap<BytePos, Target>,
    /// Every call `x.m(...)` and read `x.p` the target pass read, by where the member's name
    /// starts: whether it is a call, and why it has no target (`None`: it has one). What the
    /// back end's report counts the handed tree's sites by; the engine is told nothing of it.
    pub member_sites: HashMap<BytePos, (bool, Option<&'static str>)>,
}

/// The function a member site reaches, as far as chisel knows (`Types::targets`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Where the callee's `Function` node starts (the key `results` uses for it).
    pub func: BytePos,
    pub kind: TargetKind,
    pub source: TargetSource,
    /// A class below the receiver's declared class has a member of the name: an instance of it
    /// misses the guard (a polymorphic site).
    pub overridden: bool,
}

/// What the site does with its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// `x.m(...)` calls the method (an instance's, or a class's static one: `C.m(...)`).
    Method,
    /// `x.p` runs the getter.
    Getter,
}

/// What named a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetSource {
    /// The receiver's class (`this`, a declared or inferred type, `new C`, a class binding): the
    /// member that class and the classes it extends resolve the name to.
    Class,
    /// No class is known of the receiver, and exactly one class of the program declares a member
    /// of the name, of the site's kind (a weaker guess).
    Name,
}

impl Types {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.results.is_empty()
            && self.gates.is_empty()
            && self.hints.is_empty()
            && self.hint_results.is_empty()
            && self.fields.is_empty()
            && self.field_types.is_empty()
    }

    /// Whether the program declares any type (the gates alone are the SDK's): a number type, a
    /// typed field or a hint.
    /// A place declared `number` is a hint every TypeScript program has, and no declaration of
    /// this kind: it is never an error, so it asks for no check.
    pub fn declared(&self) -> bool {
        let said = |h: &Hint| !h.numbers_only(&self.fields, 0);
        !self.bindings.is_empty()
            || !self.results.is_empty()
            || !self.field_types.is_empty()
            || self.hints.values().any(said)
            || self.hint_results.values().any(said)
            || self.fields.values().any(|f| f.iter().any(|(_, h)| said(h)))
    }

    /// Leaves out the hints of numbers (`Hint::Number`), and what is left empty without them: a
    /// build that does not ask for them (`Input::number_hints`). A property's `f64` / `i32`
    /// (`Hint::TypedNumber`) is a type and stays.
    pub fn strip_numbers(&mut self) {
        // `live`: the classes that still have a hinted field (a class's hint with none left says
        // nothing), and the typed classes (their fields' types are no hints). A field may name a
        // class that loses its fields in turn: until nothing changes.
        fn keep(h: &Hint, live: &dyn Fn(&BytePos) -> bool) -> Option<Hint> {
            match h {
                Hint::Number => None,
                Hint::Class(c) if !live(c) => None,
                Hint::Object(ps) => {
                    let ps: Vec<(String, Hint)> = ps.iter().filter_map(|(n, h)| Some((n.clone(), keep(h, live)?))).collect();
                    (!ps.is_empty()).then_some(Hint::Object(ps))
                }
                h => Some(h.clone()),
            }
        }
        let typed: HashSet<BytePos> = self.typed.keys().copied().collect();
        loop {
            let before = self.fields.clone();
            let live = |c: &BytePos| before.contains_key(c) || typed.contains(c);
            let next: HashMap<BytePos, Vec<(String, Hint)>> = before
                .iter()
                .filter_map(|(at, f)| {
                    let f: Vec<(String, Hint)> = f.iter().filter_map(|(n, h)| Some((n.clone(), keep(h, &live)?))).collect();
                    (!f.is_empty()).then_some((*at, f))
                })
                .collect();
            let same = next == before;
            self.fields = next;
            if same {
                break;
            }
        }
        let fields = &self.fields;
        let live = |c: &BytePos| fields.contains_key(c) || typed.contains(c);
        let map = |m: &HashMap<BytePos, Hint>| -> HashMap<BytePos, Hint> { m.iter().filter_map(|(at, h)| Some((*at, keep(h, &live)?))).collect() };
        self.hints = map(&self.hints);
        self.hint_results = map(&self.hint_results);
    }

    /// The types a function declares: its parameters' and its result's.
    pub fn signature(&self, f: &Function) -> Signature {
        let params = f.params.iter().map(|p| if let Pat::Ident(b) = &p.pat { self.bindings.get(&b.id.span.lo).copied() } else { None }).collect();
        Signature { params, result: self.results.get(&f.span.lo).copied() }
    }
}

/// The table, entry by entry, for comparing it with another (`CHISEL_TYPES_DUMP`, the back end's):
/// one JSON object a line, `{"kind", "path", "at", …, "rule"}`. `path` and `at` are where the
/// entry's node starts: the module (its key in the file map) and the byte offset in its text as
/// chisel parsed it. `kind` is `num` / `num_result` (`f64` / `i32`), `gate`, `struct` (its fields),
/// `predicted` / `predicted_result` (a struct class), `hint` / `hint_result`, `fields` (a class's
/// hinted fields, each with its rule), `field_types` or `typed` (a typed class's fields), `target`
/// (a member site's: its `callee` as `[path, at]`, `target` `method` / `getter`, `overridden`, its
/// rule `class` / `name`, `infer::targets`); a hint is
/// `"array"`, `"string"`, `"number"`, `{"number": "f64"}` (a property's typed number), `{"dense":
/// "f64"}`, `{"typed": "Float32"}`, `{"struct" |
/// "class" | "elements" | "class_array": [path, at]}` or `{"object": [[name, hint], …]}`. `rule` is `written` (an annotation) or the
/// inference's rule that made it. Sorted, so two dumps of one build are the same text.
pub fn dump(types: &Types, cm: &SourceMap) -> String {
    use serde_json::{json, Value};
    let place = |at: BytePos| -> (String, u32) {
        if at.is_dummy() {
            return (String::new(), 0);
        }
        let l = cm.lookup_byte_offset(at);
        (l.sf.name.to_string(), l.pos.0)
    };
    let num = |n: NumType| match n {
        NumType::F64 => "f64",
        NumType::I32 => "i32",
    };
    fn hint(h: &Hint, place: &dyn Fn(BytePos) -> (String, u32)) -> Value {
        let at = |p: BytePos| {
            let (path, at) = place(p);
            json!([path, at])
        };
        match h {
            Hint::Class(p) => json!({ "class": at(*p) }),
            Hint::ClassArray(p) => json!({ "class_array": at(*p) }),
            Hint::Object(ps) => json!({ "object": ps.iter().map(|(n, h)| json!([n, hint(h, place)])).collect::<Vec<_>>() }),
            Hint::Dense(n) => json!({ "dense": if *n == NumType::F64 { "f64" } else { "i32" } }),
            Hint::Typed(t) => json!({ "typed": format!("{t:?}") }),
            Hint::Array => json!("array"),
            Hint::String => json!("string"),
            Hint::Number => json!("number"),
            Hint::TypedNumber(n) => json!({ "number": if *n == NumType::F64 { "f64" } else { "i32" } }),
        }
    }
    let rule = |at: &BytePos| types.inferred.get(at).copied().unwrap_or("written");
    let mut lines: Vec<String> = Vec::new();
    let mut line = |kind: &str, at: &BytePos, mut v: Value| {
        let (path, off) = place(*at);
        v["kind"] = json!(kind);
        v["path"] = json!(path);
        v["at"] = json!(off);
        lines.push(v.to_string());
    };
    for (at, n) in &types.bindings {
        line("num", at, json!({ "num": num(*n), "rule": rule(at) }));
    }
    for (at, n) in &types.results {
        line("num_result", at, json!({ "num": num(*n), "rule": rule(at) }));
    }
    for (at, n) in &types.gates {
        line("gate", at, json!({ "num": num(*n), "rule": "written" }));
    }
    for (at, h) in &types.hints {
        line("hint", at, json!({ "hint": hint(h, &place), "rule": rule(at) }));
    }
    for (at, h) in &types.hint_results {
        line("hint_result", at, json!({ "hint": hint(h, &place), "rule": rule(at) }));
    }
    for (at, f) in &types.fields {
        let fields: Vec<Value> = f.iter().map(|(n, h)| json!([n, hint(h, &place), types.inferred_fields.get(&(*at, n.clone())).copied().unwrap_or("written")])).collect();
        line("fields", at, json!({ "fields": fields }));
    }
    for (at, f) in &types.field_types {
        line("field_types", at, json!({ "fields": f.iter().map(|(n, k)| json!([n, num(*k)])).collect::<Vec<_>>(), "rule": "written" }));
    }
    for (at, f) in &types.typed {
        line("typed", at, json!({ "fields": f.iter().map(|(n, k)| json!([n, k.map(num)])).collect::<Vec<_>>(), "rule": "written" }));
    }
    for (at, t) in &types.targets {
        let (path, off) = place(t.func);
        let kind = match t.kind {
            TargetKind::Method => "method",
            TargetKind::Getter => "getter",
        };
        let rule = match t.source {
            TargetSource::Class => "class",
            TargetSource::Name => "name",
        };
        line("target", at, json!({ "callee": [path, off], "target": kind, "overridden": t.overridden, "rule": rule }));
    }
    lines.sort();
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The declared types of a function's parameters (by position) and result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signature {
    pub params: Vec<Option<NumType>>,
    pub result: Option<NumType>,
}

impl Signature {
    pub fn typed(&self) -> bool {
        self.result.is_some() || self.params.iter().any(Option::is_some)
    }
}

/// Collects the declared types of `module`, after the resolver and before the types are stripped
/// (`unresolved`: its free names' context). Whether it declared any.
pub fn collect(module: &Module, unresolved: SyntaxContext, names: &vocab::Types, out: &mut Types) -> bool {
    let mut aliases = Aliases(HashMap::new());
    module.visit_with(&mut aliases);
    let mut c = Collect { names, unresolved, aliases: HashMap::new(), out, found: false };
    // A module's aliases of the types, chains included: as many rounds as there are aliases.
    for _ in 0..aliases.0.len() {
        let known: HashMap<_, _> = aliases.0.iter().filter_map(|(id, t)| c.num_type(t).map(|n| (id.clone(), n))).collect();
        if known.len() == c.aliases.len() {
            break;
        }
        c.aliases = known;
    }
    module.visit_with(&mut c);
    c.found
}

/// The type aliases a module declares, by their identity.
struct Aliases(HashMap<Id, TsType>);

impl Visit for Aliases {
    fn visit_ts_type_alias_decl(&mut self, d: &TsTypeAliasDecl) {
        if d.type_params.is_none() {
            self.0.insert(d.id.to_id(), (*d.type_ann).clone());
        }
    }
}

struct Collect<'a> {
    names: &'a vocab::Types,
    unresolved: SyntaxContext,
    aliases: HashMap<Id, NumType>,
    out: &'a mut Types,
    found: bool,
}

impl Collect<'_> {
    /// `f64` / `i32` as a type: the SDK's alias (the free name) or the module's alias of it. A
    /// bare reference only, as the engine reads an annotation.
    fn num_type(&self, t: &TsType) -> Option<NumType> {
        let TsType::TsTypeRef(r) = t else { return None };
        let TsEntityName::Ident(id) = &r.type_name else { return None };
        if r.type_params.is_some() {
            return None;
        }
        if id.ctxt == self.unresolved {
            return match id.sym.as_str() {
                n if !n.is_empty() && n == self.names.f64 => Some(NumType::F64),
                n if !n.is_empty() && n == self.names.i32 => Some(NumType::I32),
                _ => None,
            };
        }
        self.aliases.get(&id.to_id()).copied()
    }

    fn ann(&self, t: Option<&TsTypeAnn>) -> Option<NumType> {
        self.num_type(&t?.type_ann)
    }
}

impl Visit for Collect<'_> {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        if let Some(t) = self.ann(b.type_ann.as_deref()) {
            self.out.bindings.insert(b.id.span.lo, t);
            self.found = true;
        }
    }

    fn visit_function(&mut self, f: &Function) {
        if let Some(t) = self.ann(f.return_type.as_deref()) {
            self.out.results.insert(f.span.lo, t);
            self.found = true;
        }
        f.visit_children_with(self);
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        if let Some(t) = self.ann(a.return_type.as_deref()) {
            self.out.results.insert(a.span.lo, t);
            self.found = true;
        }
        a.visit_children_with(self);
    }
}

/// The function declared at the top level of `module` under `name`.
fn top_fn<'a>(module: &'a Module, name: &str) -> Option<&'a Function> {
    module.body.iter().find_map(|item| {
        let decl = match item {
            ModuleItem::Stmt(Stmt::Decl(d)) => d,
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) => &e.decl,
            _ => return None,
        };
        match decl {
            Decl::Fn(f) if f.ident.sym == name => Some(&*f.function),
            _ => None,
        }
    })
}

/// The gates: the functions the inject entries export under the vocabulary's names, by where
/// each one's node starts.
pub fn gates(graph: &ModuleGraph, inject: &[usize], names: &vocab::Types) -> HashMap<BytePos, NumType> {
    let mut out = HashMap::new();
    for (name, t) in [(&names.f64, NumType::F64), (&names.i32, NumType::I32)] {
        if name.is_empty() {
            continue;
        }
        for &id in inject {
            let found = resolve_export(graph, id, name).and_then(|(m, local)| top_fn(&graph.get(m).module, &local));
            if let Some(f) = found {
                out.insert(f.span.lo, t);
            }
        }
    }
    out
}

/// The calls a back end's tree keeps (see the module comment): every place a call of a gate or a
/// function with a declared type starts, in the linked `module`. Its callees are the function
/// declarations whose node the table names; a call names one by its identity.
pub fn protected(module: &Module, types: &Types) -> HashSet<BytePos> {
    struct Fns<'a>(&'a Types, HashSet<Id>);
    impl Visit for Fns<'_> {
        fn visit_fn_decl(&mut self, d: &FnDecl) {
            let f = &d.function;
            if self.0.gates.contains_key(&f.span.lo) || self.0.signature(f).typed() {
                self.1.insert(d.ident.to_id());
            }
            d.visit_children_with(self);
        }
    }
    struct Calls<'a>(&'a HashSet<Id>, HashSet<BytePos>);
    impl Visit for Calls<'_> {
        fn visit_call_expr(&mut self, c: &CallExpr) {
            if let Callee::Expr(e) = &c.callee {
                if matches!(&**e, Expr::Ident(id) if self.0.contains(&id.to_id())) && !c.span.lo.is_dummy() {
                    self.1.insert(c.span.lo);
                }
            }
            c.visit_children_with(self);
        }
    }
    if types.is_empty() {
        return HashSet::new();
    }
    let mut fns = Fns(types, HashSet::new());
    module.visit_with(&mut fns);
    let mut calls = Calls(&fns.1, HashSet::new());
    module.visit_with(&mut calls);
    calls.1
}

/// The declared types (not the gates) that have their node in `module`, by where it starts: in the
/// minified tree, those the minifier kept the place of.
pub fn present(module: &Module, types: &Types) -> HashSet<BytePos> {
    struct Present<'a>(&'a Types, HashSet<BytePos>);
    impl Visit for Present<'_> {
        fn visit_binding_ident(&mut self, b: &BindingIdent) {
            if self.0.bindings.contains_key(&b.id.span.lo) {
                self.1.insert(b.id.span.lo);
            }
        }
        fn visit_function(&mut self, f: &Function) {
            if self.0.results.contains_key(&f.span.lo) {
                self.1.insert(f.span.lo);
            }
            f.visit_children_with(self);
        }
        fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
            if self.0.results.contains_key(&a.span.lo) {
                self.1.insert(a.span.lo);
            }
            a.visit_children_with(self);
        }
    }
    let mut p = Present(types, HashSet::new());
    module.visit_with(&mut p);
    p.1
}

/// A conversion a declared type implies where the module wrote none (the engine's check finds
/// them): the value's expression from `lo` to `hi`, or for `compound` the whole `x op= e`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Implied {
    pub lo: BytePos,
    pub hi: BytePos,
    pub ty: NumType,
    pub compound: bool,
}

/// What a check found (`Hooks::check`): the errors (`path:line:col: message`), which fail the
/// build, and the gates to write, by the module's id ([`Checked::id`]).
#[derive(Default)]
pub struct Report {
    pub errors: Vec<String>,
    pub implied: Vec<(usize, Implied)>,
}

/// Writes the gates a module's types imply into it ([`Implied`]): `f64(e)` / `i32(e)` around each
/// value, `x = i32(x op e)` for a compound assignment. The gate is the SDK's global one, a free
/// name (`unresolved`) the linker binds as it binds one the module wrote. A conversion whose gate
/// the SDK does not have (`gates`: the kinds the inject entries export a gate of) is left
/// unwritten: the engine then drops the types such a flow reaches, as it drops any the tree does
/// not bear out.
pub fn imply(module: &mut Module, unresolved: SyntaxContext, names: &vocab::Types, gates: &HashSet<NumType>, implied: &[Implied]) {
    struct Gates<'a> {
        unresolved: SyntaxContext,
        names: &'a vocab::Types,
        /// Each one is written once: two nodes may share a span.
        left: Vec<Implied>,
    }
    impl Gates<'_> {
        fn take(&mut self, span: Span, compound: bool) -> Option<NumType> {
            let i = self.left.iter().position(|i| i.lo == span.lo && i.hi == span.hi && i.compound == compound)?;
            Some(self.left.swap_remove(i).ty)
        }

        fn gate(&self, ty: NumType, value: Box<Expr>, span: Span) -> Expr {
            let name = if ty == NumType::F64 { &self.names.f64 } else { &self.names.i32 };
            let callee = Ident::new(name.as_str().into(), DUMMY_SP, self.unresolved);
            Expr::Call(CallExpr { span, ctxt: SyntaxContext::empty(), callee: Callee::Expr(Box::new(Expr::Ident(callee))), args: vec![ExprOrSpread { spread: None, expr: value }], type_args: None })
        }
    }
    impl VisitMut for Gates<'_> {
        fn visit_mut_expr(&mut self, e: &mut Expr) {
            let span = e.span();
            // The value first: what is inside it may need a gate of its own.
            let ty = self.take(span, false);
            let compound = match e {
                Expr::Assign(a) if a.op != AssignOp::Assign => self.take(span, true),
                _ => None,
            };
            e.visit_mut_children_with(self);
            if let (Some(ty), Expr::Assign(a)) = (compound, &mut *e) {
                if let (Some(op), AssignTarget::Simple(SimpleAssignTarget::Ident(x))) = (a.op.to_update(), &a.left) {
                    let left = Box::new(Expr::Ident(x.id.clone()));
                    let right = std::mem::replace(&mut a.right, Box::new(Expr::Invalid(Invalid { span: DUMMY_SP })));
                    a.right = Box::new(self.gate(ty, Box::new(Expr::Bin(BinExpr { span, op, left, right })), span));
                    a.op = AssignOp::Assign;
                }
            }
            if let Some(ty) = ty {
                let value = std::mem::replace(e, Expr::Invalid(Invalid { span: DUMMY_SP }));
                *e = self.gate(ty, Box::new(value), span);
            }
        }
    }
    let left: Vec<Implied> = implied.iter().filter(|i| gates.contains(&i.ty)).copied().collect();
    if !left.is_empty() {
        module.visit_mut_with(&mut Gates { unresolved, names, left });
    }
}

/// One module the check gets ([`checks`]): as parsed, with the signatures of the typed functions
/// it imports, by their local names.
pub struct Checked<'a> {
    /// The module's id in the graph.
    pub id: usize,
    pub path: &'a str,
    pub module: &'a Module,
    pub imports: HashMap<String, Signature>,
}

/// What a back end checks the declared types of (`Hooks::check`).
pub struct Checks<'a> {
    /// The source map the modules' spans belong to.
    pub cm: &'a Lrc<SourceMap>,
    pub types: &'a Types,
    pub modules: Vec<Checked<'a>>,
    /// The request's host table (`host.rs`), with one: what a module's host imports (`import {
    /// now } from "host:gl"`, which the modules as parsed keep) are, their signatures among it.
    pub host: Option<&'a crate::host::Host>,
}

/// The modules of `graph` the check gets: those that declare types (`typed`, by module id) and
/// those that import a function that does.
pub fn checks<'a>(graph: &'a ModuleGraph, cm: &'a Lrc<SourceMap>, types: &'a Types, typed: &HashSet<usize>) -> Checks<'a> {
    let mut modules = Vec::new();
    for m in &graph.modules {
        let mut imports = HashMap::new();
        for (target, specs) in &m.imports {
            for s in specs {
                let origin = resolve_export(graph, *target, &s.imported).and_then(|(o, local)| top_fn(&graph.get(o).module, &local));
                // A gate imported by name (a module of the SDK's own): to the check, a function of
                // one parameter whose result has the gate's type, which is what a call of it is.
                let gate = origin.and_then(|f| types.gates.get(&f.span.lo)).map(|t| Signature { params: vec![None], result: Some(*t) });
                if let Some(sig) = gate.or_else(|| origin.map(|f| types.signature(f)).filter(Signature::typed)) {
                    imports.insert(s.local.clone(), sig);
                }
            }
        }
        if typed.contains(&m.id) || !imports.is_empty() {
            modules.push(Checked { id: m.id, path: &m.path, module: &m.module, imports });
        }
    }
    Checks { cm, types, modules, host: graph.host.as_ref().map(|l| &l.table) }
}
