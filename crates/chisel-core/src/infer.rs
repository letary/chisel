//! chisel's own type inference: the places of a bundle nobody annotated, typed by what flows into
//! them, for the engine's table (`types::Types`). The engine compiles code by its declared types
//! (its docs/language.md, "Declared types", "Inference", "How typed code is compiled"); a bundle's
//! tree has lost them, and the table hands back what the modules wrote (`types.rs`, `structs.rs`).
//! What they did not write but TypeScript knows (a `const p = this.scene.camera.position`, a `for
//! (const q of props)`, a field `items = []`, a method that returns `new Vec3(…)`) the table says
//! too, where this pass can tell it simply.
//!
//! - **On the linked tree**, after the passes and before the minifier (`lib.rs`): the program as
//!   it runs, its modules one scope, an import a plain reference. A copy of it is resolved
//!   (`resolver`: each binding one identity) and read; the tree itself is not changed, so the text
//!   of the bundle is the same with the inference as without. Each entry is keyed by where its
//!   node starts, as an annotation's is, which the minifier keeps.
//! - **Once more before the inliner** ([`receivers`]), on the modules as the linker unified them
//!   (each binding one identity already: no resolver, no copy): what it proves an instance of a
//!   typed class (a binding, an array binding's elements, a receiver or an argument by its place)
//!   is an instance to the inliner (`inline::Known`), and what it says of the objects and the keys
//!   of the writes a typed class's members are held against narrows them (`inline::Program`). The
//!   inliner changes the code, so the table's run after it reads the program again.
//! - **What it reads**: the declared types (`structs::Typing`: a binding's, a result's, a class's
//!   field's annotation, resolved across the modules: classes, interfaces, aliases, unions,
//!   arrays), and the tree. The walk keeps each value that flows somewhere as a small expression
//!   of its own (`X`: literals, names, `this`, members, elements, calls, `new`, operators), which
//!   the fixpoint reads.
//! - **How**: a flow-insensitive fixpoint. A binding nobody annotated has the join of every value
//!   that flows into it (its initialiser, every assignment, a loop's element, a callback's
//!   argument); a function nobody annotated returns the join of its `return`s; a field nobody
//!   annotated holds the join of its initialiser and of every write to it through `this` or
//!   through a receiver known to be its class's. The fixpoint starts from nothing and only rises;
//!   what it cannot type is `Unknown`, which absorbs a join, and a place left `Unknown` gets no
//!   entry. A member is read through the class (and the classes it extends), the object type,
//!   the array it is read off. TypeScript's own rules are trusted as the annotations are (an
//!   element read is the element type; an `as` is gone with the types): every entry is a hint the
//!   engine guards, so a program whose types lie computes what its text computes.
//! - **What the table gets** (hints the engine already takes, nothing else): a binding's or a
//!   result's hint (`hints`, `hint_results`: a typed class or a class with hinted fields, an
//!   object type, an array, an array of a typed class's instances, a typed array, a string, a
//!   number), a class's fields' hints (`fields`); a
//!   class a field typed here makes hinted makes the annotations that name it hints too
//!   (`rehint`). Never an `f64` / `i32` (a type the engine holds to its rules) and never a dense
//!   array (a place so declared converts the arrays stored into it): what this pass says can only
//!   be a hint, which the engine checks. (A declared object type it names comes as the annotation's hint, its
//!   properties' `f64` / `i32` with it; an object literal's shape has numbers' hints only.) A
//!   number's hint only with `number_hints`, as the annotations'.
//! - **Rules** (`Rules`, each a source of knowledge; `CHISEL_TYPES_INFER` picks them for a
//!   measurement, all by default): `locals` (literals, `new`, `this`, operators, names), `members`
//!   (reads and calls through declared types), `builtins` (`Math`, the string, array and number
//!   methods, `length`), `loops` (a `for…of`'s element, an array method's callback's parameters),
//!   `fields` (fields nobody annotated), `results` (functions nobody annotated), `objects` (an
//!   object literal's shape), `contexts` (a callback's parameters, by the signature it is written
//!   for: `infer/context.rs`). Each entry the pass adds is noted with what made it
//!   (`Types::inferred`), which the debug dump shows (`types::dump`).
//! - **The member sites' targets** (`targets.rs`, `Types::targets`): with the fixpoint solved, the
//!   function each call `x.m(...)` and read `x.p` most likely reaches, by the receiver's class (or
//!   a name one class alone has), for the engine to inline behind a guard. A hint, never trusted.

use std::collections::{HashMap, HashSet};

use swc_core::atoms::Atom;
use swc_core::common::{BytePos, Mark, SyntaxContext};
use swc_core::ecma::ast::*;
use swc_core::ecma::transforms::base::resolver;
use swc_core::ecma::visit::{Visit, VisitMutWith, VisitWith};

use crate::structs::{self, Typing};
use crate::types::{Hint, NumType, TypedArray, Types};

// A measurement over the inference's results (`CHISEL_SITES_DUMP`): no pass.
mod sites;
pub use sites::{dump as sites, keys as site_keys};
// The parameters of a function written where a signature types them.
mod context;
// The function each member site reaches, for the engine's inlining (`Types::targets`).
mod targets;
pub use targets::sites as member_sites;

/// The sources of knowledge the inference uses (see the module comment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    pub locals: bool,
    pub members: bool,
    pub builtins: bool,
    pub loops: bool,
    pub fields: bool,
    pub results: bool,
    pub objects: bool,
    pub contexts: bool,
}

impl Rules {
    pub const ALL: Rules = Rules { locals: true, members: true, builtins: true, loops: true, fields: true, results: true, objects: true, contexts: true };
    pub const NONE: Rules = Rules { locals: false, members: false, builtins: false, loops: false, fields: false, results: false, objects: false, contexts: false };

    /// `CHISEL_TYPES_INFER`: unset or `all`, every rule; `off`, none; else the rules it names,
    /// comma separated (a measurement's switch: `locals,members`).
    pub fn from_env() -> Rules {
        match std::env::var("CHISEL_TYPES_INFER") {
            Err(_) => Rules::ALL,
            Ok(v) if v == "all" => Rules::ALL,
            Ok(v) if v == "off" || v == "none" || v.is_empty() => Rules::NONE,
            Ok(v) => {
                let on = |n: &str| v.split(',').any(|x| x.trim() == n);
                Rules { locals: on("locals"), members: on("members"), builtins: on("builtins"), loops: on("loops"), fields: on("fields"), results: on("results"), objects: on("objects"), contexts: on("contexts") }
            }
        }
    }
}

/// What a value is, to the inference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum T {
    /// Nothing has flowed in yet (where the fixpoint starts): a join takes the other side.
    Bottom,
    /// Anything: a join with it is `Unknown`.
    Unknown,
    /// `undefined` / `null`: a join takes the other side (TypeScript without strict nulls).
    Nil,
    Num,
    Str,
    Bool,
    /// An instance of the class (by where its node starts), or of a class that extends it.
    Inst(BytePos),
    /// The class itself (its constructor).
    Class(BytePos),
    /// An array, with what its elements are.
    Arr(Box<T>),
    /// An array declared `f64[]` / `i32[]` (dense). No hint of the table says it of a place this
    /// pass types: a binding so hinted converts what is stored into it, and the engine predicts a
    /// dense array where a binding starts with one by itself (no hint, its own prediction stands).
    Dense(NumType),
    Typed(TypedArray),
    /// A declared object type, interface or union (`Inference::decls`).
    Decl(u32),
    /// An object literal's shape (`Inference::shapes`).
    Obj(u32),
    /// A function (`Inference::fns`): a call of it is its result.
    Fn(u32),
}

/// What `this` is where an expression is: an instance of the class (by its index), the class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum This {
    None,
    Inst(u32),
    Class(u32),
}

/// A value as the walk keeps it: what the inference reads of an expression.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum X {
    Num,
    Str,
    Bool,
    Nil,
    Unknown,
    /// A name: a binding, a function, a class, a global (by its context).
    Ident(Id),
    This(This),
    /// An array literal: its elements (`true`: spread), each kind once.
    Arr(Vec<(bool, X)>),
    /// An object literal of plain properties.
    Obj(Vec<(Atom, X)>),
    /// A function made here, by the address of its node (`Inference::fn_by_addr`).
    Fn(usize),
    /// A class made here, by where its node starts.
    Class(BytePos),
    /// `-x`, `~x`: a number of a number.
    NumOf(Box<X>),
    Add(Box<X>, Box<X>),
    /// `- * / % ** | & ^ << >>`: a number of numbers (a BigInt of BigInts).
    Arith(Box<X>, Box<X>),
    /// One or the other (`c ? a : b`, `a || b`, `a ?? b`).
    Join(Box<X>, Box<X>),
    Member(Box<X>, Atom),
    /// `a[i]`: an element.
    Index(Box<X>),
    /// A call: the callee, its first argument (an array method's callback).
    Call(Box<X>, Option<Box<X>>),
    New(Box<X>),
}

/// A value that flows into a binding or a field.
#[derive(Clone)]
enum Src {
    Of(X),
    /// `x += e`: what the target is, plus `e`.
    Add(X),
    Num,
    Str,
    /// An element of `e` (a `for…of`, an array method's callback's element parameter).
    Elem(X),
    /// An index into `e` (an array method's callback's index parameter): a number where `e` is
    /// an array.
    Index(X),
    /// The property of `e` (`const { a } = e`).
    Prop(X, Atom),
    /// What a signature declares (`Inference::decls`): a callback's parameter.
    Declared(u32),
    Unknown,
}

/// What made a binding (the dump's rule of its entry).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Made {
    Var,
    ForOf,
    Callback,
    Context,
    Pattern,
    Param,
}

struct Bind {
    at: BytePos,
    /// Its annotation's type (`Inference::decls`).
    declared: Option<u32>,
    srcs: Vec<Src>,
    made: Made,
}

struct Fun {
    /// The table's place of its result: its `Function`'s or its `ArrowExpr`'s start.
    at: BytePos,
    declared: Option<u32>,
    returns: Vec<X>,
    /// Not async, not a generator: a call gives what it returns.
    plain: bool,
}

struct ClassInfo {
    pos: BytePos,
    sup: Option<X>,
    base: Option<u32>,
    /// Its instance fields (a class property with a plain name, or one only its own code writes:
    /// a TypeScript parameter property), each with its initialiser.
    fields: HashMap<Atom, Option<X>>,
    /// The fields its annotations declare (`Typing::class_fields`), each one's type (`None`:
    /// unannotated).
    declared: HashMap<Atom, Option<u32>>,
    getters: HashMap<Atom, u32>,
    /// Its setters' names: a write of one is a call, no field's.
    setters: HashSet<Atom>,
    methods: HashMap<Atom, u32>,
    statics: HashMap<Atom, u32>,
}

/// What the inference reads of a declared type (`Typing::view`), once per type.
struct Summary {
    any: bool,
    /// How many kinds of value it may be (a class, an object type, an array, a typed array, a
    /// number, a string, anything else no object is): a union of several is read as anything.
    kinds: usize,
    class: Option<BytePos>,
    object: Option<structs::Ty>,
    /// Its elements' type (`Inference::decls`), where it is one array.
    array: Option<u32>,
    typed: bool,
    /// Its `length` is a number: an array, a typed array or a string, and nothing else.
    length: bool,
}

/// The fields `emit` adds to a class's: each one's name, hint and rule.
type Added = Vec<(String, Hint, &'static str)>;

/// The pass (see the module comment).
struct Inference<'t> {
    typing: &'t Typing,
    rules: Rules,
    /// The contexts of the free names (globals): one for a resolved copy, each module's for the
    /// modules the linker unified (`receivers`).
    unresolved: HashSet<SyntaxContext>,
    /// The typed classes that are no struct classes (`Types::typed`): a class hint whatever their
    /// fields' hints, and an array of their instances a `Hint::ClassArray` (`emit`).
    typed: HashSet<BytePos>,
    binds: Vec<Bind>,
    bind_of: HashMap<Id, u32>,
    fns: Vec<Fun>,
    fn_by_addr: HashMap<usize, u32>,
    fn_of: HashMap<Id, u32>,
    classes: Vec<ClassInfo>,
    class_by_pos: HashMap<BytePos, u32>,
    class_of: HashMap<Id, u32>,
    /// The names something assigns (a function's or a class's name so written is no longer it).
    assigned: HashSet<Id>,
    /// `this.f = v` in a class's own code: the class, the name, the value.
    this_writes: Vec<(u32, Atom, Src)>,
    /// `o.f = v` through another receiver.
    other_writes: Vec<(X, Atom, Src)>,
    /// The callbacks an array method is called with, by the address of their node: the receiver,
    /// and which parameters are its element (`true`) and its index (`false`).
    callbacks: HashMap<usize, (X, [Option<bool>; 3])>,
    /// Each function's parameters that are plain names, by the address of its node.
    fn_params: HashMap<usize, Vec<(usize, u32)>>,
    /// The functions written where a declared type says their parameters (`context.rs`).
    sites: Vec<context::Site>,
    /// Whether the walk collects them (`contexts`), and whether it reads what they gave (`run`: for
    /// the table, never for what the inliner trusts).
    reads_contexts: bool,
    seeded: bool,
    // The walk's state.
    this: This,
    fun: Option<u32>,
    // Interned types.
    decls: Vec<structs::Ty>,
    decl_ids: HashMap<String, u32>,
    decl_ts: HashMap<u32, T>,
    summaries: HashMap<u32, std::rc::Rc<Summary>>,
    props: HashMap<(u32, Atom), T>,
    /// A declared object type's methods' results, by the type and the name.
    methods: HashMap<(u32, Atom), T>,
    /// Each class's chain (`chain`), once the bases are known.
    chains: Vec<Vec<u32>>,
    shapes: Vec<Vec<(Atom, T)>>,
    shape_ids: HashMap<Vec<(Atom, T)>, u32>,
    // The fixpoint's state.
    bind_t: Vec<T>,
    fn_t: Vec<T>,
    field_t: HashMap<(u32, Atom), T>,
    /// Each field's writes, once resolved to the class that declares its name.
    field_srcs: HashMap<(u32, Atom), Vec<Src>>,
}

/// The array methods whose first argument is called with an element: which parameters are the
/// element (`true`) and the index (`false`).
fn callback_params(method: &str) -> Option<[Option<bool>; 3]> {
    Some(match method {
        "forEach" | "map" | "filter" | "find" | "findIndex" | "findLast" | "findLastIndex" | "some" | "every" | "flatMap" => [Some(true), Some(false), None],
        "reduce" | "reduceRight" => [None, Some(true), Some(false)],
        "sort" => [Some(true), Some(true), None],
        _ => return None,
    })
}

fn prop_name(p: &PropName) -> Option<Atom> {
    match p {
        PropName::Ident(i) => Some(i.sym.clone()),
        PropName::Str(s) => s.value.as_str().map(Atom::from),
        _ => None,
    }
}

/// Runs the inference over the linked `module` and adds what it finds to `types` (see the module
/// comment). `typing`: the declared types; `number_hints`: whether a number's hint is handed over;
/// `targets`: whether the member sites' targets are named too (`targets.rs`, `Types::targets`: by
/// what the inference says of the receivers, only by a unique name with no rule on).
pub fn run(module: &Module, types: &mut Types, typing: &Typing, number_hints: bool, rules: Rules, targets: bool) {
    if rules == Rules::NONE && !targets {
        return;
    }
    let t0 = std::time::Instant::now();
    // A resolved copy: each binding one identity (`Id`), the tree as it is.
    let mut copy = module.clone();
    let (unresolved_mark, top_level_mark) = (Mark::new(), Mark::new());
    copy.visit_mut_with(&mut resolver(unresolved_mark, top_level_mark, false));
    let t1 = std::time::Instant::now();
    let mut inf = Inference::new(typing, rules, [SyntaxContext::empty().apply_mark(unresolved_mark)].into_iter().collect());
    inf.seeded = rules.contexts;
    copy.visit_with(&mut inf);
    let t2 = std::time::Instant::now();
    inf.link();
    let rounds = inf.solve();
    let t3 = std::time::Instant::now();
    if targets {
        let found = targets::find(&mut inf, &copy);
        (types.targets, types.member_sites) = (found.targets, found.sites);
    }
    drop(copy);
    let t4 = std::time::Instant::now();
    let before = (types.inferred.len(), types.inferred_fields.len());
    if rules != Rules::NONE {
        inf.emit(types, number_hints);
    }
    // `CHISEL_TYPES_LOG` (the back end's report, `1`: on stderr, else the file it is appended to):
    // what the inference added and what it cost.
    if let Some(log) = std::env::var_os("CHISEL_TYPES_LOG") {
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f64() * 1000.0;
        let text = format!(
            "chisel's inference: {} bindings and results, {} fields typed; {} bindings, {} functions, {} classes read, {} rounds; {:.0} ms (resolve {:.0}, walk {:.0}, fixpoint {:.0}, targets {:.0}, table {:.0})
",
            types.inferred.len() - before.0,
            types.inferred_fields.len() - before.1,
            inf.binds.len(),
            inf.fns.len(),
            inf.classes.len(),
            rounds,
            ms(t0, std::time::Instant::now()),
            ms(t0, t1),
            ms(t1, t2),
            ms(t2, t3),
            ms(t3, t4),
            ms(t4, std::time::Instant::now()),
        );
        if log == "1" {
            eprint!("{text}");
        } else if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = std::io::Write::write_all(&mut f, text.as_bytes());
        }
    }
}

impl<'t> Inference<'t> {
    fn new(typing: &'t Typing, rules: Rules, unresolved: HashSet<SyntaxContext>) -> Inference<'t> {
        Inference {
            typing,
            rules,
            unresolved,
            typed: HashSet::new(),
            binds: Vec::new(),
            bind_of: HashMap::new(),
            fns: Vec::new(),
            fn_by_addr: HashMap::new(),
            fn_of: HashMap::new(),
            classes: Vec::new(),
            class_by_pos: HashMap::new(),
            class_of: HashMap::new(),
            assigned: HashSet::new(),
            this_writes: Vec::new(),
            other_writes: Vec::new(),
            callbacks: HashMap::new(),
            fn_params: HashMap::new(),
            sites: Vec::new(),
            reads_contexts: false,
            seeded: false,
            this: This::None,
            fun: None,
            decls: Vec::new(),
            decl_ids: HashMap::new(),
            decl_ts: HashMap::new(),
            summaries: HashMap::new(),
            props: HashMap::new(),
            methods: HashMap::new(),
            chains: Vec::new(),
            shapes: Vec::new(),
            shape_ids: HashMap::new(),
            bind_t: Vec::new(),
            fn_t: Vec::new(),
            field_t: HashMap::new(),
            field_srcs: HashMap::new(),
        }
    }
}

/// The parameters nobody annotated whose functions are written where a declared type says what they
/// are called with (`infer/context.rs`), by where each one's name starts. `modules` as `receivers`
/// has them.
pub fn contexts(modules: &[&Module], unresolved: HashSet<SyntaxContext>, typing: &Typing) -> HashMap<BytePos, structs::Ty> {
    let rules = Rules::from_env();
    if !rules.contexts {
        return HashMap::new();
    }
    let t0 = std::time::Instant::now();
    let mut inf = Inference::new(typing, rules, unresolved);
    inf.reads_contexts = true;
    for m in modules {
        m.visit_with(&mut inf);
    }
    inf.link();
    let sites = inf.sites.len();
    inf.contexts(false);
    let open = inf.sites.len();
    // The receivers only the fixpoint names.
    if open > 0 {
        inf.solve();
        inf.contexts(true);
    }
    let mut out = HashMap::new();
    for b in &inf.binds {
        if let (false, Some(d)) = (b.at.is_dummy(), b.srcs.iter().find_map(|s| if let Src::Declared(d) = s { Some(*d) } else { None })) {
            out.insert(b.at, inf.decls[d as usize].clone());
        }
    }
    if std::env::var("CHISEL_TYPES_LOG").is_ok_and(|v| v == "1") {
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!("callbacks' signatures: {} parameters typed; {sites} sites, {open} open before the fixpoint, {} after; {ms:.0} ms", out.len(), inf.sites.len());
    }
    out
}

/// What the inference proves an instance of a typed class (or of a class below it; `undefined` or
/// `null` too, which a join takes away) before chisel's inliner runs (`inline::Known`): a
/// binding's every value and an array binding's elements, by the binding's identity, and a
/// receiver or an argument, by where the expression starts and ends.
#[derive(Default)]
pub struct Receivers {
    pub bindings: HashMap<Id, BytePos>,
    pub elements: HashMap<Id, BytePos>,
    pub exprs: HashMap<(BytePos, BytePos), BytePos>,
    /// What it says of each expression asked about (`probes`), by its place.
    pub probes: HashMap<(BytePos, BytePos), Probe>,
}

/// What the inference says an expression is, for the proof that a class's members are its own
/// (`inline::Program::refine`: the object a write of a name the program does not spell is made on,
/// and its key). As every type here, it follows the declarations, which TypeScript checked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Probe {
    /// A number (or `NaN`).
    Number,
    /// No object of a class of the program, nor a prototype: a string, a boolean, `undefined`, an
    /// array, a typed array, an object literal's shape, a function.
    Plain,
    /// An instance of the class (by where its node starts) or of a class below it.
    Inst(BytePos),
    /// The class itself, by where its node starts.
    Class(BytePos),
    Unknown,
}

/// The inference's walk and fixpoint over `modules` as they are, before the inliner: the
/// linker's unified identities, each binding one already (no resolver, no copy), `unresolved` the
/// free names' contexts. What it proves an instance of one of `classes` (by where each one's node
/// starts): each binding, each array binding's elements, the receiver of each member named in
/// `names` and each argument of a call or a `new` that is a member, a call or an optional chain,
/// by its place (two expressions of one place that disagree say nothing). The same rules as the
/// table's inference (`Rules::from_env`); the tree is not changed.
pub fn receivers(modules: &[&Module], unresolved: HashSet<SyntaxContext>, typing: &Typing, classes: &HashSet<BytePos>, names: &HashSet<Atom>, probes: &HashSet<(BytePos, BytePos)>) -> Receivers {
    let rules = Rules::from_env();
    if rules == Rules::NONE || classes.is_empty() {
        return Receivers::default();
    }
    let mut inf = Inference::new(typing, rules, unresolved);
    for m in modules {
        m.visit_with(&mut inf);
    }
    inf.link();
    inf.solve();
    let mut out = Receivers::default();
    let mut binds: Vec<(Id, u32)> = inf.bind_of.iter().map(|(id, b)| (id.clone(), *b)).collect();
    binds.sort_by_key(|(_, b)| *b);
    for (id, b) in binds {
        let t = inf.bind_type(b);
        if let T::Inst(c) = &t {
            if classes.contains(c) {
                out.bindings.insert(id.clone(), *c);
            }
        }
        if let T::Inst(c) = inf.elem(t) {
            if classes.contains(&c) {
                out.elements.insert(id, c);
            }
        }
    }
    let mut r = Recv { inf: &mut inf, classes, names, this: This::None, seen: HashMap::new(), probes, probed: HashMap::new() };
    for m in modules {
        m.visit_with(&mut r);
    }
    out.exprs = r.seen.into_iter().filter_map(|(at, c)| Some((at, c?))).collect();
    out.probes = r.probed;
    out
}

/// The walk of [`receivers`], `this` as the inference's walk has it.
struct Recv<'a, 't> {
    inf: &'a mut Inference<'t>,
    classes: &'a HashSet<BytePos>,
    names: &'a HashSet<Atom>,
    this: This,
    /// Each expression's class by its place (`None`: none, or two that disagree).
    seen: HashMap<(BytePos, BytePos), Option<BytePos>>,
    probes: &'a HashSet<(BytePos, BytePos)>,
    /// What the inference says of each of `probes` (two expressions of one place that disagree:
    /// `Unknown`).
    probed: HashMap<(BytePos, BytePos), Probe>,
}

impl Recv<'_, '_> {
    fn probe(&mut self, e: &Expr) {
        let s = swc_core::common::Spanned::span(e);
        if s.lo.is_dummy() || !self.probes.contains(&(s.lo, s.hi)) {
            return;
        }
        self.inf.this = self.this;
        let x = self.inf.x(e);
        let t = self.inf.ty(&x);
        let p = match t {
            T::Num => Probe::Number,
            T::Str | T::Bool | T::Nil | T::Arr(_) | T::Dense(_) | T::Typed(_) | T::Obj(_) | T::Fn(_) => Probe::Plain,
            T::Inst(c) => Probe::Inst(c),
            T::Class(c) => Probe::Class(c),
            // A union of plain members (no class, no object type, nothing undeclared).
            T::Decl(id) => {
                let v = self.inf.typing.view(&self.inf.decls[id as usize]);
                if !v.any && v.classes.is_empty() && v.objects.is_empty() && !v.other {
                    if v.num && v.arrays.is_empty() && v.typed.is_empty() && !v.str { Probe::Number } else { Probe::Plain }
                } else {
                    Probe::Unknown
                }
            }
            T::Bottom | T::Unknown => Probe::Unknown,
        };
        let at = self.probed.entry((s.lo, s.hi)).or_insert(p);
        if *at != p {
            *at = Probe::Unknown;
        }
    }

    fn note(&mut self, e: &Expr) {
        let e = match e {
            Expr::Paren(p) => {
                return self.note(&p.expr);
            }
            e => e,
        };
        if !matches!(e, Expr::Member(_) | Expr::Call(_) | Expr::OptChain(_)) {
            return;
        }
        let s = swc_core::common::Spanned::span(e);
        if s.lo.is_dummy() {
            return;
        }
        self.inf.this = self.this;
        let x = self.inf.x(e);
        let c = match self.inf.ty(&x) {
            T::Inst(c) if self.classes.contains(&c) => Some(c),
            _ => None,
        };
        let at = self.seen.entry((s.lo, s.hi)).or_insert(c);
        if *at != c {
            *at = None;
        }
    }

    fn class_body(&mut self, c: &Class) {
        let k = self.inf.class_by_pos.get(&c.span.lo).copied();
        let (inst, stat) = (k.map_or(This::None, This::Inst), k.map_or(This::None, This::Class));
        c.decorators.visit_with(self);
        c.super_class.visit_with(self);
        let saved = self.this;
        for m in &c.body {
            match m {
                ClassMember::ClassProp(p) => {
                    p.key.visit_with(self);
                    self.this = if p.is_static { stat } else { inst };
                    p.value.visit_with(self);
                }
                ClassMember::PrivateProp(p) => {
                    self.this = if p.is_static { stat } else { inst };
                    p.value.visit_with(self);
                }
                ClassMember::Method(m) => {
                    m.key.visit_with(self);
                    self.this = if m.is_static { stat } else { inst };
                    m.function.params.visit_with(self);
                    m.function.body.visit_with(self);
                }
                ClassMember::PrivateMethod(m) => {
                    self.this = if m.is_static { stat } else { inst };
                    m.function.params.visit_with(self);
                    m.function.body.visit_with(self);
                }
                ClassMember::Constructor(ctor) => {
                    self.this = inst;
                    ctor.params.visit_with(self);
                    ctor.body.visit_with(self);
                }
                ClassMember::StaticBlock(b) => {
                    self.this = stat;
                    b.body.visit_with(self);
                }
                other => other.visit_children_with(self),
            }
            self.this = saved;
        }
    }
}

impl Visit for Recv<'_, '_> {
    fn visit_expr(&mut self, e: &Expr) {
        if !self.probes.is_empty() {
            self.probe(e);
        }
        e.visit_children_with(self);
    }
    fn visit_class(&mut self, c: &Class) {
        self.class_body(c);
    }
    fn visit_function(&mut self, f: &Function) {
        let saved = std::mem::replace(&mut self.this, This::None);
        f.visit_children_with(self);
        self.this = saved;
    }
    fn visit_getter_prop(&mut self, g: &GetterProp) {
        let saved = std::mem::replace(&mut self.this, This::None);
        g.visit_children_with(self);
        self.this = saved;
    }
    fn visit_setter_prop(&mut self, s: &SetterProp) {
        let saved = std::mem::replace(&mut self.this, This::None);
        s.visit_children_with(self);
        self.this = saved;
    }
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        if matches!(&m.prop, MemberProp::Ident(n) if self.names.contains(&n.sym)) {
            self.note(&m.obj);
        }
        m.visit_children_with(self);
    }
    fn visit_call_expr(&mut self, c: &CallExpr) {
        for a in c.args.iter().filter(|a| a.spread.is_none()) {
            self.note(&a.expr);
        }
        c.visit_children_with(self);
    }
    fn visit_new_expr(&mut self, n: &NewExpr) {
        for a in n.args.iter().flatten().filter(|a| a.spread.is_none()) {
            self.note(&a.expr);
        }
        n.visit_children_with(self);
    }
}

// ---- the walk: bindings, functions, classes and what flows into them ----------------------------

impl Inference<'_> {
    /// What the inference keeps of `e` (where `this` is the walk's).
    fn x(&self, e: &Expr) -> X {
        self.xd(e, 0)
    }

    /// `x` at depth `d`: deeper than a program's own expressions go (a generated table's), a value
    /// is anything.
    fn xd(&self, e: &Expr, d: usize) -> X {
        if d > 48 {
            return X::Unknown;
        }
        let x = |e: &Expr| self.xd(e, d + 1);
        let b = |e: &Expr| Box::new(self.xd(e, d + 1));
        match e {
            Expr::Lit(Lit::Num(_)) => X::Num,
            Expr::Lit(Lit::Str(_)) | Expr::Tpl(_) => X::Str,
            Expr::Lit(Lit::Bool(_)) => X::Bool,
            Expr::Lit(Lit::Null(_)) => X::Nil,
            Expr::Paren(p) => x(&p.expr),
            Expr::Ident(id) => X::Ident(id.to_id()),
            Expr::This(_) => X::This(self.this),
            Expr::Array(a) => {
                let mut els: Vec<(bool, X)> = Vec::new();
                let mut seen: HashSet<(bool, X)> = HashSet::new();
                for el in &a.elems {
                    let x = match el {
                        None => (false, X::Nil),
                        Some(ExprOrSpread { spread, expr }) => (spread.is_some(), x(expr)),
                    };
                    if seen.insert(x.clone()) {
                        els.push(x);
                    }
                }
                X::Arr(els)
            }
            Expr::Object(o) => {
                let mut props: Vec<(Atom, X)> = Vec::new();
                for p in &o.props {
                    let PropOrSpread::Prop(p) = p else { return X::Unknown };
                    let (name, x) = match &**p {
                        Prop::KeyValue(kv) => match prop_name(&kv.key) {
                            Some(n) => (n, x(&kv.value)),
                            None => return X::Unknown,
                        },
                        Prop::Shorthand(id) => (id.sym.clone(), X::Ident(id.to_id())),
                        Prop::Method(m) => match prop_name(&m.key) {
                            Some(n) => (n, X::Fn(&*m.function as *const Function as usize)),
                            None => return X::Unknown,
                        },
                        // An accessor is no data property: the shape says nothing of it.
                        _ => return X::Unknown,
                    };
                    match props.iter_mut().find(|(n, _)| *n == name) {
                        Some(q) => q.1 = x,
                        None => props.push((name, x)),
                    }
                }
                X::Obj(props)
            }
            Expr::Fn(f) => X::Fn(&*f.function as *const Function as usize),
            Expr::Arrow(a) => X::Fn(a as *const ArrowExpr as usize),
            Expr::Class(c) => X::Class(c.class.span.lo),
            Expr::Unary(u) => match u.op {
                UnaryOp::Plus => X::Num,
                UnaryOp::Minus | UnaryOp::Tilde => X::NumOf(b(&u.arg)),
                UnaryOp::Bang | UnaryOp::Delete => X::Bool,
                UnaryOp::TypeOf => X::Str,
                UnaryOp::Void => X::Nil,
            },
            Expr::Update(_) => X::Num,
            Expr::Bin(e) => {
                use BinaryOp::*;
                match e.op {
                    Add => X::Add(b(&e.left), b(&e.right)),
                    Sub | Mul | Div | Mod | Exp | BitOr | BitAnd | BitXor | LShift | RShift => X::Arith(b(&e.left), b(&e.right)),
                    ZeroFillRShift => X::Num,
                    EqEq | NotEq | EqEqEq | NotEqEq | Lt | LtEq | Gt | GtEq | In | InstanceOf => X::Bool,
                    LogicalAnd | LogicalOr | NullishCoalescing => X::Join(b(&e.left), b(&e.right)),
                }
            }
            Expr::Assign(a) if a.op == AssignOp::Assign => x(&a.right),
            Expr::Cond(c) => X::Join(b(&c.cons), b(&c.alt)),
            Expr::Seq(s) => x(s.exprs.last().unwrap()),
            Expr::Member(m) => self.member_x(&m.obj, &m.prop, d),
            Expr::OptChain(o) => match &*o.base {
                OptChainBase::Member(m) => self.member_x(&m.obj, &m.prop, d),
                OptChainBase::Call(c) => X::Call(b(&c.callee), c.args.first().filter(|a| a.spread.is_none()).map(|a| b(&a.expr))),
            },
            Expr::Call(c) => match &c.callee {
                Callee::Expr(f) => X::Call(b(f), c.args.first().filter(|a| a.spread.is_none()).map(|a| b(&a.expr))),
                _ => X::Unknown,
            },
            Expr::New(n) => X::New(b(&n.callee)),
            _ => X::Unknown,
        }
    }

    fn member_x(&self, obj: &Expr, prop: &MemberProp, d: usize) -> X {
        let o = || Box::new(self.xd(obj, d + 1));
        match prop {
            MemberProp::Ident(i) => X::Member(o(), i.sym.clone()),
            MemberProp::Computed(c) => match &*c.expr {
                Expr::Lit(Lit::Str(s)) => match s.value.as_str() {
                    Some(n) => X::Member(o(), Atom::from(n)),
                    None => X::Unknown,
                },
                _ => X::Index(o()),
            },
            MemberProp::PrivateName(_) => X::Unknown,
        }
    }

    fn bind(&mut self, id: Id) -> u32 {
        if let Some(b) = self.bind_of.get(&id) {
            return *b;
        }
        let b = self.binds.len() as u32;
        self.binds.push(Bind { at: BytePos::DUMMY, declared: None, srcs: Vec::new(), made: Made::Var });
        self.bind_of.insert(id, b);
        b
    }

    /// A binding declared by `b`, with what flows into it there.
    fn declare(&mut self, b: &BindingIdent, made: Made, src: Option<Src>) {
        let i = self.bind(b.id.to_id()) as usize;
        if self.binds[i].at.is_dummy() && !b.id.span.lo.is_dummy() {
            self.binds[i].at = b.id.span.lo;
            self.binds[i].made = made;
            let declared = self.typing.binding(b.id.span.lo);
            self.binds[i].declared = declared.map(|t| self.intern(t));
        }
        if let Some(s) = src {
            self.binds[i].srcs.push(s);
        }
    }

    /// The bindings of a pattern, each with what flows into it from `src` (a value destructured:
    /// its property or its element; anything deeper).
    fn pattern(&mut self, p: &Pat, made: Made, src: Option<Src>) {
        match p {
            Pat::Ident(b) => self.declare(b, made, src),
            Pat::Assign(a) => {
                if let Pat::Ident(b) = &*a.left {
                    let d = self.x(&a.right);
                    self.declare(b, made, Some(Src::Of(d)));
                }
                self.pattern(&a.left, made, src);
                a.right.visit_with(self);
            }
            Pat::Object(o) => {
                for prop in &o.props {
                    match prop {
                        ObjectPatProp::KeyValue(kv) => {
                            let s = match (&src, prop_name(&kv.key)) {
                                (Some(Src::Of(e)), Some(k)) => Some(Src::Prop(e.clone(), k)),
                                (None, _) => None,
                                _ => Some(Src::Unknown),
                            };
                            kv.key.visit_with(self);
                            self.pattern(&kv.value, Made::Pattern, s);
                        }
                        ObjectPatProp::Assign(a) => {
                            let s = match &src {
                                Some(Src::Of(e)) => Some(Src::Prop(e.clone(), a.key.id.sym.clone())),
                                None => None,
                                _ => Some(Src::Unknown),
                            };
                            self.declare(&a.key, Made::Pattern, s);
                            if let Some(v) = &a.value {
                                let d = self.x(v);
                                self.declare(&a.key, Made::Pattern, Some(Src::Of(d)));
                                v.visit_with(self);
                            }
                        }
                        ObjectPatProp::Rest(r) => self.pattern(&r.arg, Made::Pattern, src.as_ref().map(|_| Src::Unknown)),
                    }
                }
            }
            Pat::Array(a) => {
                for e in a.elems.iter().flatten() {
                    let s = match (&src, e) {
                        (_, Pat::Rest(_)) => src.as_ref().map(|_| Src::Unknown),
                        (Some(Src::Of(x)), _) => Some(Src::Elem(x.clone())),
                        (None, _) => None,
                        _ => Some(Src::Unknown),
                    };
                    self.pattern(e, Made::Pattern, s);
                }
            }
            Pat::Rest(r) => self.pattern(&r.arg, made, src.as_ref().map(|_| Src::Unknown)),
            Pat::Expr(e) => e.visit_with(self),
            Pat::Invalid(_) => {}
        }
    }

    /// A function made here: its result's place, its body walked with `this` (its own, or
    /// `None` where whatever calls it says), its parameters what a callback is called with or
    /// anything. Its index.
    fn function(&mut self, f: &Function, this: This) -> u32 {
        let i = self.fns.len() as u32;
        let at = f.span.lo;
        let declared = if at.is_dummy() { None } else { self.typing.result(at).map(|t| self.intern(t)) };
        self.fns.push(Fun { at, declared, returns: Vec::new(), plain: !f.is_async && !f.is_generator });
        let addr = f as *const Function as usize;
        self.fn_by_addr.insert(addr, i);
        let (saved_this, saved_fun) = (self.this, self.fun);
        self.this = this;
        self.fun = Some(i);
        let cb = self.callbacks.remove(&addr);
        for (k, p) in f.params.iter().enumerate() {
            self.param(&p.pat, k, &cb, addr);
            p.decorators.visit_with(self);
        }
        if let Some(body) = &f.body {
            body.visit_with(self);
        }
        self.this = saved_this;
        self.fun = saved_fun;
        i
    }

    /// A function's `k`th parameter: its annotation's type, what a callback is called with, or
    /// anything.
    fn param(&mut self, p: &Pat, k: usize, cb: &Option<(X, [Option<bool>; 3])>, addr: usize) {
        let src = match cb.as_ref().and_then(|(recv, ps)| Some((recv, ps.get(k).copied().flatten()?))) {
            Some((recv, true)) => Src::Elem(recv.clone()),
            Some((recv, false)) => Src::Index(recv.clone()),
            None => Src::Unknown,
        };
        // What its signature says, read before the inliner (`contexts`).
        let typed = match p {
            Pat::Ident(b) if self.seeded && cb.is_none() => self.typing.contexts.get(&b.id.span.lo).cloned(),
            _ => None,
        };
        let (src, made) = match typed {
            Some(t) => (Src::Declared(self.intern(t)), Made::Context),
            None => (src, if cb.is_some() { Made::Callback } else { Made::Param }),
        };
        match p {
            Pat::Ident(b) => {
                self.declare(b, made, Some(src));
                if self.reads_contexts {
                    let i = self.bind(b.id.to_id());
                    self.fn_params.entry(addr).or_default().push((k, i));
                }
            }
            _ => self.pattern(p, made, Some(Src::Unknown)),
        }
    }

    fn class(&mut self, c: &Class, name: Option<&Ident>) {
        let k = self.classes.len() as u32;
        let pos = c.span.lo;
        let fields = if pos.is_dummy() { Vec::new() } else { self.typing.class_fields(pos).unwrap_or_default() };
        let declared: HashMap<Atom, Option<u32>> = fields.into_iter().map(|(n, t, _)| (Atom::from(n), t.map(|t| self.intern(t)))).collect();
        let sup = c.super_class.as_deref().map(|e| self.x(e));
        self.classes.push(ClassInfo { pos, sup, base: None, fields: HashMap::new(), declared, getters: HashMap::new(), setters: HashSet::new(), methods: HashMap::new(), statics: HashMap::new() });
        if !pos.is_dummy() {
            self.class_by_pos.insert(pos, k);
        }
        if let Some(n) = name {
            self.class_of.insert(n.to_id(), k);
        }
        c.decorators.visit_with(self);
        c.super_class.visit_with(self);
        let saved = self.this;
        for m in &c.body {
            match m {
                ClassMember::ClassProp(p) => {
                    p.key.visit_with(self);
                    self.this = if p.is_static { This::Class(k) } else { This::Inst(k) };
                    if !p.is_static && !p.declare && !p.is_abstract {
                        if let Some(n) = prop_name(&p.key) {
                            let init = p.value.as_deref().map(|v| self.x(v));
                            self.classes[k as usize].fields.insert(n, init);
                        }
                    }
                    p.value.visit_with(self);
                    self.this = saved;
                }
                ClassMember::Method(m) => {
                    m.key.visit_with(self);
                    let f = self.function(&m.function, if m.is_static { This::Class(k) } else { This::Inst(k) });
                    if let Some(n) = prop_name(&m.key) {
                        let class = &mut self.classes[k as usize];
                        match (m.is_static, m.kind) {
                            (false, MethodKind::Method) => _ = class.methods.insert(n, f),
                            (false, MethodKind::Getter) => _ = class.getters.insert(n, f),
                            (false, MethodKind::Setter) => _ = class.setters.insert(n),
                            (true, MethodKind::Method) => _ = class.statics.insert(n, f),
                            _ => {}
                        }
                    }
                }
                ClassMember::Constructor(ctor) => {
                    let i = self.fns.len() as u32;
                    self.fns.push(Fun { at: BytePos::DUMMY, declared: None, returns: Vec::new(), plain: false });
                    let saved_fun = self.fun;
                    self.this = This::Inst(k);
                    self.fun = Some(i);
                    for p in &ctor.params {
                        match p {
                            ParamOrTsParamProp::Param(p) => self.param(&p.pat, 0, &None, 0),
                            ParamOrTsParamProp::TsParamProp(p) => p.visit_with(self),
                        }
                    }
                    ctor.body.visit_with(self);
                    self.this = saved;
                    self.fun = saved_fun;
                }
                ClassMember::PrivateMethod(m) => {
                    self.function(&m.function, if m.is_static { This::Class(k) } else { This::Inst(k) });
                }
                ClassMember::PrivateProp(p) => {
                    self.this = if p.is_static { This::Class(k) } else { This::Inst(k) };
                    p.value.visit_with(self);
                    self.this = saved;
                }
                ClassMember::StaticBlock(b) => {
                    self.this = This::Class(k);
                    b.body.visit_with(self);
                    self.this = saved;
                }
                m => m.visit_children_with(self),
            }
        }
    }

    /// A member write `o.f op= v` (`src` what flows in).
    fn member_write(&mut self, obj: &Expr, prop: &MemberProp, src: Src) {
        let MemberProp::Ident(f) = prop else { return };
        match (obj, self.this) {
            (Expr::This(_), This::Inst(k)) => self.this_writes.push((k, f.sym.clone(), src)),
            (Expr::This(_), _) => {}
            (o, _) => {
                let o = self.x(o);
                self.other_writes.push((o, f.sym.clone(), src));
            }
        }
    }
}

impl Visit for Inference<'_> {
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        let src = match &d.init {
            Some(e) => Src::Of(self.x(e)),
            None => Src::Of(X::Nil),
        };
        self.pattern(&d.name, Made::Var, Some(src));
        if let (Pat::Ident(b), Some(e)) = (&d.name, &d.init) {
            self.stored(|x| context::Site::Binding(b.id.span.lo, x), e);
        }
        d.init.visit_with(self);
    }

    fn visit_for_of_stmt(&mut self, s: &ForOfStmt) {
        let src = if self.rules.loops { Src::Elem(self.x(&s.right)) } else { Src::Unknown };
        match &s.left {
            ForHead::VarDecl(v) => {
                for d in &v.decls {
                    match &d.name {
                        Pat::Ident(b) => self.declare(b, Made::ForOf, Some(src.clone())),
                        p => self.pattern(p, Made::Pattern, Some(Src::Unknown)),
                    }
                }
            }
            ForHead::Pat(p) => match &**p {
                Pat::Ident(b) => {
                    let i = self.bind(b.id.to_id()) as usize;
                    self.binds[i].srcs.push(src);
                }
                p => self.pattern(p, Made::Pattern, Some(Src::Unknown)),
            },
            ForHead::UsingDecl(u) => u.visit_with(self),
        }
        s.right.visit_with(self);
        s.body.visit_with(self);
    }

    fn visit_for_in_stmt(&mut self, s: &ForInStmt) {
        match &s.left {
            ForHead::VarDecl(v) => {
                for d in &v.decls {
                    self.pattern(&d.name, Made::Var, Some(Src::Str));
                }
            }
            ForHead::Pat(p) => self.pattern(p, Made::Var, Some(Src::Str)),
            ForHead::UsingDecl(u) => u.visit_with(self),
        }
        s.right.visit_with(self);
        s.body.visit_with(self);
    }

    fn visit_catch_clause(&mut self, c: &CatchClause) {
        if let Some(p) = &c.param {
            self.pattern(p, Made::Var, Some(Src::Unknown));
        }
        c.body.visit_with(self);
    }

    fn visit_fn_decl(&mut self, d: &FnDecl) {
        let f = self.function(&d.function, This::None);
        self.fn_of.insert(d.ident.to_id(), f);
    }

    fn visit_fn_expr(&mut self, e: &FnExpr) {
        let f = self.function(&e.function, This::None);
        if let Some(id) = &e.ident {
            self.fn_of.insert(id.to_id(), f);
        }
    }

    /// An object literal's method: `this` is whatever calls it.
    fn visit_function(&mut self, f: &Function) {
        self.function(f, This::None);
    }

    /// An object literal's accessors: their `return`s are no other function's.
    fn visit_getter_prop(&mut self, g: &GetterProp) {
        let (this, fun) = (self.this, self.fun);
        (self.this, self.fun) = (This::None, None);
        g.visit_children_with(self);
        (self.this, self.fun) = (this, fun);
    }

    fn visit_setter_prop(&mut self, s: &SetterProp) {
        let (this, fun) = (self.this, self.fun);
        (self.this, self.fun) = (This::None, None);
        s.visit_children_with(self);
        (self.this, self.fun) = (this, fun);
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        let i = self.fns.len() as u32;
        let at = a.span.lo;
        let declared = if at.is_dummy() { None } else { self.typing.result(at).map(|t| self.intern(t)) };
        self.fns.push(Fun { at, declared, returns: Vec::new(), plain: !a.is_async && !a.is_generator });
        let addr = a as *const ArrowExpr as usize;
        self.fn_by_addr.insert(addr, i);
        let saved_fun = self.fun;
        self.fun = Some(i);
        let cb = self.callbacks.remove(&addr);
        for (k, p) in a.params.iter().enumerate() {
            self.param(p, k, &cb, addr);
        }
        match &*a.body {
            ArrowFunctionBody::Expr(e) => {
                let x = self.x(e);
                self.fns[i as usize].returns.push(x);
                e.visit_with(self);
            }
            ArrowFunctionBody::FunctionBody(b) => b.visit_with(self),
        }
        self.fun = saved_fun;
    }

    fn visit_return_stmt(&mut self, r: &ReturnStmt) {
        if let Some(f) = self.fun {
            let x = r.arg.as_deref().map_or(X::Nil, |e| self.x(e));
            self.fns[f as usize].returns.push(x);
        }
        r.arg.visit_with(self);
    }

    fn visit_class_decl(&mut self, d: &ClassDecl) {
        self.class(&d.class, Some(&d.ident));
    }

    fn visit_class_expr(&mut self, e: &ClassExpr) {
        self.class(&e.class, e.ident.as_ref());
    }

    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        let src = match a.op {
            AssignOp::Assign | AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => Src::Of(self.x(&a.right)),
            AssignOp::AddAssign => Src::Add(self.x(&a.right)),
            _ => Src::Num,
        };
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                let i = self.bind(b.id.to_id()) as usize;
                self.binds[i].srcs.push(src);
                self.assigned.insert(b.id.to_id());
            }
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) => {
                self.member_write(&m.obj, &m.prop, src);
                let to = self.member_x(&m.obj, &m.prop, 0);
                self.stored(|x| context::Site::Place(to, x), &a.right);
                m.obj.visit_with(self);
                m.prop.visit_with(self);
            }
            AssignTarget::Pat(p) => {
                // A destructuring assignment: each name it writes may be anything.
                struct Names<'b, 't>(&'b mut Inference<'t>);
                impl Visit for Names<'_, '_> {
                    fn visit_binding_ident(&mut self, b: &BindingIdent) {
                        let i = self.0.bind(b.id.to_id()) as usize;
                        self.0.binds[i].srcs.push(Src::Unknown);
                        self.0.assigned.insert(b.id.to_id());
                    }
                    fn visit_expr(&mut self, _: &Expr) {}
                }
                p.visit_with(&mut Names(self));
                p.visit_children_with(self);
            }
            t => t.visit_children_with(self),
        }
        a.right.visit_with(self);
    }

    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        match &*u.arg {
            Expr::Ident(id) => {
                let i = self.bind(id.to_id()) as usize;
                self.binds[i].srcs.push(Src::Num);
                self.assigned.insert(id.to_id());
            }
            Expr::Member(m) => self.member_write(&m.obj, &m.prop, Src::Num),
            _ => {}
        }
        u.arg.visit_with(self);
    }

    fn visit_call_expr(&mut self, c: &CallExpr) {
        // An array method's callback: its parameters are the receiver's elements and indices.
        let method = match &c.callee {
            Callee::Expr(callee) => match &**callee {
                Expr::Member(m) => match &m.prop {
                    MemberProp::Ident(name) => callback_params(&name.sym).map(|ps| (&m.obj, ps)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        if let (true, Some((obj, ps)), Some(first)) = (self.rules.loops, method, c.args.first().filter(|a| a.spread.is_none())) {
            let addr = match &*first.expr {
                Expr::Arrow(a) => Some(a as *const ArrowExpr as usize),
                Expr::Fn(f) => Some(&*f.function as *const Function as usize),
                _ => None,
            };
            if let Some(addr) = addr {
                let recv = self.x(obj);
                self.callbacks.insert(addr, (recv, ps));
            }
        }
        if let Callee::Expr(callee) = &c.callee {
            self.call_site(callee, &c.args, false);
        }
        c.visit_children_with(self);
    }

    /// (A call under `?.`.)
    fn visit_opt_call(&mut self, c: &OptCall) {
        self.call_site(&c.callee, &c.args, false);
        c.visit_children_with(self);
    }

    fn visit_new_expr(&mut self, n: &NewExpr) {
        self.call_site(&n.callee, n.args.as_deref().unwrap_or_default(), true);
        n.visit_children_with(self);
    }
}

// ---- types: joins, declared types, values ---------------------------------------------------------

impl Inference<'_> {
    /// The classes `k` extends, `k` first.
    fn chain(&self, k: u32) -> Vec<u32> {
        if let Some(c) = self.chains.get(k as usize) {
            return c.clone();
        }
        let mut out = vec![k];
        while out.len() < 32 {
            match self.classes[*out.last().unwrap() as usize].base {
                Some(b) if !out.contains(&b) => out.push(b),
                _ => break,
            }
        }
        out
    }

    fn join(&mut self, a: T, b: T) -> T {
        match (a, b) {
            (a, b) if a == b => a,
            (T::Bottom, x) | (x, T::Bottom) => x,
            (T::Unknown, _) | (_, T::Unknown) => T::Unknown,
            (T::Nil, x) | (x, T::Nil) => x,
            (T::Arr(x), T::Arr(y)) => {
                let e = self.join(*x, *y);
                T::Arr(Box::new(e))
            }
            (T::Inst(a), T::Inst(b)) => match (self.class_by_pos.get(&a), self.class_by_pos.get(&b)) {
                // Their nearest common class.
                (Some(&ka), Some(&kb)) => {
                    let up = self.chain(kb);
                    self.chain(ka).into_iter().find(|k| up.contains(k)).map_or(T::Unknown, |k| T::Inst(self.classes[k as usize].pos))
                }
                _ => T::Unknown,
            },
            (T::Obj(x), T::Obj(y)) => {
                let (sx, sy) = (self.shapes[x as usize].clone(), self.shapes[y as usize].clone());
                if sx.len() != sy.len() || sx.iter().zip(&sy).any(|((n, _), (m, _))| n != m) {
                    return T::Unknown;
                }
                let props = sx.into_iter().zip(sy).map(|((n, a), (_, b))| (n, self.join(a, b))).collect();
                self.shape(props)
            }
            _ => T::Unknown,
        }
    }

    fn shape(&mut self, props: Vec<(Atom, T)>) -> T {
        if let Some(i) = self.shape_ids.get(&props) {
            return T::Obj(*i);
        }
        let i = self.shapes.len() as u32;
        self.shapes.push(props.clone());
        self.shape_ids.insert(props, i);
        T::Obj(i)
    }

    /// What the inference reads of the declared type `id`.
    fn summary(&mut self, id: u32) -> std::rc::Rc<Summary> {
        if let Some(s) = self.summaries.get(&id) {
            return s.clone();
        }
        let v = self.typing.view(&self.decls[id as usize]);
        let kinds = v.classes.len() + v.objects.len() + v.arrays.len() + v.typed.len() + v.num as usize + v.str as usize + v.other as usize + v.map as usize;
        let array = (v.arrays.len() == 1).then(|| self.intern(v.arrays[0].clone()));
        let s = std::rc::Rc::new(Summary {
            any: v.any,
            kinds,
            class: (v.classes.len() == 1).then(|| v.classes[0]),
            object: (v.objects.len() == 1).then(|| v.objects[0].clone()),
            array,
            typed: v.typed.len() == 1,
            length: !v.any && v.classes.is_empty() && v.objects.is_empty() && !v.other && !v.num && (!v.arrays.is_empty() || !v.typed.is_empty() || v.str),
        });
        self.summaries.insert(id, s.clone());
        s
    }

    /// A declared type's index in `decls` (one for the types written alike in a module).
    fn intern(&mut self, t: structs::Ty) -> u32 {
        let key = t.key();
        if let Some(i) = self.decl_ids.get(&key) {
            return *i;
        }
        let i = self.decls.len() as u32;
        self.decls.push(t);
        self.decl_ids.insert(key, i);
        i
    }

    /// A declared type, as the inference sees it.
    fn of_decl(&mut self, t: &structs::Ty) -> T {
        let id = self.intern(t.clone());
        self.decl_t(id)
    }

    /// The declared type `id`, as the inference sees it.
    fn decl_t(&mut self, id: u32) -> T {
        if let Some(t) = self.decl_ts.get(&id) {
            return t.clone();
        }
        // A recursive type reads itself as a declared one meanwhile.
        self.decl_ts.insert(id, T::Decl(id));
        let v = self.typing.view(&self.decls[id as usize]);
        let kinds = v.classes.len() + v.objects.len() + v.arrays.len() + v.typed.len() + v.num as usize + v.str as usize + v.other as usize + v.map as usize;
        let out = if v.any {
            T::Unknown
        } else if kinds == 0 {
            if v.nil { T::Nil } else { T::Unknown }
        } else if kinds > 1 {
            // A union: its hint is what an annotation's rules say (`Typing::hint`).
            T::Decl(id)
        } else if let Some(c) = v.classes.first() {
            T::Inst(*c)
        } else if v.num {
            T::Num
        } else if v.str {
            T::Str
        } else if let Some(e) = v.arrays.first() {
            match self.typing.hint(&self.decls[id as usize], &HashSet::new(), &HashSet::new(), false) {
                Some(Hint::Dense(k)) => T::Dense(k),
                _ => {
                    let e = self.of_decl(e);
                    T::Arr(Box::new(e))
                }
            }
        } else if let Some(k) = v.typed.first() {
            T::Typed(*k)
        } else if !v.objects.is_empty() || v.map {
            T::Decl(id)
        } else {
            // A boolean, a literal type, a function type, a tuple.
            T::Unknown
        };
        self.decl_ts.insert(id, out.clone());
        out
    }

    fn global<'x>(&self, x: &'x X) -> Option<&'x str> {
        match x {
            X::Ident(id) if self.unresolved.contains(&id.1) => Some(id.0.as_str()),
            _ => None,
        }
    }

    /// What `x` is.
    fn ty(&mut self, x: &X) -> T {
        if !self.rules.locals {
            return T::Unknown;
        }
        match x {
            X::Num => T::Num,
            X::Str => T::Str,
            X::Bool => T::Bool,
            X::Nil => T::Nil,
            X::Unknown => T::Unknown,
            X::Ident(id) => self.ident(id),
            X::This(This::Inst(k)) => T::Inst(self.classes[*k as usize].pos),
            X::This(This::Class(k)) => T::Class(self.classes[*k as usize].pos),
            X::This(This::None) => T::Unknown,
            X::Arr(els) => {
                let mut t = T::Bottom;
                for (spread, e) in els {
                    let x = self.ty(e);
                    let x = if *spread { self.elem(x) } else { x };
                    t = self.join(t, x);
                }
                T::Arr(Box::new(t))
            }
            X::Obj(props) => {
                if !self.rules.objects {
                    return T::Unknown;
                }
                let props: Vec<(Atom, T)> = props.iter().map(|(n, x)| (n.clone(), self.ty(x))).collect();
                self.shape(props)
            }
            X::Fn(addr) => self.fn_by_addr.get(addr).map_or(T::Unknown, |i| T::Fn(*i)),
            X::Class(pos) => if self.class_by_pos.contains_key(pos) { T::Class(*pos) } else { T::Unknown },
            X::NumOf(a) => match self.ty(a) {
                T::Num => T::Num,
                T::Bottom => T::Bottom,
                _ => T::Unknown,
            },
            X::Add(a, b) => {
                let (a, b) = (self.ty(a), self.ty(b));
                add(&a, &b)
            }
            X::Arith(a, b) => match (self.ty(a), self.ty(b)) {
                (T::Num, T::Num) => T::Num,
                (T::Bottom, T::Num | T::Bottom) | (T::Num, T::Bottom) => T::Bottom,
                _ => T::Unknown,
            },
            X::Join(a, b) => {
                let (a, b) = (self.ty(a), self.ty(b));
                self.join(a, b)
            }
            X::Member(o, name) => {
                // `Math`'s constants (its functions are functions).
                if self.global(o) == Some("Math") {
                    let constant = matches!(name.as_str(), "PI" | "E" | "LN2" | "LN10" | "LOG2E" | "LOG10E" | "SQRT1_2" | "SQRT2");
                    return if self.rules.builtins && constant { T::Num } else { T::Unknown };
                }
                let t = self.ty(o);
                self.named(t, name)
            }
            X::Index(o) => {
                let t = self.ty(o);
                self.elem(t)
            }
            X::Call(callee, first) => self.call(callee, first.as_deref()),
            X::New(callee) => {
                if let Some(g) = self.global(callee) {
                    return match TypedArray::of_name(g) {
                        Some(k) => T::Typed(k),
                        None if g == "Array" && self.rules.builtins => T::Arr(Box::new(T::Unknown)),
                        None => T::Unknown,
                    };
                }
                match self.ty(callee) {
                    T::Class(c) => T::Inst(c),
                    T::Bottom => T::Bottom,
                    _ => T::Unknown,
                }
            }
        }
    }

    fn ident(&mut self, id: &Id) -> T {
        if self.unresolved.contains(&id.1) {
            return match id.0.as_str() {
                "undefined" => T::Nil,
                "NaN" | "Infinity" if self.rules.builtins => T::Num,
                _ => T::Unknown,
            };
        }
        if let Some(f) = self.fn_of.get(id) {
            return if self.assigned.contains(id) { T::Unknown } else { T::Fn(*f) };
        }
        if let Some(k) = self.class_of.get(id) {
            return if self.assigned.contains(id) { T::Unknown } else { T::Class(self.classes[*k as usize].pos) };
        }
        match self.bind_of.get(id) {
            Some(b) => self.bind_type(*b),
            None => T::Unknown,
        }
    }

    /// A binding's type: its declaration's, or what the fixpoint has so far.
    fn bind_type(&mut self, b: u32) -> T {
        if let Some(d) = self.binds[b as usize].declared {
            return if self.rules.members { self.decl_t(d) } else { T::Unknown };
        }
        self.bind_t.get(b as usize).cloned().unwrap_or(T::Bottom)
    }

    /// The element of what is `t`.
    fn elem(&mut self, t: T) -> T {
        match t {
            T::Bottom => T::Bottom,
            T::Arr(e) => *e,
            T::Typed(_) | T::Dense(_) => T::Num,
            T::Str => T::Str,
            T::Decl(id) if self.rules.members => {
                let s = self.summary(id);
                if s.any || s.kinds != 1 {
                    return T::Unknown;
                }
                match (s.array, s.typed) {
                    (Some(e), _) => self.decl_t(e),
                    (None, true) => T::Num,
                    _ => T::Unknown,
                }
            }
            _ => T::Unknown,
        }
    }

    /// The property `name` of what is `t`.
    fn named(&mut self, t: T, name: &Atom) -> T {
        match t {
            T::Bottom => T::Bottom,
            T::Arr(_) | T::Dense(_) | T::Typed(_) | T::Str if &**name == "length" => {
                if self.rules.builtins { T::Num } else { T::Unknown }
            }
            T::Inst(c) => match self.class_by_pos.get(&c) {
                Some(&k) => self.instance_member(k, name),
                None => T::Unknown,
            },
            T::Class(c) if self.rules.members => match self.class_by_pos.get(&c).copied() {
                Some(k) => self.chain(k).into_iter().find_map(|k| self.classes[k as usize].statics.get(name).copied()).map_or(T::Unknown, T::Fn),
                None => T::Unknown,
            },
            T::Decl(id) if self.rules.members => {
                let s = self.summary(id);
                if &**name == "length" && s.length {
                    return if self.rules.builtins { T::Num } else { T::Unknown };
                }
                if s.any || s.kinds != 1 {
                    return T::Unknown;
                }
                if let Some(c) = s.class {
                    return match self.class_by_pos.get(&c) {
                        Some(&k) => self.instance_member(k, name),
                        None => T::Unknown,
                    };
                }
                let Some(o) = &s.object else { return T::Unknown };
                if let Some(t) = self.props.get(&(id, name.clone())) {
                    return t.clone();
                }
                let t = match self.typing.prop(o, name) {
                    Some(p) => self.of_decl(&p),
                    None => T::Unknown,
                };
                self.props.insert((id, name.clone()), t.clone());
                t
            }
            T::Obj(s) => self.shapes[s as usize].iter().find(|(n, _)| n == name).map_or(T::Unknown, |(_, t)| t.clone()),
            _ => T::Unknown,
        }
    }

    /// What a call of the method `name` of the declared object type `id` gives (a method signature's
    /// declared result), where the type is one object type that declares it.
    fn decl_method(&mut self, id: u32, name: &Atom) -> Option<T> {
        if let Some(t) = self.methods.get(&(id, name.clone())) {
            return Some(t.clone()).filter(|t| *t != T::Bottom);
        }
        let s = self.summary(id);
        let t = match (&s.object, s.kinds) {
            (Some(o), 1) if !s.any => self.typing.method(o, name).map(|r| self.of_decl(&r)),
            _ => None,
        };
        // (`Bottom`: no such method, remembered.)
        self.methods.insert((id, name.clone()), t.clone().unwrap_or(T::Bottom));
        t
    }

    /// The member `name` of an instance of the class `k`: a field's type, a getter's result, a
    /// method (searching the classes it extends; the first that has the name answers).
    fn instance_member(&mut self, k: u32, name: &Atom) -> T {
        for c in self.chain(k) {
            let class = &self.classes[c as usize];
            if let Some(d) = class.declared.get(name) {
                return match *d {
                    Some(t) if self.rules.members => self.decl_t(t),
                    Some(_) => T::Unknown,
                    None => self.field_type(c, name),
                };
            }
            if class.fields.contains_key(name) {
                return self.field_type(c, name);
            }
            if let Some(g) = class.getters.get(name).copied() {
                return self.result(g);
            }
            if let Some(m) = class.methods.get(name).copied() {
                return if self.rules.members { T::Fn(m) } else { T::Unknown };
            }
            if class.setters.contains(name) {
                return T::Unknown;
            }
        }
        // No class of the chain has the name, or the chain leaves the bundle's classes
        // (`extends mixin(…)`).
        T::Unknown
    }

    fn field_type(&mut self, c: u32, name: &Atom) -> T {
        if !self.rules.fields {
            return T::Unknown;
        }
        self.field_t.get(&(c, name.clone())).cloned().unwrap_or(T::Bottom)
    }

    /// What a call of the function `f` gives.
    fn result(&mut self, f: u32) -> T {
        let fun = &self.fns[f as usize];
        if let Some(d) = fun.declared {
            return if self.rules.members { self.decl_t(d) } else { T::Unknown };
        }
        if !fun.plain || !self.rules.results {
            return T::Unknown;
        }
        self.fn_t.get(f as usize).cloned().unwrap_or(T::Bottom)
    }

    fn call(&mut self, callee: &X, first: Option<&X>) -> T {
        if let X::Member(obj, name) = callee {
            if let Some(t) = self.global(obj).filter(|_| self.rules.builtins).and_then(|g| static_builtin(g, name)) {
                return t;
            }
            let recv = self.ty(obj);
            return match recv {
                T::Bottom => T::Bottom,
                T::Arr(_) | T::Typed(_) | T::Str | T::Num => {
                    if self.rules.builtins { self.builtin_method(recv, name, first) } else { T::Unknown }
                }
                // A dense array's methods are an array's (what they return is no dense array).
                T::Dense(_) => {
                    if self.rules.builtins { self.builtin_method(T::Arr(Box::new(T::Num)), name, first) } else { T::Unknown }
                }
                // An object type's method (a method signature): its declared result.
                T::Decl(id) if self.rules.members && self.decl_method(id, name).is_some() => self.decl_method(id, name).unwrap(),
                T::Inst(_) | T::Class(_) | T::Decl(_) | T::Obj(_) => match self.named(recv, name) {
                    T::Fn(f) => self.result(f),
                    T::Bottom => T::Bottom,
                    _ => T::Unknown,
                },
                _ => T::Unknown,
            };
        }
        if let Some(g) = self.global(callee).filter(|_| self.rules.builtins) {
            return match g {
                "Number" | "parseInt" | "parseFloat" => T::Num,
                "String" => T::Str,
                "Boolean" | "isNaN" | "isFinite" => T::Bool,
                _ => T::Unknown,
            };
        }
        match self.ty(callee) {
            T::Fn(f) => self.result(f),
            T::Bottom => T::Bottom,
            _ => T::Unknown,
        }
    }

    /// A method of an array, a typed array, a string or a number called on `recv` (`first`: its
    /// first argument).
    fn builtin_method(&mut self, recv: T, name: &str, first: Option<&X>) -> T {
        match (&recv, name) {
            (T::Num, "toFixed" | "toString" | "toPrecision" | "toExponential" | "toLocaleString") => T::Str,
            (T::Str, "charCodeAt" | "codePointAt" | "indexOf" | "lastIndexOf" | "search" | "localeCompare") => T::Num,
            (T::Str, "slice" | "substring" | "substr" | "toUpperCase" | "toLowerCase" | "trim" | "trimStart" | "trimEnd" | "padStart" | "padEnd" | "repeat" | "replace" | "replaceAll" | "charAt" | "concat" | "normalize" | "toString") => T::Str,
            (T::Str, "split") => T::Arr(Box::new(T::Str)),
            (T::Str, "startsWith" | "endsWith" | "includes") => T::Bool,
            (T::Arr(_) | T::Typed(_), "push" | "unshift" | "indexOf" | "lastIndexOf" | "findIndex" | "findLastIndex") => T::Num,
            (T::Arr(_) | T::Typed(_), "includes" | "some" | "every") => T::Bool,
            (T::Arr(_) | T::Typed(_), "join") => T::Str,
            (T::Arr(_) | T::Typed(_), "slice" | "filter" | "reverse" | "sort" | "fill" | "copyWithin" | "toReversed" | "toSorted") => recv.clone(),
            (T::Typed(_), "subarray" | "map") => recv.clone(),
            (T::Arr(_), "concat" | "splice") => recv.clone(),
            (T::Arr(e), "pop" | "shift" | "at" | "find" | "findLast") => (**e).clone(),
            (T::Typed(_), "at") => T::Num,
            (T::Arr(_), "map") => match first.map(|f| self.ty(f)) {
                Some(T::Fn(f)) => match self.result(f) {
                    T::Bottom => T::Bottom,
                    r => T::Arr(Box::new(r)),
                },
                _ => T::Arr(Box::new(T::Unknown)),
            },
            (T::Arr(_), "flat" | "flatMap") => T::Arr(Box::new(T::Unknown)),
            _ => T::Unknown,
        }
    }

    /// What a source gives, flowing into a place whose type is so far `own`.
    fn src(&mut self, s: &Src, own: &T) -> T {
        match s {
            Src::Of(x) => self.ty(x),
            Src::Add(x) => {
                let x = self.ty(x);
                add(own, &x)
            }
            Src::Num => T::Num,
            Src::Str => T::Str,
            Src::Elem(x) => {
                let t = self.ty(x);
                self.elem(t)
            }
            Src::Index(x) => match self.ty(x) {
                T::Arr(_) | T::Typed(_) | T::Dense(_) => T::Num,
                T::Decl(id) => match self.elem(T::Decl(id)) {
                    T::Unknown => T::Unknown,
                    _ => T::Num,
                },
                T::Bottom => T::Bottom,
                _ => T::Unknown,
            },
            Src::Prop(x, name) => {
                let t = self.ty(x);
                self.named(t, name)
            }
            Src::Declared(id) => self.decl_t(*id),
            Src::Unknown => T::Unknown,
        }
    }
}

/// `a + b`: a string where either is one, a number of numbers.
fn add(a: &T, b: &T) -> T {
    match (a, b) {
        (T::Str, _) | (_, T::Str) => T::Str,
        (T::Num, T::Num) => T::Num,
        (T::Bottom, T::Num | T::Bottom) | (T::Num, T::Bottom) => T::Bottom,
        _ => T::Unknown,
    }
}

/// A builtin's static method (`Math.sqrt`, `Date.now`, `Array.from`), by the global's name.
fn static_builtin(global: &str, name: &str) -> Option<T> {
    Some(match (global, name) {
        ("Math", _) => T::Num,
        ("Date", "now") | ("performance", "now") => T::Num,
        ("Number", "parseFloat" | "parseInt") => T::Num,
        ("Number", "isFinite" | "isInteger" | "isNaN" | "isSafeInteger") | ("Array", "isArray") => T::Bool,
        ("JSON", "stringify") => T::Str,
        ("String", "fromCharCode" | "fromCodePoint") => T::Str,
        ("Array", "from" | "of") => T::Arr(Box::new(T::Unknown)),
        ("Object", "keys") => T::Arr(Box::new(T::Str)),
        _ => return None,
    })
}

// ---- the fixpoint -------------------------------------------------------------------------------

impl Inference<'_> {
    /// Once walked: each class's base, and each field write to the class that declares its name.
    fn link(&mut self) {
        let rules = self.rules;
        self.rules.locals = true;
        for k in 0..self.classes.len() {
            if let Some(sup) = self.classes[k].sup.clone() {
                if let T::Class(c) = self.ty(&sup) {
                    self.classes[k].base = self.class_by_pos.get(&c).copied().filter(|b| *b as usize != k);
                }
            }
        }
        self.rules = rules;
        self.chains = (0..self.classes.len() as u32).map(|k| self.chain(k)).collect();
        // A name `this.f = …` writes in a class's own code is the field of the nearest class of its
        // chain that has it, else the writer's own (a parameter property).
        for (k, name, src) in std::mem::take(&mut self.this_writes) {
            let owner = self.chain(k).into_iter().find(|c| {
                let c = &self.classes[*c as usize];
                c.declared.contains_key(&name) || c.fields.contains_key(&name) || c.getters.contains_key(&name) || c.setters.contains(&name) || c.methods.contains_key(&name)
            });
            let owner = owner.unwrap_or_else(|| {
                self.classes[k as usize].fields.entry(name.clone()).or_insert(None);
                k
            });
            self.field_srcs.entry((owner, name)).or_default().push(src);
        }
        self.bind_t = vec![T::Bottom; self.binds.len()];
        self.fn_t = vec![T::Bottom; self.fns.len()];
    }

    /// The fixpoint; how many rounds it took.
    fn solve(&mut self) -> usize {
        const ROUNDS: usize = 12;
        for round in 0..ROUNDS {
            // Past a few rounds whatever still changes is anything, which ends the fixpoint.
            let widen = round >= ROUNDS - 4;
            let mut changed = false;
            for b in 0..self.binds.len() {
                // A declared binding is its declaration's; one that is anything stays so.
                if self.binds[b].declared.is_some() || self.bind_t[b] == T::Unknown {
                    continue;
                }
                let own = self.bind_t[b].clone();
                let srcs = std::mem::take(&mut self.binds[b].srcs);
                let mut t = T::Bottom;
                for s in &srcs {
                    let x = self.src(s, &own);
                    t = self.join(t, x);
                    if t == T::Unknown {
                        break;
                    }
                }
                self.binds[b].srcs = srcs;
                let t = self.join(own.clone(), t);
                if t != own {
                    self.bind_t[b] = if widen { T::Unknown } else { t };
                    changed = true;
                }
            }
            if self.rules.results {
                for f in 0..self.fns.len() {
                    if self.fns[f].declared.is_some() || !self.fns[f].plain || self.fn_t[f] == T::Unknown {
                        continue;
                    }
                    let own = self.fn_t[f].clone();
                    let returns = std::mem::take(&mut self.fns[f].returns);
                    let mut t = T::Bottom;
                    for x in &returns {
                        let r = self.ty(x);
                        t = self.join(t, r);
                        if t == T::Unknown {
                            break;
                        }
                    }
                    self.fns[f].returns = returns;
                    let t = self.join(own.clone(), t);
                    if t != own {
                        self.fn_t[f] = if widen { T::Unknown } else { t };
                        changed = true;
                    }
                }
            }
            if self.rules.fields {
                changed |= self.solve_fields(widen);
            }
            if !changed {
                return round + 1;
            }
        }
        ROUNDS
    }

    /// One round of the fields nobody annotated: their initialisers and every write. Whether one
    /// changed.
    fn solve_fields(&mut self, widen: bool) -> bool {
        // The writes through a receiver known to be a class's instance.
        let mut extra: HashMap<(u32, Atom), T> = HashMap::new();
        let writes = std::mem::take(&mut self.other_writes);
        for (recv, name, src) in &writes {
            let T::Inst(c) = self.ty(recv) else { continue };
            let Some(&k) = self.class_by_pos.get(&c) else { continue };
            let owner = self.chain(k).into_iter().find(|c| self.classes[*c as usize].fields.contains_key(name) || self.classes[*c as usize].declared.contains_key(name));
            let Some(owner) = owner else { continue };
            let key = (owner, name.clone());
            let own = self.field_t.get(&key).cloned().unwrap_or(T::Bottom);
            let t = self.src(src, &own);
            let prev = extra.remove(&key).unwrap_or(T::Bottom);
            let j = self.join(prev, t);
            extra.insert(key, j);
        }
        self.other_writes = writes;
        let mut changed = false;
        for k in 0..self.classes.len() as u32 {
            let names: Vec<Atom> = self.classes[k as usize].fields.keys().cloned().collect();
            for name in names {
                // An annotated field is its annotation's.
                if matches!(self.classes[k as usize].declared.get(&name), Some(Some(_))) {
                    continue;
                }
                let key = (k, name.clone());
                let own = self.field_t.get(&key).cloned().unwrap_or(T::Bottom);
                if own == T::Unknown {
                    continue;
                }
                let mut t = match self.classes[k as usize].fields.get(&name).cloned().flatten() {
                    Some(init) => self.ty(&init),
                    // No initialiser: `undefined` until a write.
                    None => T::Nil,
                };
                let srcs = self.field_srcs.remove(&key).unwrap_or_default();
                for s in &srcs {
                    let x = self.src(s, &own);
                    t = self.join(t, x);
                }
                self.field_srcs.insert(key.clone(), srcs);
                if let Some(x) = extra.remove(&key) {
                    t = self.join(t, x);
                }
                let t = self.join(own.clone(), t);
                if t != own {
                    self.field_t.insert(key, if widen { T::Unknown } else { t });
                    changed = true;
                }
            }
        }
        changed
    }
}

// ---- the table ----------------------------------------------------------------------------------

impl Inference<'_> {
    /// The hint `t` gives (`field`: a field's or a property's), with `hinted` the classes with
    /// hinted fields: what the engine's table can say of it.
    fn hint(&mut self, t: &T, hinted: &HashSet<BytePos>, field: bool, depth: usize) -> Option<Hint> {
        if depth > 6 {
            return None;
        }
        match t {
            T::Num => Some(Hint::Number),
            T::Str => Some(Hint::String),
            T::Arr(e) => match &**e {
                T::Inst(c) if self.typed.contains(c) => Some(Hint::ClassArray(*c)),
                _ => Some(Hint::Array),
            },
            T::Typed(k) => Some(Hint::Typed(*k)),
            T::Inst(c) if hinted.contains(c) || self.typed.contains(c) => Some(Hint::Class(*c)),
            // A union's member an annotation's rules would pick (`Vec3Like` is a `Vec3`) is no
            // flow's: where a value of it flows in, TypeScript may have narrowed it to another.
            T::Decl(id) if self.summary(*id).kinds == 1 => {
                let d = self.decls[*id as usize].clone();
                self.typing.hint(&d, hinted, &self.typed, field)
            }
            T::Obj(s) => {
                let props = self.shapes[*s as usize].clone();
                let props: Vec<(String, Hint)> = props.iter().filter_map(|(n, t)| Some((n.to_string(), self.hint(t, hinted, true, depth + 1)?))).collect();
                (!props.is_empty()).then_some(Hint::Object(props))
            }
            _ => None,
        }
    }

    /// What the table gets (see the module comment).
    fn emit(&mut self, types: &mut Types, number_hints: bool) {
        self.typed = types.typed.keys().copied().collect();
        // Without `number_hints` a number's hint says nothing (`Types::strip_numbers` takes what
        // is left of them out at the end).
        let says = |h: &Hint| number_hints || !h.numbers_only(&HashMap::new(), 0) || matches!(h, Hint::Class(_));
        // The fields nobody annotated, by class: each one's type.
        let mut inferred: Vec<(BytePos, Atom, T)> = Vec::new();
        if self.rules.fields {
            for (k, class) in self.classes.iter().enumerate() {
                if class.pos.is_dummy() {
                    continue;
                }
                for name in class.fields.keys() {
                    if matches!(class.declared.get(name), Some(Some(_))) {
                        continue;
                    }
                    if let Some(t) = self.field_t.get(&(k as u32, name.clone())) {
                        inferred.push((class.pos, name.clone(), t.clone()));
                    }
                }
            }
            inferred.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
        }
        // The classes with hinted fields: the table's, and those a field typed here or an
        // annotation naming such a class makes hinted (until none is added).
        let mut hinted: HashSet<BytePos> = types.fields.keys().copied().collect();
        let mut added: HashMap<BytePos, Added> = HashMap::new();
        for _ in 0..8 {
            added.clear();
            for (pos, name, t) in &inferred {
                if types.fields.get(pos).is_some_and(|f| f.iter().any(|(n, _)| n == name.as_str())) {
                    continue;
                }
                if let Some(h) = self.hint(t, &hinted, true, 0).filter(|h| says(h)) {
                    added.entry(*pos).or_default().push((name.to_string(), h, "field"));
                }
            }
            if self.rules.fields {
                for class in &self.classes {
                    if class.pos.is_dummy() {
                        continue;
                    }
                    for (name, t) in &class.declared {
                        let Some(t) = t.map(|t| &self.decls[t as usize]) else { continue };
                        if types.fields.get(&class.pos).is_some_and(|f| f.iter().any(|(n, _)| n == name.as_str())) {
                            continue;
                        }
                        // A declared field the tree answers with an accessor is no field any more
                        // (an owned value's, `values.rs`: its flat fields are the class's).
                        if class.getters.contains_key(name) || class.setters.contains(name) {
                            continue;
                        }
                        if let Some(h) = self.typing.hint(t, &hinted, &self.typed, true).filter(|h| says(h)) {
                            added.entry(class.pos).or_default().push((name.to_string(), h, "rehint"));
                        }
                    }
                }
            }
            let now: HashSet<BytePos> = hinted.iter().copied().chain(added.keys().copied()).collect();
            if now == hinted {
                break;
            }
            hinted = now;
        }
        let mut added: Vec<(BytePos, Added)> = added.into_iter().collect();
        added.sort_by_key(|(pos, _)| *pos);
        for (pos, mut fields) in added {
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            let list = types.fields.entry(pos).or_default();
            for (name, h, rule) in fields {
                types.inferred_fields.insert((pos, name.clone()), rule);
                list.push((name, h));
            }
        }
        // The annotations a class hinted now makes hints.
        if self.rules.fields {
            let mut bindings: Vec<BytePos> = self.typing.declared_bindings().collect();
            bindings.sort();
            for at in bindings {
                if types.hints.contains_key(&at) || types.bindings.contains_key(&at) {
                    continue;
                }
                let Some(t) = self.typing.binding(at) else { continue };
                if let Some(h) = self.typing.hint(&t, &hinted, &self.typed, false).filter(|h| matches!(h, Hint::Class(_) | Hint::Object(_)) && says(h)) {
                    types.hints.insert(at, h);
                    types.inferred.insert(at, "rehint");
                }
            }
            let mut results: Vec<BytePos> = self.typing.declared_results().collect();
            results.sort();
            for at in results {
                if types.hint_results.contains_key(&at) || types.results.contains_key(&at) {
                    continue;
                }
                let Some(t) = self.typing.result(at) else { continue };
                if let Some(h) = self.typing.hint(&t, &hinted, &self.typed, false).filter(|h| matches!(h, Hint::Class(_) | Hint::Object(_)) && says(h)) {
                    types.hint_results.insert(at, h);
                    types.inferred.insert(at, "rehint");
                }
            }
        }
        // The bindings nobody annotated, by place (a copy of a function's body shares its
        // bindings' places: the join of them all).
        let mut by_place: HashMap<BytePos, (T, Made)> = HashMap::new();
        for b in 0..self.binds.len() {
            let bind = &self.binds[b];
            if bind.at.is_dummy() || bind.declared.is_some() {
                continue;
            }
            let (at, made) = (bind.at, bind.made);
            let t = match &self.bind_t[b] {
                T::Bottom => T::Unknown,
                t => t.clone(),
            };
            let j = match by_place.remove(&at) {
                Some((u, _)) => self.join(u, t),
                None => t,
            };
            by_place.insert(at, (j, made));
        }
        let mut places: Vec<(BytePos, (T, Made))> = by_place.into_iter().collect();
        places.sort_by_key(|(at, _)| *at);
        for (at, (t, made)) in places {
            if types.hints.contains_key(&at) || types.bindings.contains_key(&at) || self.typing.binding(at).is_some() {
                continue;
            }
            let Some(h) = self.hint(&t, &hinted, false, 0).filter(|h| says(h)) else { continue };
            let rule = match made {
                Made::Var => "binding",
                Made::ForOf => "for-of",
                Made::Callback => "callback",
                Made::Context => "context",
                Made::Pattern => "pattern",
                Made::Param => "parameter",
            };
            types.hints.insert(at, h);
            types.inferred.insert(at, rule);
        }
        // The results nobody annotated, by place.
        if self.rules.results {
            let mut by_place: HashMap<BytePos, T> = HashMap::new();
            for f in 0..self.fns.len() {
                let fun = &self.fns[f];
                if fun.at.is_dummy() || fun.declared.is_some() || !fun.plain {
                    continue;
                }
                let at = fun.at;
                let t = match &self.fn_t[f] {
                    T::Bottom => T::Unknown,
                    t => t.clone(),
                };
                let j = match by_place.remove(&at) {
                    Some(u) => self.join(u, t),
                    None => t,
                };
                by_place.insert(at, j);
            }
            let mut places: Vec<(BytePos, T)> = by_place.into_iter().collect();
            places.sort_by_key(|(at, _)| *at);
            for (at, t) in places {
                if types.hint_results.contains_key(&at) || types.results.contains_key(&at) {
                    continue;
                }
                let Some(h) = self.hint(&t, &hinted, false, 0).filter(|h| says(h)) else { continue };
                types.hint_results.insert(at, h);
                types.inferred.insert(at, "result");
            }
        }
        if !number_hints {
            types.strip_numbers();
        }
    }
}
