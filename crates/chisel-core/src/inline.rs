//! Inlining and scalar replacement for typed classes.
//!
//! chisel knows nothing of vectors. A class is a **typed class** when it declares an instance
//! field `f64` / `i32`, `f64[]` / `i32[]` or with another typed class (`structs.rs`,
//! `Types::typed`; whether it says `implements Struct` is no concern here). The author marked it so, and a
//! declaration that names it is trusted: a binding, a parameter, a field, an array's elements or
//! a function's result declared `C` holds an instance of `C` (or of a class below it), as the
//! engine's hints trust it. Nothing in the language keeps such a class's methods its own (a
//! class may extend it and override one, a program may replace one on its prototype or give an
//! instance its own), so the whole program is read, member by member ([`Proof`]), for what it
//! visibly does to the class: a call or a read of a member it may replace stays as written. A
//! write through a reference nothing types is trusted not to reach a typed class, as a
//! declaration of one is trusted to hold one: the contract of a class with typed fields is that
//! its methods are its own (`CHISEL_INLINE_STRICT=1` holds it to every write instead). This pass
//! changes the program into another ordinary program, the same expressions in the same order:
//!
//! - **Inlining.** `recv.m(args)` where `recv` is known to be an instance of a typed class `C`
//!   (`new C(...)`, `this` in `C`'s methods, a binding or a result or a field or an array's elements
//!   declared exactly `C`, a local the fixpoint proves holds one, the result of a method or a
//!   function that builds one, through calls too, or is declared to return one, and what chisel's
//!   inference proves of the program before this pass: [`Known`]) and `m` is proven `C`'s own is
//!   replaced by the method's body when it is *inlinable*: no closure, no `arguments`, `super`, `new.target`,
//!   private name, `delete`, `var`, label, `yield` or `await`, not a generator or an async method,
//!   not on the stack of bodies being inlined (recursion stays a call), and of one of three forms
//!   ([`Form`]): a straight line (declarations and expression statements, a `return` at its end);
//!   branches and early returns (`if`, a `switch` whose cases return, blocks), made one expression
//!   from the first statement that holds a `return` (see [`Inliner::conv`]: an `if` that returns
//!   on one side takes the code after it on the other, so nothing is written twice; one that
//!   returns on no side is an operand, `t && (…)`; a `switch` is a chain of `===` tests in its
//!   cases' order); statements of any kind before the first `return` (a loop, a `throw`), which
//!   are the caller's statements, so the call must start its statement. A test the arguments
//!   decide (their kinds, two literals compared) takes its branch only, unevaluated.
//!   The receiver and the arguments are evaluated once each, in source order, receiver first; one
//!   that is not inert (a literal, `this`, a binding nothing can change meanwhile: never a
//!   parameter or a local an inlined body assigns) is bound to a temp, a `let` of nothing known
//!   where the body assigns it. The last argument that is not inert is evaluated in place instead
//!   where its parameter is read once, as the first thing the body (`return E`) evaluates, and not
//!   as a callee (`fromArray([…])` is `new Mat4([…], true)`). Defaults run after every argument,
//!   as JS runs them (`p === undefined ? D : p` where that is not known). A temp is a `const`
//!   before the statement where everything the statement evaluates before it is inert (a
//!   template literal's substitution converts to a string before the next one runs); elsewhere
//!   (a loop's test, a branch of `?:`, after an argument with effects) it is a `let` declared
//!   before the statement and assigned in a comma expression at the call's place. A receiver that
//!   may be null (declared, not built) throws where the call looked the method up: the body's
//!   first effect is a read of its field, or the inlined code reads the method's name off it
//!   first (a getter's site, where that read would run the getter, stays a call). Static methods,
//!   getters (instance and static) and top-level functions whose binding never changes (a
//!   declaration nothing assigns, a `const` arrow or anonymous function, `this` in neither)
//!   follow the same rules. A function that concerns a struct (it returns an instance, or an
//!   argument is one) under the sizes below; any other only when it is an expression of at most
//!   [`SMALL_FN`] nodes (`clamp`, `mix`, a lookup: no statement before its `return`, so no loop
//!   and no `throw`), at a call inside a function (a module's own statements run once): the call
//!   is the costly part of such a function, and its body in the caller is typed with the caller's
//!   code. Setters are not covered.
//! - **Methods of an ordinary class, called on `this`.** A class that is no typed class is known
//!   only where it is proved: `this.m(…)` in a class's instance code is the body of `m` when the
//!   same proof holds of it ([`Proof`]; no class below overrides it, no other member of the chain
//!   is named `m`, every class of the chain is in view and nothing writes a property named `m` on
//!   what may be its instance or its prototype). Inlined as a small function is: an expression of
//!   at most [`SMALL`] nodes, at a call inside a function. A declaration of such a class is no
//!   instance for this pass (it may lead to a typed class's field, as a declared field does).
//! - **The `*Like` helpers**, recognised by form as the engine recognises them: a module-level
//!   `(p) => p.F ?? p[N]` (or `p.F ?? p`). Called on a known struct instance with a field `F` it folds
//!   to `p.F`; on an array literal (or a temp bound to one) to `p[N]` (an array has no `F`: chisel
//!   takes JS's builtins as they are, as it takes `Math`); on `this` or a binding nothing can change
//!   meanwhile, of which nothing is known, the call is written out, `(p.F ?? p[N])`: the same
//!   reads with no call, so a tuple or a typed array computes what it did; on any other argument it
//!   stays a call. The written-out form `p.F ?? p[N]` folds alike.
//! - **Scalar replacement.** A `const` / `let` initialised with `new C(...)` (or a `?:` of two, a
//!   sequence that ends in one, an array literal of at most 16 elements, a sealed tuple's
//!   `.slice()`) whose constructor is modelled at that site, and whose object does not escape, is
//!   not built: its fields become locals, a field read or write a read or write of the local (an
//!   element of a tuple by a constant index alike), a reassignment `v = new C(...)` assignments of
//!   the locals (its arguments taken into temps first), under any control flow of the block, in a
//!   switch case's statements too (where no other case reads it). The constructor is modelled by
//!   running it on what is known of the arguments: defaults, `typeof x === "number"`,
//!   `x === undefined`, truthiness and literals compared are folded from the arguments' kinds; an
//!   `if` they do not decide is two paths ([`Step::Branch`]) where its values come to at most
//!   [`PATHS`] nodes; every path must store each field once (`this.f = e`), field initialisers
//!   first. A `?:` whose sides build the object unlike each other is two paths too; the fields
//!   are then `let`s assigned on each. Another name of the object (`const e = d`, a `let` nothing
//!   reassigns, an inlined body's `const` in a comma expression) is the same object, while the
//!   original is not reassigned. An escape is any other use: passed to a call that was not
//!   inlined, returned, thrown, stored, captured by a closure, a member that is no field, written
//!   by a destructuring pattern or deleted. Where the first escape is a later statement of the
//!   same block, the object is built there, once, from the locals (`const v = new C(v_x, v_y,
//!   v_z)`, when a call of the constructor with the fields as its arguments stores exactly them;
//!   its other names of the block declared again after it) and is the object from then on; uses
//!   before it are the locals. A block's candidates are tried until none dissolves more (one
//!   passed to a constructor that dissolved after it is a field read then). An object read once
//!   for a field (`m.transformDirection(d).y`, a `?:` of two) is that field's value, and an array
//!   so read once by a constant index (`p.mul(m).m[8]`) its element, where the other values run no
//!   code. An `i32` field (which the engine converts with `x | 0`) dissolves only when every value
//!   stored in it is proved an int32; an `f64` field trusts TypeScript, as the engine's
//!   hints do, and so do the elements of an array declared `f64[]`: numbers, or undefined
//!   out of its range, on which arithmetic runs no code.
//! - **Sealed tuples.** A module-level `const` array literal (16 elements at most) every use of
//!   which is an element read or write by a constant index in range, `.length` or `.slice()`
//!   (no destructuring write, no `delete`, no shorthand property, no export) never changes its
//!   length: `X.slice()` is a tuple of its elements, the literal's own where none is ever written.
//! - **Size.** A site is as big as what it adds once expanded (the trial's count, the calls in its
//!   body inlined too, its receiver and arguments not). At most [`SMALL`] nodes it is inlined
//!   everywhere; up to [`MEDIUM`] only where it removes an object (its receiver, an argument or
//!   its result dissolves; a field read once of its result, and an array element of it, count; an
//!   object that dissolves only as two paths of its constructor does not); beyond, where it
//!   removes two, starts its statement, and is one of its callee's first [`BIG_SITES`] such sites
//!   (a link of a chain, `a.mul(b).mul(c)`'s inner call, and a site in a struct class's method no
//!   code names do not count).
//!
//! `CHISEL_INLINE_OFF` turns forms off to measure them ([`on`]); `CHISEL_INLINE_SITES` (a file)
//! lists the calls kept and the objects that stay, with their code.
//!
//! - **Scalar replacement of a typed class** needs it to extend nothing (its constructor is then
//!   all of what `new` runs) and its fields declared (each one a data property `new` defines,
//!   whatever its prototype holds); a class that extends it changes nothing of its own instances.
//!
//! What remains an object keeps its class hint for the engine (`Hint::Class`): the locals proven
//! to hold an instance, and the temps holding one, whose names take the place of the value they hold.
//! An inlined body keeps its spans, so a position in it (a bytecode file's debug section, the text's
//! source map) is the method's line; its frame is the caller's.

use std::collections::{BTreeMap, HashMap, HashSet};

use swc_core::atoms::Atom;
use swc_core::common::util::take::Take;
use swc_core::common::{BytePos, Mark, Span, Spanned, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::fusion::{num, paren};
use crate::graph::ModuleGraph;
use crate::structs::Declared;
use crate::types::{NumType, Types};

type Key = (Atom, SyntaxContext);

/// A site that adds at most this many nodes is inlined everywhere: about as long as the call it
/// replaces once the arguments are in (`Vec3.add` is 21, `cross` 40).
pub const SMALL: usize = 40;
/// A top-level function that concerns no struct is inlined where it is at most this many nodes
/// (`(v) => v * 0.5` is 5, `clamp(v, lo, hi)` 13).
pub const SMALL_FN: usize = 24;
/// Up to this many nodes, a site is inlined only where it removes an object.
pub const MEDIUM: usize = 120;
/// A site past [`MEDIUM`] is inlined where it removes two objects and starts its statement, at its
/// callee's first sites only.
pub const BIG_SITES: usize = 2;
/// A constructor's `if` the arguments do not decide is written out as its two paths where their
/// values come to at most this many nodes (a `Vec3` of one value of no known kind: 16).
pub const PATHS: usize = 30;

/// Whether a form of the pass is on: `CHISEL_INLINE_OFF` (a comma-separated list: `branch`,
/// `stmts`, `fn`, `fn-any`, `alias`, `ctor-branch`, `retry`, `big`, `methods`, `infer` (the
/// inference before the pass, [`Known`]), `writes-by-type` ([`Program::refine`]); `getters`:
/// `getters.rs`) turns forms off to measure what each costs and gains. `CHISEL_INLINE_STRICT=1`
/// holds a typed class's members to every write of the program ([`strict`]).
pub(crate) fn on(form: &str) -> bool {
    static OFF: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    !OFF.get_or_init(|| std::env::var("CHISEL_INLINE_OFF").unwrap_or_default().split(',').map(|s| s.trim().to_string()).collect()).iter().any(|s| s == form)
}

fn key(id: &Ident) -> Key {
    (id.sym.clone(), id.ctxt)
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        _ => e,
    }
}

fn unparen_mut(e: &mut Expr) -> &mut Expr {
    match e {
        Expr::Paren(p) => unparen_mut(&mut p.expr),
        other => other,
    }
}

fn unparen_owned(e: Expr) -> Expr {
    match e {
        Expr::Paren(p) => unparen_owned(*p.expr),
        other => other,
    }
}

/// A binding of chisel's own: a fresh identity, so hygiene renames it where it meets another.
fn fresh(name: &str) -> Ident {
    Ident::new(Atom::from(name), DUMMY_SP, SyntaxContext::empty().apply_mark(Mark::new()))
}

/// A local that stands for the `f64` field of an object written out as its fields (scalar
/// replacement), of the typed class whose node starts at `class`: a fresh identity named `name`,
/// whose place is the class's. The place is what tells the engine (`Types::typed` has the class
/// there, and the back end its field locals): the local is typed as the field was, and a write to
/// it converts as the field's write did, which the object's removal took out. A field of another
/// type, one that keeps no contract (`Field::contract`), and a tuple's element, is a plain fresh
/// local.
fn field_local(name: &str, class: Option<BytePos>) -> Ident {
    let mut id = fresh(name);
    if let Some(at) = class {
        id.span = swc_core::common::Span::new(at, at);
        FIELD_LOCALS.with(|m| m.borrow_mut().insert(key(&id), at));
    }
    id
}

thread_local! {
    /// The locals made by `field_local`, with their classes' places: a copy of one under another
    /// name (an inlined body's local renamed, a value on its way to one) is one too.
    static FIELD_LOCALS: std::cell::RefCell<HashMap<Key, BytePos>> = std::cell::RefCell::new(HashMap::new());
}

/// A fresh local named `name` that holds what `of` holds: a field's local when `of` is one.
fn fresh_like(name: &str, of: &Key) -> Ident {
    field_local(name, FIELD_LOCALS.with(|m| m.borrow().get(of).copied()))
}

fn is_ident(e: &Expr, k: &Key) -> bool {
    matches!(unparen(e), Expr::Ident(id) if key(id) == *k)
}

// ---- AST constructors --------------------------------------------------------------------------

fn void0() -> Expr {
    Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Void, arg: Box::new(num(0.0)) })
}

fn bin(left: Expr, op: BinaryOp, right: Expr) -> Expr {
    Expr::Bin(BinExpr { span: DUMMY_SP, op, left: Box::new(paren(left)), right: Box::new(paren(right)) })
}

fn cond(test: Expr, cons: Expr, alt: Expr) -> Expr {
    Expr::Cond(CondExpr { span: DUMMY_SP, test: Box::new(paren(test)), cons: Box::new(paren(cons)), alt: Box::new(paren(alt)) })
}

fn assign(id: &Ident, value: Expr) -> Expr {
    Expr::Assign(AssignExpr {
        span: DUMMY_SP,
        op: AssignOp::Assign,
        left: AssignTarget::Simple(SimpleAssignTarget::Ident(BindingIdent { id: id.clone(), type_ann: None })),
        right: Box::new(value),
    })
}

fn var_stmt(kind: VarDeclKind, name: BindingIdent, init: Option<Expr>) -> Stmt {
    Stmt::Decl(Decl::Var(Box::new(VarDecl {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        kind,
        declare: false,
        decls: vec![VarDeclarator { span: DUMMY_SP, name: Pat::Ident(name), init: init.map(Box::new), definite: false }],
    })))
}

fn lets_stmt(ids: Vec<Ident>) -> Stmt {
    Stmt::Decl(Decl::Var(Box::new(VarDecl {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        kind: VarDeclKind::Let,
        declare: false,
        decls: ids
            .into_iter()
            .map(|id| VarDeclarator { span: DUMMY_SP, name: Pat::Ident(BindingIdent { id, type_ann: None }), init: None, definite: false })
            .collect(),
    })))
}

fn expr_stmt(e: Expr) -> Stmt {
    Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(e) })
}

fn member(obj: Expr, name: &Atom) -> Expr {
    Expr::Member(MemberExpr { span: DUMMY_SP, obj: Box::new(paren(obj)), prop: MemberProp::Ident(IdentName::new(name.clone(), DUMMY_SP)) })
}

fn index(obj: Expr, n: u32) -> Expr {
    Expr::Member(MemberExpr {
        span: DUMMY_SP,
        obj: Box::new(paren(obj)),
        prop: MemberProp::Computed(ComputedPropName { span: DUMMY_SP, expr: Box::new(num(n as f64)) }),
    })
}

fn new_expr(class: &Key, args: Vec<Expr>) -> Expr {
    Expr::New(NewExpr {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        callee: Box::new(Expr::Ident(Ident::new(class.0.clone(), DUMMY_SP, class.1))),
        args: Some(args.into_iter().map(|e| ExprOrSpread { spread: None, expr: Box::new(e) }).collect()),
        type_args: None,
    })
}

fn is_void0(e: &Expr) -> bool {
    matches!(unparen(e), Expr::Unary(u) if u.op == UnaryOp::Void && matches!(&*u.arg, Expr::Lit(Lit::Num(_))))
}

fn seq(mut parts: Vec<Expr>, last: Expr) -> Expr {
    if parts.is_empty() {
        return paren(last);
    }
    parts.push(last);
    Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(Expr::Seq(SeqExpr { span: DUMMY_SP, exprs: parts.into_iter().map(Box::new).collect() })) })
}

// ---- block-ification (a temp lands in the right scope) -----------------------------------------

struct BlockIfy;
impl VisitMut for BlockIfy {
    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        s.visit_mut_children_with(self);
        match s {
            Stmt::If(i) => {
                ensure_block(&mut i.cons);
                if let Some(alt) = &mut i.alt {
                    ensure_block(alt);
                }
            }
            Stmt::For(f) => ensure_block(&mut f.body),
            Stmt::ForIn(f) => ensure_block(&mut f.body),
            Stmt::ForOf(f) => ensure_block(&mut f.body),
            Stmt::While(w) => ensure_block(&mut w.body),
            Stmt::DoWhile(w) => ensure_block(&mut w.body),
            _ => {}
        }
    }
}

fn ensure_block(s: &mut Box<Stmt>) {
    if !matches!(**s, Stmt::Block(_)) {
        let inner = std::mem::replace(&mut **s, Stmt::Empty(EmptyStmt { span: DUMMY_SP }));
        **s = Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts: vec![inner] });
    }
}

// ---- small visitors ----------------------------------------------------------------------------

/// The bindings an expression or a body assigns (`x = …`, `x op= …`, `x++`, a pattern's names).
#[derive(Default)]
struct Targets(HashSet<Key>);

impl Visit for Targets {
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                self.0.insert(key(&b.id));
            }
            AssignTarget::Pat(p) => p.visit_with(&mut PatIds(&mut self.0)),
            _ => {}
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Ident(id) = unparen(&u.arg) {
            self.0.insert(key(id));
        }
        u.visit_children_with(self);
    }
    fn visit_for_head(&mut self, h: &ForHead) {
        if let ForHead::Pat(p) = h {
            p.visit_with(&mut PatIds(&mut self.0));
        }
        h.visit_children_with(self);
    }
}

struct PatIds<'a>(&'a mut HashSet<Key>);
impl Visit for PatIds<'_> {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.0.insert(key(&b.id));
    }
}

/// Whether a node mentions `this` (at any depth).
struct HasThis(bool);
impl Visit for HasThis {
    fn visit_this_expr(&mut self, _: &ThisExpr) {
        self.0 = true;
    }
}

fn has_this<N: VisitWith<HasThis>>(n: &N) -> bool {
    let mut v = HasThis(false);
    n.visit_with(&mut v);
    v.0
}

/// Whether a node refers to the binding `k`.
struct Refers<'a>(&'a Key, bool);
impl Visit for Refers<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        if key(id) == *self.0 {
            self.1 = true;
        }
    }
}

fn refers<N: for<'a> VisitWith<Refers<'a>>>(n: &N, k: &Key) -> bool {
    let mut v = Refers(k, false);
    n.visit_with(&mut v);
    v.1
}

// ---- the registry: the struct classes and the helpers ------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct Inst {
    class: BytePos,
    /// Built here (`new`, `this`, a method that builds one): never null or undefined.
    fresh: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ret {
    Unknown,
    /// An instance of the class at that place; `true` when the body builds it.
    Class(BytePos, bool),
    This,
    Number,
}

#[derive(Clone, Debug)]
struct Param {
    id: Key,
    /// Where its name starts: the place its declared number type is kept by (`Types::bindings`).
    at: BytePos,
    default: Option<Box<Expr>>,
}

/// The shape of an inlinable body's control flow, which says what its inlined form is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    /// A straight line: declarations and expression statements, a `return` at most, at its end.
    Line,
    /// Branches and early returns (`if`, a `switch` whose cases return, blocks): from its first
    /// statement that holds a `return` on, one expression of `?:` and `,` (see [`Inliner::conv`]),
    /// usable wherever the call is.
    Branch,
    /// Statements of any kind before its first `return`-bearing one (a loop, a `throw`, a `try`):
    /// those are statements of the caller's, so the call must start its statement.
    Stmts,
}

#[derive(Clone, Debug)]
struct Body {
    params: Vec<Param>,
    stmts: Vec<Stmt>,
    /// Why the body cannot be inlined, if it cannot.
    why_not: Option<&'static str>,
    form: Form,
    cost: usize,
    ret: Ret,
    /// The parameters and locals the body assigns.
    assigned: HashSet<Key>,
    /// The body's own bindings, at any depth (each gets a fresh name at a site).
    locals: Vec<Key>,
    /// The first thing it does that could throw or run code is reading a field of `this` (a null
    /// receiver throws there, as the call's lookup did, nothing done before).
    this_first: bool,
}

#[derive(Clone, Debug)]
struct Field {
    name: Atom,
    /// Declared a number (`f64` or `i32`).
    num: bool,
    /// Declared `i32`: the engine stores `x | 0`.
    int: bool,
    /// A typed field the engine keeps the contract of (every store converts): a struct class's
    /// listed one, or one declared with an initialiser. A local written out of it is typed so.
    contract: bool,
}

struct Class {
    key: Key,
    name: String,
    fields: Vec<Field>,
    field_inits: Vec<(usize, Expr)>,
    /// `None`: the implicit constructor (or one not modelled, `ctor_why`).
    ctor: Option<Body>,
    ctor_why: Option<&'static str>,
    /// Its members proven its own ([`Proof`]); the others are in `refused`.
    methods: HashMap<Atom, Body>,
    getters: HashMap<Atom, Body>,
    statics: HashMap<Atom, Body>,
    static_getters: HashMap<Atom, Body>,
    /// The members a call or a read on its instance (on it, for a static one) may find another of
    /// than its declaration's, by kind ([`MemberKind`]) and name, with why.
    refused: HashMap<(MemberKind, Atom), String>,
    /// It extends a class: `new` runs more than its constructor, so its objects stay objects.
    extends: bool,
}

impl Class {
    /// Why its member `name` of the kind is no site's (it may be another at run time), where the
    /// proof refused it.
    fn refused(&self, kind: MemberKind, name: &Atom) -> Option<&String> {
        self.refused.get(&(kind, name.clone()))
    }
}

impl Class {
    fn field(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| &*f.name == name)
    }
}

/// A `*Like` helper: `(p) => p.F ?? p[N]` (`index: Some(N)`) or `(p) => p.F ?? p` (`None`).
#[derive(Clone, Debug)]
struct Helper {
    field: Atom,
    index: Option<u32>,
}

pub struct Registry {
    classes: HashMap<Key, Class>,
    by_pos: HashMap<BytePos, Key>,
    /// Every top-level class of the bundle, by its binding: where its node starts.
    any_class: HashMap<Key, BytePos>,
    helpers: HashMap<Key, Helper>,
    /// The top-level functions (declarations, `const f = () => …`): where each one's node starts.
    fns: HashMap<Key, BytePos>,
    /// The top-level functions whose binding never changes (a declaration nothing assigns, a
    /// `const`): their bodies, inlined by a method's rules ([`Inliner::plan_fn`]).
    fn_bodies: HashMap<Key, (String, Body)>,
    /// The functions among them the engine knows by their declarations: a gate (`f64(x)`: its
    /// call is what converts), a function with a declared number type on a parameter or its
    /// result (a typed function: its call is direct, its body typed code). Written out at a call
    /// they would lose that, so they are inlined only where a struct is concerned.
    typed_fns: HashSet<Key>,
    /// The parameters declared `f64` / `i32`, by where their names start, and the SDK's gates by
    /// their kind. A method or a function called as a value converts such a parameter at its
    /// entry (the engine's gate there); written out at a call, the body takes the argument through
    /// the gate's call instead ([`Inliner::gated`]), so it computes what the call computed and the
    /// engine still reads a typed value where the parameter was.
    num_params: HashMap<BytePos, NumType>,
    gate_fns: HashMap<NumType, Ident>,
    declared: Declared,
    unresolved: HashSet<SyntaxContext>,
    /// The fields declared `f64[]` (or `i32[]`), by class.
    dense_fields: HashMap<BytePos, HashSet<Atom>>,
    /// The methods a call `this.m(…)` in an ordinary class's instance code can only reach
    /// ([`this_methods`]), by the class `this` is of (where its node starts) and the name: the
    /// class that declares the method, a tag for the log, the body.
    this_methods: HashMap<(BytePos, Atom), (Key, String, Body)>,
    /// What chisel's inference proves of the program's receivers before this pass ([`Known`]).
    known: Known,
}

/// What chisel's inference (`infer.rs`, its fixpoint run over the modules before this pass, on the
/// identities the linker unified) proves an instance of a typed class: a binding's every value,
/// an array binding's elements, a receiver or an argument by where it starts and ends (its type
/// follows what flows in, through fields, calls and loops, and the declarations, which it trusts
/// as TypeScript does). Each is taken as a declaration is: an instance or nothing (`Inst::fresh`
/// false), of the class or of one below it.
#[derive(Default)]
pub struct Known {
    pub bindings: HashMap<Key, BytePos>,
    pub elements: HashMap<Key, BytePos>,
    pub exprs: HashMap<(BytePos, BytePos), BytePos>,
}

impl Registry {
    fn class_at(&self, pos: BytePos) -> Option<&Class> {
        self.classes.get(self.by_pos.get(&pos)?)
    }

    fn is_global(&self, id: &Ident, name: &str) -> bool {
        &*id.sym == name && self.unresolved.contains(&id.ctxt)
    }
}

fn item_decl(item: &ModuleItem) -> Option<&Decl> {
    match item {
        ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) => Some(&e.decl),
        ModuleItem::Stmt(Stmt::Decl(d)) => Some(d),
        _ => None,
    }
}

fn param_of(p: &Pat) -> Option<Param> {
    match p {
        Pat::Ident(b) => Some(Param { id: key(&b.id), at: b.id.span.lo, default: None }),
        Pat::Assign(a) => match &*a.left {
            Pat::Ident(b) => Some(Param { id: key(&b.id), at: b.id.span.lo, default: Some(a.right.clone()) }),
            _ => None,
        },
        _ => None,
    }
}

fn helper_form(param: &Pat, body: &Expr) -> Option<Helper> {
    let Pat::Ident(p) = param else { return None };
    let pk = key(&p.id);
    let Expr::Bin(b) = unparen(body) else { return None };
    if b.op != BinaryOp::NullishCoalescing {
        return None;
    }
    let Expr::Member(l) = unparen(&b.left) else { return None };
    let MemberProp::Ident(f) = &l.prop else { return None };
    if !is_ident(&l.obj, &pk) {
        return None;
    }
    match unparen(&b.right) {
        Expr::Member(r) if is_ident(&r.obj, &pk) => match &r.prop {
            MemberProp::Computed(c) => match unparen(&c.expr) {
                Expr::Lit(Lit::Num(n)) if n.value >= 0.0 && n.value.fract() == 0.0 && n.value < 65536.0 => Some(Helper { field: f.sym.clone(), index: Some(n.value as u32) }),
                _ => None,
            },
            _ => None,
        },
        e if is_ident(e, &pk) => Some(Helper { field: f.sym.clone(), index: None }),
        _ => None,
    }
}

fn function_helper(f: &Function) -> Option<Helper> {
    if f.params.len() != 1 || f.is_generator || f.is_async {
        return None;
    }
    match f.body.as_ref()?.stmts.as_slice() {
        [Stmt::Return(ReturnStmt { arg: Some(e), .. })] => helper_form(&f.params[0].pat, e),
        _ => None,
    }
}

fn arrow_helper(a: &ArrowExpr) -> Option<Helper> {
    if a.params.len() != 1 || a.is_async || a.is_generator {
        return None;
    }
    match &*a.body {
        ArrowFunctionBody::Expr(e) => helper_form(&a.params[0], e),
        ArrowFunctionBody::FunctionBody(b) => match b.stmts.as_slice() {
            [Stmt::Return(ReturnStmt { arg: Some(e), .. })] => helper_form(&a.params[0], e),
            _ => None,
        },
    }
}

/// What makes a body not inlinable, and its size in nodes.
struct Shape {
    why: Option<&'static str>,
    cost: usize,
    /// A function's body (not a method's): `this` there is no receiver chisel has.
    function: bool,
}

impl Visit for Shape {
    fn visit_expr(&mut self, e: &Expr) {
        if !matches!(e, Expr::Paren(_)) {
            self.cost += 1;
        }
        let why = match e {
            Expr::Fn(_) | Expr::Arrow(_) | Expr::Class(_) => Some("a closure"),
            Expr::This(_) if self.function => Some("`this` in a function"),
            Expr::Yield(_) | Expr::Await(_) => Some("yield or await"),
            Expr::SuperProp(_) => Some("super"),
            Expr::MetaProp(_) => Some("new.target or import.meta"),
            Expr::Ident(id) if &*id.sym == "arguments" => Some("arguments"),
            Expr::Unary(u) if u.op == UnaryOp::Delete => Some("delete"),
            Expr::Call(c) if !matches!(c.callee, Callee::Expr(_)) => Some("super or import()"),
            Expr::PrivateName(_) => Some("a private name"),
            Expr::Invalid(_) => Some("an invalid node"),
            _ => None,
        };
        if self.why.is_none() {
            self.why = why;
        }
        e.visit_children_with(self);
    }
    fn visit_member_prop(&mut self, p: &MemberProp) {
        if matches!(p, MemberProp::PrivateName(_)) && self.why.is_none() {
            self.why = Some("a private name");
        }
        p.visit_children_with(self);
    }
    fn visit_stmt(&mut self, s: &Stmt) {
        self.cost += 1;
        let why = match s {
            Stmt::Decl(Decl::Fn(_) | Decl::Class(_)) => Some("a closure"),
            Stmt::Decl(Decl::Var(v)) if v.kind == VarDeclKind::Var => Some("a `var` declaration"),
            Stmt::Decl(Decl::Var(v)) if !v.decls.iter().all(|d| matches!(d.name, Pat::Ident(_))) => Some("a destructuring declaration"),
            Stmt::Decl(Decl::Var(_)) => None,
            Stmt::Decl(_) => Some("a declaration of another kind"),
            Stmt::Labeled(_) => Some("a label"),
            Stmt::With(_) | Stmt::Debugger(_) => Some("a statement of another kind"),
            _ => None,
        };
        if self.why.is_none() {
            self.why = why;
        }
        s.visit_children_with(self);
    }
}

/// Whether a statement holds a `return`.
fn has_return(s: &Stmt) -> bool {
    struct R(bool);
    impl Visit for R {
        fn visit_return_stmt(&mut self, _: &ReturnStmt) {
            self.0 = true;
        }
        fn visit_function(&mut self, _: &Function) {}
        fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}
        fn visit_class(&mut self, _: &swc_core::ecma::ast::Class) {}
    }
    let mut r = R(false);
    s.visit_with(&mut r);
    r.0
}

/// How a statement list ends where it is one expression: no path returns, every path does, some do.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ends {
    Never,
    Always,
    Some,
}

/// How `list` ends when it is made one expression ([`Inliner::conv`]), whatever follows it being
/// part of `list` (a branch that may fall through takes the code after it, so that code is
/// never written twice); `Err`: what cannot be.
fn expr_flow(list: &[&Stmt]) -> Result<Ends, &'static str> {
    for (i, s) in list.iter().enumerate() {
        let rest = &list[i + 1..];
        let tail = |side: Option<&Stmt>| -> Result<Ends, &'static str> {
            let mut l: Vec<&Stmt> = side.into_iter().collect();
            l.extend_from_slice(rest);
            Ok(if expr_flow(&l)? == Ends::Always { Ends::Always } else { Ends::Some })
        };
        match s {
            Stmt::Decl(Decl::Var(_)) | Stmt::Expr(_) | Stmt::Empty(_) => {}
            Stmt::Return(_) => return Ok(Ends::Always),
            Stmt::Block(b) => {
                let mut l: Vec<&Stmt> = b.stmts.iter().collect();
                l.extend_from_slice(rest);
                return expr_flow(&l);
            }
            Stmt::If(f) => {
                let c = expr_flow(&[&*f.cons])?;
                let a = match &f.alt {
                    Some(a) => expr_flow(&[&**a])?,
                    None => Ends::Never,
                };
                match (c, a) {
                    (Ends::Always, Ends::Always) => return Ok(Ends::Always),
                    (Ends::Never, Ends::Never) => {}
                    _ if rest.is_empty() => return Ok(Ends::Some),
                    (Ends::Always, _) => return tail(f.alt.as_deref()),
                    (_, Ends::Always) => return tail(Some(&f.cons)),
                    _ => return Err("a return in a branch the code after it runs on"),
                }
            }
            Stmt::Switch(sw) => {
                // Cases that return, a case with no statements falling through to the next, the
                // `default` last: a chain of `===` tests (a switch compares strictly, in order).
                let n = sw.cases.len();
                for (j, c) in sw.cases.iter().enumerate() {
                    if c.test.is_none() && j + 1 != n {
                        return Err("a `default` that is not the last case");
                    }
                    if c.cons.is_empty() {
                        if j + 1 == n {
                            return Err("a last case with no statements");
                        }
                        continue;
                    }
                    if expr_flow(&c.cons.iter().collect::<Vec<_>>())? != Ends::Always {
                        return Err("a case that does not return");
                    }
                }
                let has_default = sw.cases.last().is_some_and(|c| c.test.is_none());
                return if has_default { Ok(Ends::Always) } else { tail(None) };
            }
            Stmt::For(_) | Stmt::ForIn(_) | Stmt::ForOf(_) | Stmt::While(_) | Stmt::DoWhile(_) => return Err("a loop"),
            Stmt::Throw(_) => return Err("a throw"),
            Stmt::Try(_) => return Err("a try"),
            _ => return Err("a statement of another kind"),
        }
    }
    Ok(Ends::Never)
}

/// The form of a body ([`Form`]), or why it has none.
fn form_of(stmts: &[Stmt]) -> Result<Form, &'static str> {
    let line = stmts.iter().enumerate().all(|(i, s)| match s {
        Stmt::Decl(Decl::Var(_)) | Stmt::Expr(_) | Stmt::Empty(_) => true,
        Stmt::Return(_) => i + 1 == stmts.len(),
        _ => false,
    });
    if line {
        return Ok(Form::Line);
    }
    let all: Vec<&Stmt> = stmts.iter().collect();
    let err = match expr_flow(&all) {
        Ok(_) => return Ok(Form::Branch),
        Err(e) => e,
    };
    // The statements before the first that holds a `return` are the caller's statements.
    let first = stmts.iter().position(has_return).unwrap_or(stmts.len());
    if first > 0 && expr_flow(&all[first..]).is_ok() {
        return Ok(Form::Stmts);
    }
    Err(err)
}

/// Every path through the body returns.
fn always_returns(stmts: &[Stmt]) -> bool {
    let all: Vec<&Stmt> = stmts.iter().collect();
    let first = stmts.iter().position(has_return).unwrap_or(stmts.len());
    first < stmts.len() && expr_flow(&all[first..]) == Ok(Ends::Always)
}

/// The values a body returns (outside the functions in it).
fn returns(stmts: &[Stmt]) -> Vec<Option<Expr>> {
    struct R(Vec<Option<Expr>>);
    impl Visit for R {
        fn visit_return_stmt(&mut self, r: &ReturnStmt) {
            self.0.push(r.arg.as_deref().cloned());
        }
        fn visit_function(&mut self, _: &Function) {}
        fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}
        fn visit_class(&mut self, _: &swc_core::ecma::ast::Class) {}
    }
    let mut r = R(Vec::new());
    for s in stmts {
        s.visit_with(&mut r);
    }
    r.0
}

/// A new instance of a class of `classes` that the expression builds (`new C`, a `?:` of two, the
/// last of a sequence).
fn built_new(e: &Expr, classes: &HashMap<Key, BytePos>) -> Option<BytePos> {
    match unparen(e) {
        Expr::New(n) => match unparen(&n.callee) {
            Expr::Ident(id) => classes.get(&key(id)).copied(),
            _ => None,
        },
        Expr::Cond(c) => {
            let (a, b) = (built_new(&c.cons, classes)?, built_new(&c.alt, classes)?);
            (a == b).then_some(a)
        }
        Expr::Seq(s) => built_new(s.exprs.last()?, classes),
        _ => None,
    }
}

fn ret_of(stmts: &[Stmt], classes: &HashMap<Key, BytePos>) -> Ret {
    if !always_returns(stmts) {
        return Ret::Unknown;
    }
    let rs = returns(stmts);
    if rs.iter().all(|r| matches!(r.as_ref().map(unparen), Some(Expr::This(_)))) {
        return Ret::This;
    }
    let mut class = None;
    for r in rs {
        let Some(c) = r.as_ref().and_then(|e| built_new(e, classes)) else { return Ret::Unknown };
        if class.is_some_and(|k| k != c) {
            return Ret::Unknown;
        }
        class = Some(c);
    }
    class.map_or(Ret::Unknown, |c| Ret::Class(c, true))
}

/// The bindings a body declares, at any depth.
fn locals_of(stmts: &[Stmt]) -> Vec<Key> {
    struct L(Vec<Key>);
    impl Visit for L {
        fn visit_var_declarator(&mut self, d: &VarDeclarator) {
            let mut ids = HashSet::new();
            d.name.visit_with(&mut PatIds(&mut ids));
            let mut ids: Vec<Key> = ids.into_iter().collect();
            ids.sort_by(|a, b| a.0.cmp(&b.0));
            self.0.extend(ids);
            d.init.visit_with(self);
        }
        fn visit_catch_clause(&mut self, c: &CatchClause) {
            if let Some(p) = &c.param {
                let mut ids = HashSet::new();
                p.visit_with(&mut PatIds(&mut ids));
                self.0.extend(ids);
            }
            c.body.visit_with(self);
        }
        fn visit_function(&mut self, _: &Function) {}
        fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}
        fn visit_class(&mut self, _: &swc_core::ecma::ast::Class) {}
    }
    let mut l = L(Vec::new());
    for s in stmts {
        s.visit_with(&mut l);
    }
    l.0
}

#[allow(clippy::too_many_arguments)]
fn body_of(params: Option<Vec<Param>>, why: Option<&'static str>, stmts: Vec<Stmt>, pos: BytePos, declared: &Declared, classes: &HashMap<Key, BytePos>, function: bool) -> Body {
    let mut why = why.or(params.is_none().then_some("a parameter pattern"));
    let params = params.unwrap_or_default();
    let mut form = Form::Line;
    if why.is_none() {
        match form_of(&stmts) {
            Ok(Form::Branch) if !on("branch") => why = Some("a branch (off)"),
            Ok(Form::Stmts) if !on("stmts") || !on("branch") => why = Some("statements (off)"),
            Ok(f) => form = f,
            Err(e) => why = Some(e),
        }
    }
    let mut shape = Shape { why: None, cost: 0, function };
    for s in &stmts {
        s.visit_with(&mut shape);
    }
    for p in &params {
        if let Some(d) = &p.default {
            d.visit_with(&mut shape);
        }
    }
    if why.is_none() {
        why = shape.why;
    }
    let mut ret = ret_of(&stmts, classes);
    if ret == Ret::Unknown {
        if let Some(c) = declared.results.get(&pos) {
            ret = Ret::Class(*c, false);
        } else if declared.number_results.contains(&pos) {
            ret = Ret::Number;
        }
    }
    let mut t = Targets::default();
    for s in &stmts {
        s.visit_with(&mut t);
    }
    let locals = locals_of(&stmts);
    let this_first = this_first(&stmts);
    Body { params, stmts, why_not: why, form, cost: shape.cost, ret, assigned: t.0, locals, this_first }
}

/// Whether the first thing a body does that could throw or run code is reading a field of `this`
/// (literals, bindings, reads of other things and `*Like` helpers' reads before it; a test is no
/// such read, a site may decide it).
fn this_first(stmts: &[Stmt]) -> bool {
    #[derive(PartialEq)]
    enum At {
        Found,
        Clean,
        Blocked,
    }
    fn walk(e: &Expr) -> At {
        let seq = |es: &mut dyn Iterator<Item = &Expr>| {
            for x in es {
                match walk(x) {
                    At::Clean => {}
                    other => return other,
                }
            }
            At::Clean
        };
        match e {
            Expr::Ident(_) | Expr::Lit(_) | Expr::This(_) => At::Clean,
            Expr::Paren(x) => walk(&x.expr),
            Expr::Member(m) if matches!(unparen(&m.obj), Expr::This(_)) => At::Found,
            Expr::Member(m) => match walk(&m.obj) {
                At::Clean => match &m.prop {
                    MemberProp::Computed(k) => walk(&k.expr),
                    _ => At::Clean,
                },
                other => other,
            },
            Expr::Array(a) => match a.elems.iter().map(|x| x.as_ref().filter(|x| x.spread.is_none()).map(|x| &*x.expr)).collect::<Option<Vec<_>>>() {
                Some(xs) => seq(&mut xs.into_iter()),
                None => At::Blocked,
            },
            Expr::New(n) => {
                let args: Vec<&Expr> = n.args.iter().flatten().map(|a| &*a.expr).collect();
                match seq(&mut std::iter::once(&*n.callee).chain(args)) {
                    At::Clean => At::Blocked,
                    other => other,
                }
            }
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return At::Blocked };
                let head = walk(callee);
                if head != At::Clean {
                    return head;
                }
                match seq(&mut c.args.iter().map(|a| &*a.expr)) {
                    At::Clean => At::Blocked,
                    other => other,
                }
            }
            Expr::Bin(b) if !matches!(b.op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr | BinaryOp::NullishCoalescing) => match walk(&b.left) {
                At::Clean => match walk(&b.right) {
                    At::Clean => At::Blocked,
                    other => other,
                },
                other => other,
            },
            Expr::Bin(b) => match walk(&b.left) {
                At::Found => At::Found,
                _ => At::Blocked,
            },
            Expr::Unary(u) if u.op != UnaryOp::Delete => match walk(&u.arg) {
                At::Clean => At::Blocked,
                other => other,
            },
            _ => At::Blocked,
        }
    }
    for s in stmts {
        let at = match s {
            Stmt::Empty(_) => At::Clean,
            Stmt::Decl(Decl::Var(v)) => {
                let mut at = At::Clean;
                for d in &v.decls {
                    at = d.init.as_deref().map_or(At::Clean, walk);
                    if at != At::Clean {
                        break;
                    }
                }
                at
            }
            Stmt::Expr(es) => walk(&es.expr),
            Stmt::Return(r) => return r.arg.as_deref().is_some_and(|a| walk(a) == At::Found),
            _ => At::Blocked,
        };
        match at {
            At::Clean => {}
            At::Found => return true,
            At::Blocked => return false,
        }
    }
    false
}

fn function_body(f: &Function, declared: &Declared, classes: &HashMap<Key, BytePos>, function: bool) -> Body {
    let why = if f.is_generator || f.is_async { Some("a generator or an async method") } else if f.body.is_none() { Some("no body") } else { None };
    let params = f.params.iter().map(|p| param_of(&p.pat)).collect::<Option<Vec<_>>>();
    let stmts = f.body.as_ref().map(|b| b.stmts.clone()).unwrap_or_default();
    body_of(params, why, stmts, f.span.lo, declared, classes, function)
}

/// A method's body as this pass reads it, for a measurement (`infer::sites`): its size in nodes,
/// why it is not inlinable (`None`: it is) and its form (`line`, `branch`, `stmts`).
pub(crate) fn measure(f: &Function) -> (usize, Option<&'static str>, &'static str) {
    let b = function_body(f, &Declared::default(), &HashMap::new(), false);
    let form = match b.form {
        Form::Line => "line",
        Form::Branch => "branch",
        Form::Stmts => "stmts",
    };
    (b.cost, b.why_not, form)
}

/// An arrow function's body as a function's: an expression body is its `return`.
fn arrow_body(a: &ArrowExpr, declared: &Declared, classes: &HashMap<Key, BytePos>) -> Body {
    let why = if a.is_generator || a.is_async { Some("a generator or an async function") } else { None };
    let params = a.params.iter().map(param_of).collect::<Option<Vec<_>>>();
    let stmts = match &*a.body {
        ArrowFunctionBody::Expr(e) => vec![Stmt::Return(ReturnStmt { span: e.span(), arg: Some(e.clone()) })],
        ArrowFunctionBody::FunctionBody(b) => b.stmts.clone(),
    };
    body_of(params, why, stmts, a.span.lo, declared, classes, true)
}

impl Registry {
    fn build(graph: &ModuleGraph, g: &Global, known: Known, program: Program) -> Registry {
        let mut r = Registry {
            classes: HashMap::new(),
            by_pos: HashMap::new(),
            any_class: HashMap::new(),
            helpers: HashMap::new(),
            fns: HashMap::new(),
            fn_bodies: HashMap::new(),
            typed_fns: HashSet::new(),
            num_params: graph.types.bindings.clone(),
            gate_fns: HashMap::new(),
            declared: graph.declared.clone(),
            unresolved: graph.modules.iter().map(|m| m.unresolved_ctxt).collect(),
            dense_fields: graph
                .types
                .fields
                .iter()
                .map(|(c, fs)| (*c, fs.iter().filter(|(_, h)| matches!(h, crate::types::Hint::Dense(_))).map(|(n, _)| Atom::from(n.as_str())).collect()))
                .collect(),
            this_methods: HashMap::new(),
            known,
        };
        let mut decls: Vec<&ClassDecl> = Vec::new();
        for m in &graph.modules {
            for item in &m.module.body {
                match item_decl(item) {
                    Some(Decl::Class(c)) => {
                        r.any_class.insert(key(&c.ident), c.class.span.lo);
                        decls.push(c);
                    }
                    Some(Decl::Fn(f)) => {
                        r.fns.insert(key(&f.ident), f.function.span.lo);
                        if let Some(h) = function_helper(&f.function) {
                            r.helpers.insert(key(&f.ident), h);
                        }
                    }
                    Some(Decl::Var(v)) => {
                        for d in &v.decls {
                            let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) else { continue };
                            match unparen(init) {
                                Expr::Arrow(a) => {
                                    r.fns.insert(key(&b.id), a.span.lo);
                                    if v.kind == VarDeclKind::Const {
                                        if let Some(h) = arrow_helper(a) {
                                            r.helpers.insert(key(&b.id), h);
                                        }
                                    }
                                }
                                Expr::Fn(f) => {
                                    r.fns.insert(key(&b.id), f.function.span.lo);
                                    if v.kind == VarDeclKind::Const {
                                        if let Some(h) = function_helper(&f.function) {
                                            r.helpers.insert(key(&b.id), h);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // What the whole program does to its classes' members (`Proof`): the methods `this.m(…)`
        // reaches in an ordinary class, and which members of a typed class are its own.
        let mut program = program;
        if program.free.is_empty() {
            // (An empty reading, `rebuildable`'s: the globals still tell a symbol key.)
            program.free = r.unresolved.clone();
        }
        let proof = Proof::new(program, &decls, &r.any_class);
        if on("methods") {
            r.this_methods = this_methods(graph, &proof, &r.any_class);
        }
        for c in decls {
            let pos = c.class.span.lo;
            let k = key(&c.ident);
            let Some(fs) = graph.types.typed.get(&pos) else { continue };
            // A typed class's number fields keep a contract where they have an initialiser (the
            // engine's rule: a typed field with none is a hint).
            let valued: HashSet<&str> = c
                .class
                .body
                .iter()
                .filter_map(|m| match m {
                    ClassMember::ClassProp(p) if !p.is_static && p.value.is_some() => match &p.key {
                        PropName::Ident(n) => Some(&*n.sym),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            let fields = fs
                .iter()
                .map(|(n, t)| Field { name: Atom::from(n.as_str()), num: t.is_some(), int: *t == Some(NumType::I32), contract: t.is_some() && valued.contains(n.as_str()) })
                .collect();
            let mut class = class_of(c, fields, &graph.declared, &r.any_class);
            proof.settle(&k, &mut class);
            r.by_pos.insert(pos, k.clone());
            r.classes.insert(k, class);
        }
        // The functions whose binding never changes.
        for m in &graph.modules {
            for item in &m.module.body {
                match item_decl(item) {
                    Some(Decl::Fn(f)) if !g.assigned.contains(&key(&f.ident)) => {
                        let body = function_body(&f.function, &graph.declared, &r.any_class, true);
                        let t = &graph.types;
                        let at = f.function.span.lo;
                        if let Some(ty) = t.gates.get(&at) {
                            r.gate_fns.insert(*ty, f.ident.clone());
                        }
                        if t.gates.contains_key(&at) || t.results.contains_key(&at) || f.function.params.iter().any(|p| matches!(&p.pat, Pat::Ident(b) if t.bindings.contains_key(&b.id.span.lo))) {
                            r.typed_fns.insert(key(&f.ident));
                        }
                        r.fn_bodies.insert(key(&f.ident), (f.ident.sym.to_string(), body));
                    }
                    Some(Decl::Var(v)) => {
                        for d in &v.decls {
                            let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) else { continue };
                            if v.kind == VarDeclKind::Var || g.assigned.contains(&key(&b.id)) {
                                continue;
                            }
                            let t = &graph.types;
                            let typed = |at: BytePos, params: &mut dyn Iterator<Item = &Pat>| {
                                t.gates.contains_key(&at) || t.results.contains_key(&at) || params.fold(false, |any, p| any || matches!(p, Pat::Ident(b) if t.bindings.contains_key(&b.id.span.lo)))
                            };
                            let body = match unparen(init) {
                                Expr::Arrow(a) => {
                                    if typed(a.span.lo, &mut a.params.iter()) {
                                        r.typed_fns.insert(key(&b.id));
                                    }
                                    arrow_body(a, &graph.declared, &r.any_class)
                                }
                                // A named function expression's own name is a binding of its body.
                                Expr::Fn(f) if f.ident.is_none() => {
                                    if typed(f.function.span.lo, &mut f.function.params.iter().map(|p| &p.pat)) {
                                        r.typed_fns.insert(key(&b.id));
                                    }
                                    function_body(&f.function, &graph.declared, &r.any_class, true)
                                }
                                _ => continue,
                            };
                            r.fn_bodies.insert(key(&b.id), (b.id.sym.to_string(), body));
                        }
                    }
                    _ => {}
                }
            }
        }
        r.settle_rets();
        r
    }

    /// The bodies that return an instance they build through a call (`return this.clone()`,
    /// `return fromArray([…])`): a fixpoint over the methods and the functions.
    fn settle_rets(&mut self) {
        #[derive(Clone)]
        enum Loc {
            Member(Key, u8, Atom),
            Fn(Key),
        }
        let mut locs = Vec::new();
        for (k, c) in &self.classes {
            for (kind, map) in [(0u8, &c.methods), (1, &c.getters), (2, &c.statics), (3, &c.static_getters)] {
                for name in map.keys() {
                    locs.push(Loc::Member(k.clone(), kind, name.clone()));
                }
            }
        }
        for k in self.fn_bodies.keys() {
            locs.push(Loc::Fn(k.clone()));
        }
        loop {
            let mut updates = Vec::new();
            for l in &locs {
                let (body, this) = match l {
                    Loc::Member(k, kind, n) => {
                        let c = &self.classes[k];
                        let map = match kind {
                            0 => &c.methods,
                            1 => &c.getters,
                            2 => &c.statics,
                            _ => &c.static_getters,
                        };
                        let this = (*kind < 2).then(|| self.any_class[k]);
                        (&map[n], this)
                    }
                    Loc::Fn(k) => (&self.fn_bodies[k].1, None),
                };
                if matches!(body.ret, Ret::Class(_, true) | Ret::This) || !always_returns(&body.stmts) {
                    continue;
                }
                let mut class = None;
                let mut ok = true;
                for r in returns(&body.stmts) {
                    match r.as_ref().and_then(|e| self.built_by(e, this)) {
                        Some(c) if class.is_none_or(|k| k == c) => class = Some(c),
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if let (true, Some(c)) = (ok, class) {
                    updates.push((l.clone(), c));
                }
            }
            if updates.is_empty() {
                break;
            }
            for (l, c) in updates {
                let body = match &l {
                    Loc::Member(k, kind, n) => {
                        let cls = self.classes.get_mut(k).unwrap();
                        let map = match kind {
                            0 => &mut cls.methods,
                            1 => &mut cls.getters,
                            2 => &mut cls.statics,
                            _ => &mut cls.static_getters,
                        };
                        map.get_mut(n).unwrap()
                    }
                    Loc::Fn(k) => &mut self.fn_bodies.get_mut(k).unwrap().1,
                };
                body.ret = Ret::Class(c, true);
            }
        }
    }

    /// The class of the instance `e` builds (never null), `this` being an instance of `this`.
    fn built_by(&self, e: &Expr, this: Option<BytePos>) -> Option<BytePos> {
        let of = |b: &Body, recv: Option<BytePos>| match b.ret {
            Ret::Class(c, true) => Some(c),
            Ret::This => recv,
            _ => None,
        };
        match unparen(e) {
            Expr::This(_) => this,
            Expr::New(_) => built_new(e, &self.any_class),
            Expr::Cond(c) => {
                let (a, b) = (self.built_by(&c.cons, this)?, self.built_by(&c.alt, this)?);
                (a == b).then_some(a)
            }
            Expr::Seq(s) => self.built_by(s.exprs.last()?, this),
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return None };
                match unparen(callee) {
                    Expr::Ident(f) => of(&self.fn_bodies.get(&key(f))?.1, None),
                    Expr::Member(m) => {
                        let MemberProp::Ident(n) = &m.prop else { return None };
                        if let Expr::Ident(id) = unparen(&m.obj) {
                            if let Some(cls) = self.classes.get(&key(id)) {
                                return of(cls.statics.get(&n.sym)?, None);
                            }
                        }
                        let recv = self.built_by(&m.obj, this)?;
                        of(self.class_at(recv)?.methods.get(&n.sym)?, Some(recv))
                    }
                    _ => None,
                }
            }
            Expr::Member(m) => {
                let MemberProp::Ident(n) = &m.prop else { return None };
                if let Expr::Ident(id) = unparen(&m.obj) {
                    if let Some(cls) = self.classes.get(&key(id)) {
                        return of(cls.static_getters.get(&n.sym)?, None);
                    }
                }
                let recv = self.built_by(&m.obj, this)?;
                of(self.class_at(recv)?.getters.get(&n.sym)?, Some(recv))
            }
            _ => None,
        }
    }
}



fn class_of(c: &ClassDecl, fields: Vec<Field>, declared: &Declared, classes: &HashMap<Key, BytePos>) -> Class {
    let mut cls = Class {
        key: key(&c.ident),
        name: c.ident.sym.to_string(),
        fields,
        field_inits: Vec::new(),
        ctor: None,
        ctor_why: None,
        methods: HashMap::new(),
        getters: HashMap::new(),
        statics: HashMap::new(),
        static_getters: HashMap::new(),
        refused: HashMap::new(),
        extends: c.class.super_class.is_some(),
    };
    for m in &c.class.body {
        match m {
            ClassMember::Constructor(k) => {
                let Some(b) = &k.body else { continue };
                let params = k
                    .params
                    .iter()
                    .map(|p| match p {
                        ParamOrTsParamProp::Param(p) => param_of(&p.pat),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>();
                match params {
                    Some(ps) => cls.ctor = Some(body_of(Some(ps), None, b.stmts.clone(), k.span.lo, declared, classes, false)),
                    None => cls.ctor_why = Some("a constructor parameter pattern"),
                }
            }
            ClassMember::ClassProp(p) if !p.is_static => {
                if let (PropName::Ident(n), Some(v)) = (&p.key, &p.value) {
                    match cls.field(&n.sym) {
                        Some(i) => cls.field_inits.push((i, (**v).clone())),
                        None => cls.ctor_why = Some("a property that is no field"),
                    }
                }
            }
            ClassMember::Method(mm) => {
                let PropName::Ident(n) = &mm.key else { continue };
                let body = function_body(&mm.function, declared, classes, false);
                let map = match (mm.is_static, mm.kind) {
                    (false, MethodKind::Method) => &mut cls.methods,
                    (false, MethodKind::Getter) => &mut cls.getters,
                    (true, MethodKind::Method) => &mut cls.statics,
                    (true, MethodKind::Getter) => &mut cls.static_getters,
                    _ => continue,
                };
                map.insert(n.sym.clone(), body);
            }
            _ => {}
        }
    }
    cls
}

// ---- the proof that a class's members are its own ----------------------------------------------

/// A kind of class member a call or a read reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MemberKind {
    /// An instance method, called.
    Method,
    /// An instance getter, read.
    Getter,
    /// A static method, called on the class's name.
    Static,
    /// A static getter, read on the class's name.
    StaticGetter,
}

/// What a write may reach ([`Write`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Reach {
    /// Any object.
    Any,
    /// An instance of the class (by its binding) or of a class below it: `this` in its own code.
    Below(Key),
    /// An instance of exactly the class: what `new K(…)` made.
    Exact(Key),
    /// An instance of a class the program uses as a value: what `new X(…)` makes of a name that is
    /// no class's.
    Values,
    /// The class itself: its own static members.
    Static(Key),
    /// The class's prototype (`K.prototype`): what its instances and those of the classes below it
    /// find there.
    Proto(Key),
}

/// The name a write gives (`Write`): one, or any name that starts with a prefix (`o["on" + k]`; an
/// empty one: any name).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Name {
    Is(Atom),
    Prefix(String),
}

/// A write of a property: its name, what it may reach, whether it defines (`Object.defineProperty`,
/// another prototype: what an accessor of the prototype does not stop, as it stops an assignment)
/// or deletes (which takes nothing from an object but its own properties: it matters where the
/// object may be a prototype), where it is (for the log), and where its object and its key are
/// (for what the inference says of them, [`Program::refine`]).
#[derive(Clone, Debug)]
pub(crate) struct Write {
    pub(crate) name: Name,
    pub(crate) reach: Reach,
    pub(crate) define: bool,
    pub(crate) delete: bool,
    pub(crate) what: String,
    pub(crate) target: Option<(BytePos, BytePos)>,
    pub(crate) key: Option<(BytePos, BytePos)>,
}

/// What a prototype or a constructor taken as a value is taken off ([`Leak`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Via {
    /// `x.prototype`: `x` a class.
    Prototype,
    /// `Object.getPrototypeOf(x)`, `x.__proto__`: `x` an instance.
    InstanceProto,
    /// `x.constructor`: `x` an instance.
    Constructor,
}

/// A prototype or a constructor taken as a value (passed, stored, returned: anything but the
/// object of a member or an operand of a comparison), what it is taken off (`reach`: what `x` may
/// be, as a write's object), where it is (for the log) and where `x` is (for the inference).
#[derive(Clone, Debug)]
pub(crate) struct Leak {
    pub(crate) via: Via,
    pub(crate) reach: Reach,
    pub(crate) what: String,
    pub(crate) target: Option<(BytePos, BytePos)>,
}

/// What the whole program does that a proof that a class's member is its own is held against
/// ([`Proof`], `getters.rs`), read off every module the linker has (what ships and what does not):
///
/// - **Every write of a property** ([`Write`]): an assignment (`x.m = v`, `x.m op= v`, `x.m++`,
///   `x["m"] = v`, a pattern's target, `super.m = v`, `Object.assign(t, { m })`, `Reflect.set(o,
///   "m", v)`) gives an object an own property `m` (a call `o.m()` finds it before its
///   prototype's method); a definition (`Object.defineProperty(o, "m", d)`,
///   `Reflect.defineProperty`, `Object.defineProperties(o, { m })`, `o.__defineGetter__("m", f)`,
///   another prototype) does what even an accessor of the prototype does not stop; a deletion
///   (`delete x.m`, `Reflect.deleteProperty`) takes a member off a prototype. A computed key gives
///   its string's name, a name its string's head starts with (`"on" + k`), or any name: unless it
///   is a number (a numeric literal, arithmetic, `Math`'s functions, a binding every value of which
///   is one: an index, whose names are `NaN` and `Infinity` among those a member may have) or a
///   symbol. `Object.assign` of a source that is no literal of plain keys gives any name; so do
///   `Object` and `Reflect` (or one of their writing functions) used as values, on any object.
/// - **What each may reach** ([`Reach`]): `this` in a class's own code an instance of that class
///   or of one below it, `new K(…)` (or a binding bound once to one) an instance of `K`, a class's
///   name its static side, `K.prototype` its prototype, an object made right there (a literal, a
///   function, `new` of a global's constructor but `Proxy`'s, a binding bound once to one)
///   nothing; `new X(…)` of what is no class's name an instance of a class used as a value, and
///   anything else any object, which chisel's inference may tell ([`Program::refine`]).
/// - **The prototypes and the constructors taken as values** ([`Leak`]), and the top-level classes
///   used as values.
/// - **The classes out of view**: the bindings a class this pass does not read extends or mentions
///   in its `extends` (a class expression, a class declared inside a function, a mixin's argument),
///   and, where some class extends what is neither a class's name nor a global (a mixin), every
///   top-level class used as a value (an argument, a stored value), which may be what it extends.
///
/// **The rule a typed class's member is held to** (`writes`, `leaks`) is what the program visibly
/// does to that class: a write whose object is known (by its form or by the inference) to be an
/// instance of the class or of one below it (`this` in their code among them), its prototype or a
/// prototype below it, or the class itself; a prototype or a constructor taken as a value off what
/// is known to be the class's (`C.prototype` passed somewhere, `Object.getPrototypeOf(c)` of a
/// known instance not merely compared), the class itself used as a value for its static members.
/// A write whose object nothing classifies (anything, an instance of a class used as a value),
/// whatever its key, and a prototype or a constructor taken off such an object are trusted not to
/// reach a typed class, as a declaration that names one is trusted to hold one: a class with typed
/// fields has its members its own, and one replaced through an untyped reference is not seen.
/// **`CHISEL_INLINE_STRICT=1`** holds them to every write instead ([`strict`]): one whose object
/// nothing classifies reaches any object, a deletion on any object any prototype where one is
/// taken off what nothing classifies, a write on any object a class's static side where the class
/// is used as a value or a constructor is taken off such an object.
#[derive(Default)]
pub(crate) struct Program {
    pub(crate) writes: Vec<Write>,
    /// The writes by the name they give, and those that give names by a prefix.
    by_name: HashMap<Atom, Vec<usize>>,
    prefixed: Vec<usize>,
    pub(crate) unseen: HashSet<Key>,
    /// The top-level classes used as values: anywhere but as what `new` makes, what a top-level
    /// class extends, the object of a member or the right of `instanceof`.
    pub(crate) values: HashSet<Key>,
    /// The bindings something assigns (a class's binding so written is no longer the class).
    pub(crate) assigned: HashSet<Key>,
    pub(crate) leaks: Vec<Leak>,
    /// The names member writes spell (`x.m = v`, `x["m"]++`, a pattern's target), on whatever object.
    spelled: HashSet<Atom>,
    /// The contexts of the modules' free names (globals).
    pub(crate) free: HashSet<SyntaxContext>,
    /// The rule of `CHISEL_INLINE_STRICT=1` ([`strict`]).
    pub(crate) strict: bool,
}

/// Whether the proof holds a typed class's members to every write of the program, one whose
/// object nothing classifies too (`CHISEL_INLINE_STRICT=1`; see [`Program`]).
pub(crate) fn strict() -> bool {
    static STRICT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STRICT.get_or_init(|| std::env::var("CHISEL_INLINE_STRICT").is_ok_and(|v| v == "1"))
}

/// Whether a write's or a leak's object is one nothing classifies.
fn unclassified(r: &Reach) -> bool {
    matches!(r, Reach::Any | Reach::Values)
}

impl Program {
    /// Whether `r` may reach an instance of the class `k` (or of a class below it) or what such an
    /// instance finds on its prototype: `chain` tells `k` and the classes above it, `below` those
    /// below it.
    pub(crate) fn reaches(&self, r: &Reach, k: &Key, chain: &dyn Fn(&Key) -> bool, below: &dyn Fn(&Key) -> bool) -> bool {
        match r {
            Reach::Any => self.strict,
            Reach::Values => self.strict && self.values.iter().any(|v| v == k || below(v)),
            Reach::Below(x) => chain(x) || below(x),
            Reach::Exact(x) | Reach::Proto(x) => x == k || below(x),
            Reach::Static(_) => false,
        }
    }

    /// Whether `r` may reach the prototype an instance of `k` finds a member on (`k`'s, a class's
    /// above it, a class's below it).
    fn reaches_proto(&self, r: &Reach, chain: &dyn Fn(&Key) -> bool, below: &dyn Fn(&Key) -> bool) -> bool {
        match r {
            Reach::Any => {
                self.strict
                    && self.leaks.iter().any(|l| {
                        l.via != Via::Constructor
                            && match &l.reach {
                                Reach::Static(p) | Reach::Below(p) | Reach::Exact(p) => chain(p) || below(p),
                                _ => true,
                            }
                    })
            }
            Reach::Proto(x) => chain(x) || below(x),
            _ => false,
        }
    }

    /// Whether `r` may reach the class `k` itself (its static side).
    fn reaches_static(&self, r: &Reach, k: &Key) -> bool {
        match r {
            Reach::Any => self.strict && (self.values.contains(k) || self.leaks.iter().any(|l| l.via == Via::Constructor && unclassified(&l.reach))),
            Reach::Static(x) => x == k,
            _ => false,
        }
    }

    /// Why a prototype or a constructor taken as a value may let the program give an instance of
    /// `k`, the prototype it finds a member on, or `k` itself (`statics`) another member: one taken
    /// off what is known to be the class's (see the type's comment), or the class used as a value.
    pub(crate) fn leaks(&self, statics: bool, k: &Key, chain: &dyn Fn(&Key) -> bool, below: &dyn Fn(&Key) -> bool) -> Option<String> {
        for l in &self.leaks {
            let hit = match (statics, l.via, &l.reach) {
                (false, Via::Prototype, Reach::Static(x)) => x == k || below(x),
                (false, Via::InstanceProto, Reach::Below(x)) => chain(x) || below(x),
                (false, Via::InstanceProto, Reach::Exact(x)) => x == k || below(x),
                (true, Via::Constructor, Reach::Below(x)) => chain(x),
                (true, Via::Constructor, Reach::Exact(x)) => x == k,
                _ => false,
            };
            if hit {
                let what = match l.via {
                    Via::Constructor => "its class",
                    _ => "a prototype it finds a member on",
                };
                return Some(format!("{what} is taken as a value: {}", l.what));
            }
        }
        (statics && self.values.contains(k)).then(|| "the class is used as a value".to_string())
    }

    /// Why what the program writes may answer a call or a read of `name` of the kind on an
    /// instance of `k` (on `k`, for a static member) before the member its class declares: a write
    /// that may give such an object (or the prototype it finds the member on) a property of that
    /// name. An assignment does not pass an accessor, so a getter is held against definitions and
    /// deletions alone; a deletion only against a prototype.
    pub(crate) fn writes(&self, name: &Atom, kind: MemberKind, k: &Key, chain: &dyn Fn(&Key) -> bool, below: &dyn Fn(&Key) -> bool) -> Option<String> {
        let assignable = matches!(kind, MemberKind::Method | MemberKind::Static);
        let statics = matches!(kind, MemberKind::Static | MemberKind::StaticGetter);
        let hit = |w: &Write| {
            (w.define || w.delete || assignable)
                && if statics {
                    self.reaches_static(&w.reach, k)
                } else if w.delete {
                    self.reaches_proto(&w.reach, chain, below)
                } else {
                    self.reaches(&w.reach, k, chain, below)
                }
        };
        let named = self.by_name.get(name).into_iter().flatten();
        let prefixed = self.prefixed.iter().filter(|i| matches!(&self.writes[**i].name, Name::Prefix(p) if name.starts_with(p.as_str())));
        named.chain(prefixed).map(|i| &self.writes[*i]).find(|w| hit(w)).map(|w| match &w.name {
            Name::Is(_) => format!("`{name}` is {} on what may be one: {}", if w.delete { "deleted" } else if w.define { "defined" } else { "assigned" }, w.what),
            Name::Prefix(_) => format!("a name it does not spell is written on what may be one: {}", w.what),
        })
    }

    /// Whether a member write spells `name` anywhere, on whatever object (the rule of an ordinary
    /// class's `this.m(…)`, `Proof::refuse_by`, as it was).
    pub(crate) fn spelled(&self, name: &Atom) -> bool {
        self.spelled.contains(name)
    }

    /// The places the inference is asked about ([`Program::refine`]): the objects of the writes
    /// that may reach any object, and the keys of those that give any name.
    pub(crate) fn probes(&self) -> HashSet<(BytePos, BytePos)> {
        let writes = self.writes.iter().filter(|w| w.reach == Reach::Any).flat_map(|w| w.target.into_iter().chain(w.key.filter(|_| matches!(w.name, Name::Prefix(_)))));
        writes.chain(self.leaks.iter().filter(|l| l.reach == Reach::Any).filter_map(|l| l.target)).collect()
    }

    /// The writes and the leaks whose object nothing classifies by its form, told by what chisel's
    /// inference says of their objects and keys (`infer::Probe`): a number for a key is an index
    /// (whose names a member may have are `NaN` and `Infinity`); an object no class's instance is (a
    /// number, a string, an array, a typed array, a map, an object literal, a function) reaches
    /// nothing a proof is held against, an instance of a class that class's instances and those of
    /// the classes below it, a class its static side. The inference follows the declarations,
    /// TypeScript's word for what a value is. Under the default rule this makes a write visible (an
    /// object the inference knows to be a typed class's instance); under the strict one it also
    /// trusts that an object declared, say, `Float32Array` or a key declared `number` is one.
    /// `CHISEL_INLINE_OFF=writes-by-type` leaves it out. `classes`: the top-level classes by where
    /// their nodes start.
    pub(crate) fn refine(&mut self, probes: &HashMap<(BytePos, BytePos), crate::infer::Probe>, classes: &HashMap<BytePos, Key>) {
        use crate::infer::Probe;
        let probe = |at: Option<(BytePos, BytePos)>| at.and_then(|at| probes.get(&at).copied()).unwrap_or(Probe::Unknown);
        let mut writes = std::mem::take(&mut self.writes);
        let mut index: Vec<Write> = Vec::new();
        writes.retain_mut(|w| {
            if w.reach != Reach::Any {
                return true;
            }
            if matches!(w.name, Name::Prefix(_)) && w.key.is_some() && probe(w.key) == Probe::Number {
                for n in ["NaN", "Infinity", "-Infinity"] {
                    index.push(Write { name: Name::Is(Atom::from(n)), ..w.clone() });
                }
                return false;
            }
            match probe(w.target) {
                Probe::Plain | Probe::Number => false,
                Probe::Inst(c) => match classes.get(&c) {
                    Some(k) => {
                        w.reach = Reach::Below(k.clone());
                        true
                    }
                    // An instance of a class out of view (one below it would be seen extending it).
                    None => false,
                },
                Probe::Class(c) => match classes.get(&c) {
                    Some(k) => {
                        w.reach = Reach::Static(k.clone());
                        true
                    }
                    None => false,
                },
                Probe::Unknown => true,
            }
        });
        writes.extend(index);
        self.writes = writes;
        self.leaks.retain_mut(|l| {
            if l.reach != Reach::Any {
                return true;
            }
            match (l.via, probe(l.target)) {
                (_, Probe::Plain | Probe::Number) => false,
                (Via::Prototype, Probe::Class(c)) => match classes.get(&c) {
                    Some(k) => {
                        l.reach = Reach::Static(k.clone());
                        true
                    }
                    None => false,
                },
                (Via::InstanceProto | Via::Constructor, Probe::Inst(c)) => match classes.get(&c) {
                    Some(k) => {
                        l.reach = Reach::Below(k.clone());
                        true
                    }
                    None => false,
                },
                // An instance's `prototype`, a class's constructor or prototype: no class's own.
                (Via::Prototype, Probe::Inst(_)) | (Via::Constructor, Probe::Class(_)) => false,
                _ => true,
            }
        });
        self.index();
    }

    /// The writes by name ([`Program::writes`]).
    fn index(&mut self) {
        self.by_name.clear();
        self.prefixed.clear();
        for (i, w) in self.writes.iter().enumerate() {
            match &w.name {
                Name::Is(n) => self.by_name.entry(n.clone()).or_default().push(i),
                Name::Prefix(_) => self.prefixed.push(i),
            }
        }
    }

    /// Reads the whole program (see the type's comment).
    pub(crate) fn scan(graph: &ModuleGraph) -> Program {
        let mut classes: HashMap<Key, BytePos> = HashMap::new();
        for m in &graph.modules {
            for item in &m.module.body {
                if let Some(Decl::Class(c)) = item_decl(item) {
                    classes.insert(key(&c.ident), c.class.span.lo);
                }
            }
        }
        let top: HashSet<BytePos> = classes.values().copied().collect();
        let mut names = ClassNames(HashSet::new());
        for m in &graph.modules {
            m.module.visit_with(&mut names);
        }
        let free: HashSet<SyntaxContext> = graph.modules.iter().map(|m| m.unresolved_ctxt).collect();
        let bound = Bound::scan(graph, &classes, &names.0, &free);
        let mut s = Scan { top: &top, classes: &classes, declared: &names.0, free: &free, bound: &bound, this: ThisIs::Undefined, naming: None, path: String::new(), dynamic: false, held: false, out: Program::default() };
        for m in &graph.modules {
            s.this = ThisIs::Undefined;
            s.path = m.path.clone();
            m.module.visit_with(&mut s);
        }
        let dynamic = s.dynamic;
        let mut out = s.out;
        if dynamic {
            let values: Vec<Key> = out.values.iter().cloned().collect();
            out.unseen.extend(values);
        }
        out.assigned = bound.assigned;
        out.free = free;
        out.strict = strict();
        out.index();
        out.log("");
        out
    }

    /// `CHISEL_INLINE_SITES`: the writes of names nobody spells, with what each may reach.
    pub(crate) fn log(&self, when: &str) {
        if std::env::var_os("CHISEL_INLINE_SITES").is_none() {
            return;
        }
        for w in &self.writes {
            if let Name::Prefix(p) = &w.name {
                let how = if w.delete { " (deletes)" } else if w.define { " (defines)" } else { "" };
                sites_log(&format!("UNSPELLED{when} {:?}{how}{}: {}", w.reach, if p.is_empty() { String::new() } else { format!(" `{p}…`") }, w.what));
            }
        }
        for l in &self.leaks {
            sites_log(&format!("LEAK{when} {:?} off {:?}: {}", l.via, l.reach, l.what));
        }
    }
}

/// The bindings a class is declared under, at any depth.
struct ClassNames(HashSet<Key>);
impl Visit for ClassNames {
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.0.insert(key(&c.ident));
        c.visit_children_with(self);
    }
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        if let (Pat::Ident(b), Some(Expr::Class(_))) = (&d.name, d.init.as_deref().map(unparen)) {
            self.0.insert(key(&b.id));
        }
        d.visit_children_with(self);
    }
}

struct KeysOf<'a>(&'a mut HashSet<Key>);
impl Visit for KeysOf<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        self.0.insert(key(id));
    }
}

/// What a binding is bound to, where it is bound once (a `const`, a `let` or a `var` nothing
/// assigns again, a function's declaration).
#[derive(Clone, Debug, PartialEq)]
enum Init {
    /// An object made there that is no instance of a class of the program: a literal, a function,
    /// a class, `new` of a global's constructor (not `Proxy`'s) or of a class out of view.
    Fresh,
    /// An instance of exactly the top-level class: `new K(…)`.
    Exact(Key),
    /// What `new X(…)` makes of what is no class's name.
    Values,
    Symbol,
    Other,
}

/// Whether a value is a number (a BigInt counts: an index's digits either way): it is, it is where
/// those bindings are, or it may be anything.
#[derive(Clone, Debug)]
enum Num {
    Yes,
    Of(Vec<Key>),
    No,
}

impl Num {
    fn and(self, o: Num) -> Num {
        match (self, o) {
            (Num::No, _) | (_, Num::No) => Num::No,
            (Num::Yes, x) | (x, Num::Yes) => x,
            (Num::Of(mut a), Num::Of(b)) => {
                a.extend(b);
                Num::Of(a)
            }
        }
    }
}

/// The program's bindings as the scan reads a target and a key: what each is bound to, the ones
/// every value of which is a number, the ones something assigns.
struct Bound {
    inits: HashMap<Key, Init>,
    numbers: HashSet<Key>,
    assigned: HashSet<Key>,
}

fn is_free(free: &HashSet<SyntaxContext>, id: &Ident, names: &[&str]) -> bool {
    free.contains(&id.ctxt) && names.contains(&&*id.sym)
}

/// `Symbol.iterator`, `Symbol(…)`, `Symbol.for(…)`: a symbol, which no property name is.
fn is_symbol(e: &Expr, free: &HashSet<SyntaxContext>) -> bool {
    match unparen(e) {
        Expr::Member(m) => matches!(unparen(&m.obj), Expr::Ident(id) if is_free(free, id, &["Symbol"])),
        Expr::Call(c) => match &c.callee {
            Callee::Expr(f) => match unparen(f) {
                Expr::Ident(id) => is_free(free, id, &["Symbol"]),
                Expr::Member(m) => matches!(unparen(&m.obj), Expr::Ident(id) if is_free(free, id, &["Symbol"])) && matches!(&m.prop, MemberProp::Ident(n) if &*n.sym == "for"),
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

/// Whether `e` is a number (see [`Num`]): syntax alone, the bindings left to the fixpoint.
fn num_of(e: &Expr, free: &HashSet<SyntaxContext>) -> Num {
    match e {
        Expr::Lit(Lit::Num(_) | Lit::BigInt(_)) => Num::Yes,
        Expr::Paren(p) => num_of(&p.expr, free),
        Expr::Unary(u) if matches!(u.op, UnaryOp::Minus | UnaryOp::Plus | UnaryOp::Tilde) => Num::Yes,
        Expr::Update(_) => Num::Yes,
        Expr::Bin(b) => match b.op {
            BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::Exp | BinaryOp::BitOr | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::LShift | BinaryOp::RShift | BinaryOp::ZeroFillRShift => Num::Yes,
            BinaryOp::Add => num_of(&b.left, free).and(num_of(&b.right, free)),
            _ => Num::No,
        },
        Expr::Cond(c) => num_of(&c.cons, free).and(num_of(&c.alt, free)),
        Expr::Seq(s) => s.exprs.last().map_or(Num::No, |x| num_of(x, free)),
        Expr::Assign(a) => match a.op {
            AssignOp::Assign => num_of(&a.right, free),
            AssignOp::AddAssign | AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => Num::No,
            _ => Num::Yes,
        },
        Expr::Ident(id) if free.contains(&id.ctxt) => {
            if matches!(&*id.sym, "NaN" | "Infinity") {
                Num::Yes
            } else {
                Num::No
            }
        }
        Expr::Ident(id) => Num::Of(vec![key(id)]),
        Expr::Call(c) => match &c.callee {
            Callee::Expr(f) => match unparen(f) {
                Expr::Ident(id) if is_free(free, id, &["Number", "parseInt", "parseFloat"]) => Num::Yes,
                Expr::Member(m) if matches!(unparen(&m.obj), Expr::Ident(id) if is_free(free, id, &["Math"])) => Num::Yes,
                Expr::Member(m) if matches!(unparen(&m.obj), Expr::Ident(id) if is_free(free, id, &["Number"])) && matches!(&m.prop, MemberProp::Ident(n) if matches!(&*n.sym, "parseInt" | "parseFloat")) => Num::Yes,
                _ => Num::No,
            },
            _ => Num::No,
        },
        _ => Num::No,
    }
}

impl Bound {
    fn scan(graph: &ModuleGraph, classes: &HashMap<Key, BytePos>, declared: &HashSet<Key>, free: &HashSet<SyntaxContext>) -> Bound {
        let mut s = BoundScan { classes, declared, free, inits: HashMap::new(), nums: HashMap::new(), assigned: HashSet::new() };
        for m in &graph.modules {
            m.module.visit_with(&mut s);
        }
        let BoundScan { inits, nums, assigned, .. } = s;
        // The bindings every value of which is a number: the greatest set where that holds.
        let mut numbers: HashSet<Key> = nums.iter().filter(|(_, v)| v.iter().all(|n| !matches!(n, Num::No))).map(|(k, _)| k.clone()).collect();
        loop {
            let out: Vec<Key> = numbers.iter().filter(|k| nums[*k].iter().any(|n| matches!(n, Num::Of(ks) if ks.iter().any(|x| !numbers.contains(x))))).cloned().collect();
            if out.is_empty() {
                break;
            }
            for k in out {
                numbers.remove(&k);
            }
        }
        let inits = inits.into_iter().filter(|(k, _)| !assigned.contains(k)).collect();
        Bound { inits, numbers, assigned }
    }
}

struct BoundScan<'a> {
    classes: &'a HashMap<Key, BytePos>,
    declared: &'a HashSet<Key>,
    free: &'a HashSet<SyntaxContext>,
    inits: HashMap<Key, Init>,
    /// Every value a binding is given: its initialiser's, each assignment's.
    nums: HashMap<Key, Vec<Num>>,
    assigned: HashSet<Key>,
}

impl BoundScan<'_> {
    /// The bindings of a pattern (a parameter, a destructuring, a loop's head): anything.
    fn anything(&mut self, p: &Pat, assigned: bool) {
        let mut ids = HashSet::new();
        p.visit_with(&mut PatIds(&mut ids));
        for k in ids {
            self.inits.insert(k.clone(), Init::Other);
            self.nums.entry(k.clone()).or_default().push(Num::No);
            if assigned {
                self.assigned.insert(k);
            }
        }
    }

    fn init_of(&self, e: &Expr) -> Init {
        match unparen(e) {
            Expr::Object(_) | Expr::Array(_) | Expr::Fn(_) | Expr::Arrow(_) | Expr::Class(_) | Expr::Lit(_) | Expr::Tpl(_) => Init::Fresh,
            Expr::New(n) => match unparen(&n.callee) {
                Expr::Ident(id) if self.free.contains(&id.ctxt) => {
                    if &*id.sym == "Proxy" {
                        Init::Other
                    } else {
                        Init::Fresh
                    }
                }
                Expr::Ident(id) if self.classes.contains_key(&key(id)) => Init::Exact(key(id)),
                Expr::Ident(id) if self.declared.contains(&key(id)) => Init::Fresh,
                _ => Init::Values,
            },
            e if is_symbol(e, self.free) => Init::Symbol,
            _ => Init::Other,
        }
    }
}

impl Visit for BoundScan<'_> {
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        match (&d.name, d.init.as_deref()) {
            (Pat::Ident(b), Some(init)) => {
                let k = key(&b.id);
                // Declared twice (a `var` again): anything.
                let i = if self.inits.contains_key(&k) { Init::Other } else { self.init_of(init) };
                self.inits.insert(k.clone(), i);
                let n = num_of(init, self.free);
                self.nums.entry(k).or_default().push(n);
            }
            // `let x;`: undefined first.
            (Pat::Ident(b), None) => {
                let k = key(&b.id);
                self.inits.insert(k.clone(), Init::Other);
                self.nums.entry(k).or_default().push(Num::No);
            }
            (p, _) => self.anything(p, false),
        }
        d.visit_children_with(self);
    }
    fn visit_fn_decl(&mut self, f: &FnDecl) {
        let k = key(&f.ident);
        let i = if self.inits.contains_key(&k) { Init::Other } else { Init::Fresh };
        self.inits.insert(k, i);
        f.visit_children_with(self);
    }
    fn visit_param(&mut self, p: &swc_core::ecma::ast::Param) {
        self.anything(&p.pat, false);
        p.visit_children_with(self);
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        for p in &a.params {
            self.anything(p, false);
        }
        a.visit_children_with(self);
    }
    fn visit_constructor(&mut self, c: &Constructor) {
        for p in &c.params {
            match p {
                ParamOrTsParamProp::Param(p) => self.anything(&p.pat, false),
                ParamOrTsParamProp::TsParamProp(_) => {}
            }
        }
        c.body.visit_with(self);
    }
    fn visit_catch_clause(&mut self, c: &CatchClause) {
        if let Some(p) = &c.param {
            self.anything(p, false);
        }
        c.body.visit_with(self);
    }
    fn visit_for_head(&mut self, h: &ForHead) {
        match h {
            ForHead::Pat(p) => self.anything(p, true),
            ForHead::VarDecl(v) => {
                for d in &v.decls {
                    self.anything(&d.name, false);
                }
            }
            ForHead::UsingDecl(u) => u.visit_with(self),
        }
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                let k = key(&b.id);
                self.assigned.insert(k.clone());
                let n = match a.op {
                    AssignOp::Assign => num_of(&a.right, self.free),
                    AssignOp::AddAssign | AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => num_of(&a.right, self.free).and(Num::Of(vec![k.clone()])),
                    _ => Num::Yes,
                };
                self.nums.entry(k).or_default().push(n);
            }
            AssignTarget::Pat(p) => self.anything(&Pat::from(p.clone()), true),
            _ => {}
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Ident(id) = unparen(&u.arg) {
            self.assigned.insert(key(id));
            self.nums.entry(key(id)).or_default().push(Num::Yes);
        }
        u.visit_children_with(self);
    }
}

/// What `this` is where the scan is.
#[derive(Clone, PartialEq)]
enum ThisIs {
    /// A module's own code: `undefined`.
    Undefined,
    /// An instance of the class (its binding when it is a top-level class's), in its own code.
    Instance(Option<Key>),
    /// The class itself, in its static code.
    Class(Option<Key>),
    /// Whatever calls the function (a function's, an object literal's method's).
    Any,
}

/// What a write does ([`Write`]).
#[derive(Clone, Copy, PartialEq)]
enum How {
    Set,
    Define,
    Delete,
}

/// The name a computed key gives.
enum KeyIs {
    Named(Atom),
    /// A name that starts with this.
    Prefix(String),
    /// A number: an index (`NaN` and `Infinity` the only names among them a member may have).
    Index,
    Symbol,
    Unknown,
}

/// The scan of [`Program`].
struct Scan<'a> {
    top: &'a HashSet<BytePos>,
    classes: &'a HashMap<Key, BytePos>,
    declared: &'a HashSet<Key>,
    free: &'a HashSet<SyntaxContext>,
    bound: &'a Bound,
    this: ThisIs,
    /// The binding of the class about to be visited (a top-level declaration's).
    naming: Option<Key>,
    /// The module being read (for the log).
    path: String,
    /// Some class extends what is no class's name (a parameter, a call's result: a mixin).
    dynamic: bool,
    /// The expression about to be visited is the object of a member or an operand of a
    /// comparison: a prototype there is no value taken.
    held: bool,
    out: Program,
}

impl Scan<'_> {
    fn free_is(&self, id: &Ident, names: &[&str]) -> bool {
        is_free(self.free, id, names)
    }

    /// `Object.getPrototypeOf(x)` / `Reflect.getPrototypeOf(x)`: `x`.
    fn proto_call<'e>(&self, e: &'e Expr) -> Option<&'e Expr> {
        let Expr::Call(c) = unparen(e) else { return None };
        let Callee::Expr(f) = &c.callee else { return None };
        let Expr::Member(m) = unparen(f) else { return None };
        let (Expr::Ident(id), MemberProp::Ident(p)) = (unparen(&m.obj), &m.prop) else { return None };
        (self.free_is(id, &["Object", "Reflect"]) && &*p.sym == "getPrototypeOf").then(|| c.args.first().map(|a| &*a.expr)).flatten()
    }

    /// A prototype or a constructor taken as a value ([`Leak`]) off `x`, what it is taken off.
    fn leak(&mut self, via: Via, x: &Expr, at: &dyn Fn() -> String) {
        let reach = match (via, unparen(x)) {
            // A builtin's prototype, or a class's out of view: no top-level class's.
            (Via::Prototype, Expr::Ident(id)) if self.free.contains(&id.ctxt) || (self.declared.contains(&key(id)) && !self.classes.contains_key(&key(id))) => return,
            _ => match self.reach(x) {
                Some(r) => r,
                None => return,
            },
        };
        let s = x.span();
        let target = (!s.lo.is_dummy()).then_some((s.lo, s.hi));
        self.out.leaks.push(Leak { via, reach, what: format!("{}: {}", self.path, at()), target });
    }

    /// A read of a prototype or of a constructor (`K.prototype`, `x.prototype`, `x.__proto__`,
    /// `x.constructor`) taken as a value (not `held`: the object of a member, compared).
    fn proto_read(&mut self, m: &MemberExpr, held: bool) {
        let MemberProp::Ident(p) = &m.prop else { return };
        let via = match &*p.sym {
            "prototype" => Via::Prototype,
            "__proto__" => Via::InstanceProto,
            "constructor" => Via::Constructor,
            _ => return,
        };
        if !held {
            self.leak(via, &m.obj, &|| show(&Expr::Member(m.clone())));
        }
    }

    /// What an object written to may be (`None`: no instance of a class of the program, nor its
    /// prototype).
    fn reach(&self, e: &Expr) -> Option<Reach> {
        match unparen(e) {
            Expr::Seq(s) => self.reach(s.exprs.last()?),
            Expr::Assign(a) if a.op == AssignOp::Assign => self.reach(&a.right),
            Expr::This(_) => match &self.this {
                ThisIs::Undefined => None,
                ThisIs::Instance(k) => k.clone().map(Reach::Below),
                ThisIs::Class(k) => k.clone().map(Reach::Static),
                ThisIs::Any => Some(Reach::Any),
            },
            Expr::Object(_) | Expr::Array(_) | Expr::Fn(_) | Expr::Arrow(_) | Expr::Class(_) | Expr::Lit(_) | Expr::Tpl(_) => None,
            Expr::New(n) => match unparen(&n.callee) {
                Expr::Ident(id) if self.free.contains(&id.ctxt) => (&*id.sym == "Proxy").then_some(Reach::Any),
                Expr::Ident(id) if self.classes.contains_key(&key(id)) => Some(Reach::Exact(key(id))),
                Expr::Ident(id) if self.declared.contains(&key(id)) => None,
                _ => Some(Reach::Values),
            },
            Expr::Ident(id) if self.free.contains(&id.ctxt) => {
                // A builtin's namespace or constructor is no object of the program's; another
                // global may hold anything.
                let builtin = matches!(
                    &*id.sym,
                    "Math" | "JSON" | "Object" | "Reflect" | "Array" | "Number" | "String" | "Boolean" | "Symbol" | "Date" | "Promise" | "Map" | "Set" | "WeakMap" | "WeakSet" | "console" | "Error" | "RegExp" | "BigInt" | "Intl" | "Atomics"
                ) || crate::types::TypedArray::of_name(&id.sym).is_some();
                (!builtin).then_some(Reach::Any)
            }
            Expr::Ident(id) if self.classes.contains_key(&key(id)) => Some(Reach::Static(key(id))),
            Expr::Ident(id) if self.declared.contains(&key(id)) => None,
            Expr::Ident(id) => match self.bound.inits.get(&key(id)) {
                Some(Init::Fresh | Init::Symbol) => None,
                Some(Init::Exact(k)) => Some(Reach::Exact(k.clone())),
                Some(Init::Values) => Some(Reach::Values),
                _ => Some(Reach::Any),
            },
            Expr::Member(m) if matches!(&m.prop, MemberProp::Ident(p) if &*p.sym == "prototype") => match unparen(&m.obj) {
                Expr::Ident(id) if self.classes.contains_key(&key(id)) => Some(Reach::Proto(key(id))),
                // A builtin's prototype, or a class's out of view: no top-level class's.
                Expr::Ident(id) if self.free.contains(&id.ctxt) || self.declared.contains(&key(id)) => None,
                _ => Some(Reach::Any),
            },
            Expr::Cond(c) => match (self.reach(&c.cons), self.reach(&c.alt)) {
                (None, None) => None,
                (Some(a), Some(b)) if a == b => Some(a),
                _ => Some(Reach::Any),
            },
            _ => Some(Reach::Any),
        }
    }

    /// The name a computed key gives (see [`KeyIs`]).
    fn key_of(&self, e: &Expr) -> KeyIs {
        let tpl_head = |t: &Tpl| t.quasis.first().and_then(|q| q.cooked.as_ref()).and_then(|c| c.as_str()).map(String::from);
        match unparen(e) {
            Expr::Lit(Lit::Str(s)) => s.value.as_str().map_or(KeyIs::Unknown, |s| KeyIs::Named(Atom::from(s))),
            Expr::Lit(Lit::Num(_) | Lit::BigInt(_)) => KeyIs::Index,
            Expr::Lit(Lit::Bool(b)) => KeyIs::Named(Atom::from(if b.value { "true" } else { "false" })),
            Expr::Lit(Lit::Null(_)) => KeyIs::Named(Atom::from("null")),
            Expr::Tpl(t) if t.exprs.is_empty() => tpl_head(t).map_or(KeyIs::Unknown, |s| KeyIs::Named(Atom::from(s))),
            Expr::Tpl(t) => tpl_head(t).filter(|s| !s.is_empty()).map_or(KeyIs::Unknown, KeyIs::Prefix),
            Expr::Ident(id) if self.free_is(id, &["undefined"]) => KeyIs::Named(Atom::from("undefined")),
            Expr::Ident(id) if self.bound.inits.get(&key(id)) == Some(&Init::Symbol) => KeyIs::Symbol,
            e if is_symbol(e, self.free) => KeyIs::Symbol,
            e => {
                // A string's head (`"on" + k`): the leftmost operand of the sum.
                if let Expr::Bin(b) = e {
                    if b.op == BinaryOp::Add {
                        let mut left = unparen(&b.left);
                        while let Expr::Bin(l) = left {
                            if l.op != BinaryOp::Add {
                                break;
                            }
                            left = unparen(&l.left);
                        }
                        match left {
                            Expr::Lit(Lit::Str(s)) => return s.value.as_str().filter(|s| !s.is_empty()).map_or(KeyIs::Unknown, |s| KeyIs::Prefix(s.to_string())),
                            Expr::Tpl(t) => return tpl_head(t).filter(|s| !s.is_empty()).map_or(KeyIs::Unknown, KeyIs::Prefix),
                            _ => {}
                        }
                    }
                }
                match num_of(e, self.free) {
                    Num::Yes => KeyIs::Index,
                    Num::Of(ks) if ks.iter().all(|k| self.bound.numbers.contains(k)) => KeyIs::Index,
                    _ => KeyIs::Unknown,
                }
            }
        }
    }

    fn prop_key(&self, p: &PropName) -> KeyIs {
        match p {
            PropName::Ident(n) => KeyIs::Named(n.sym.clone()),
            PropName::Str(s) => s.value.as_str().map_or(KeyIs::Unknown, |s| KeyIs::Named(Atom::from(s))),
            PropName::Num(_) | PropName::BigInt(_) => KeyIs::Index,
            PropName::Computed(c) => self.key_of(&c.expr),
        }
    }

    /// A write of the kind under `key` on what `reach` says (`None`: nothing of a proof's).
    fn write(&mut self, reach: Option<Reach>, key: KeyIs, how: How, at: &dyn Fn() -> String) {
        self.write_at(reach, key, how, at, (None, None));
    }

    /// [`Self::write`]; `spans`: the object written to and the key, for the inference.
    fn write_at(&mut self, reach: Option<Reach>, key: KeyIs, how: How, at: &dyn Fn() -> String, spans: (Option<&Expr>, Option<&Expr>)) {
        let Some(reach) = reach else { return };
        let place = |e: Option<&Expr>| e.map(|e| e.span()).filter(|s| !s.lo.is_dummy()).map(|s| (s.lo, s.hi));
        let (target, key_at) = (place(spans.0), place(spans.1));
        let (mut define, delete) = (how == How::Define, how == How::Delete);
        let names: Vec<Name> = match key {
            // Another prototype: every name may answer otherwise.
            KeyIs::Named(n) if &*n == "__proto__" && how == How::Set => {
                define = true;
                vec![Name::Prefix(String::new())]
            }
            KeyIs::Named(n) => vec![Name::Is(n)],
            KeyIs::Index => ["NaN", "Infinity", "-Infinity"].into_iter().map(|n| Name::Is(Atom::from(n))).collect(),
            KeyIs::Symbol => return,
            KeyIs::Prefix(p) => vec![Name::Prefix(p)],
            KeyIs::Unknown => vec![Name::Prefix(String::new())],
        };
        // The code of a write of a name nobody spells, for the log (the others: their module).
        let what = if names.iter().any(|n| matches!(n, Name::Prefix(_))) { format!("{}: {}", self.path, at()) } else { self.path.clone() };
        for name in names {
            self.out.writes.push(Write { name, reach: reach.clone(), define, delete, what: what.clone(), target, key: key_at });
        }
    }

    fn member_write(&mut self, m: &MemberExpr, how: How) {
        let (key, key_at) = match &m.prop {
            MemberProp::Ident(n) => (KeyIs::Named(n.sym.clone()), None),
            MemberProp::Computed(c) => (self.key_of(&c.expr), Some(&*c.expr)),
            MemberProp::PrivateName(_) => return,
        };
        if let (KeyIs::Named(n), false) = (&key, how == How::Delete) {
            self.out.spelled.insert(n.clone());
        }
        let reach = self.reach(&m.obj);
        self.write_at(reach, key, how, &|| show(&Expr::Member(m.clone())), (Some(&m.obj), key_at));
    }

    fn super_write(&mut self, s: &SuperPropExpr, how: How) {
        let key = match &s.prop {
            SuperProp::Ident(n) => KeyIs::Named(n.sym.clone()),
            SuperProp::Computed(c) => self.key_of(&c.expr),
        };
        let reach = self.reach(&Expr::This(ThisExpr { span: DUMMY_SP }));
        self.write(reach, key, how, &|| "a write through `super`".to_string());
    }

    /// `Object.f(…)` / `Reflect.f(…)`: what each one that writes does.
    fn reflect(&mut self, name: &str, args: &[ExprOrSpread], call: &CallExpr) {
        let at = || show(&Expr::Call(call.clone()));
        if args.iter().any(|a| a.spread.is_some()) {
            if matches!(name, "assign" | "defineProperty" | "defineProperties" | "set" | "deleteProperty" | "setPrototypeOf") {
                self.write(Some(Reach::Any), KeyIs::Unknown, How::Define, &at);
            }
            return;
        }
        let arg = |i: usize| args.get(i).map(|a| &*a.expr);
        match name {
            "assign" => {
                let Some(t) = arg(0) else { return };
                let reach = self.reach(t);
                let on = (Some(t), None);
                for s in &args[1..] {
                    match unparen(&s.expr) {
                        Expr::Object(o) => {
                            for p in &o.props {
                                let key = match p {
                                    PropOrSpread::Spread(_) => KeyIs::Unknown,
                                    PropOrSpread::Prop(p) => match &**p {
                                        Prop::Shorthand(id) => KeyIs::Named(id.sym.clone()),
                                        Prop::KeyValue(kv) => self.prop_key(&kv.key),
                                        Prop::Method(m) => self.prop_key(&m.key),
                                        Prop::Getter(g) => self.prop_key(&g.key),
                                        Prop::Setter(s) => self.prop_key(&s.key),
                                        Prop::Assign(_) => continue,
                                    },
                                };
                                self.write_at(reach.clone(), key, How::Set, &at, on);
                            }
                        }
                        // A primitive gives nothing (a string its indices).
                        Expr::Lit(_) => {}
                        _ => self.write_at(reach.clone(), KeyIs::Unknown, How::Set, &at, on),
                    }
                }
            }
            "defineProperty" | "deleteProperty" | "set" => {
                let (Some(o), Some(k)) = (arg(0), arg(1)) else { return };
                let (reach, key) = (self.reach(o), self.key_of(k));
                let how = match name {
                    "set" => How::Set,
                    "deleteProperty" => How::Delete,
                    _ => How::Define,
                };
                self.write_at(reach, key, how, &at, (Some(o), Some(k)));
            }
            "defineProperties" => {
                let Some(o) = arg(0) else { return };
                let reach = self.reach(o);
                match arg(1).map(unparen) {
                    Some(Expr::Object(ps)) => {
                        for p in &ps.props {
                            let key = match p {
                                PropOrSpread::Prop(p) => match &**p {
                                    Prop::Shorthand(id) => KeyIs::Named(id.sym.clone()),
                                    Prop::KeyValue(kv) => self.prop_key(&kv.key),
                                    _ => KeyIs::Unknown,
                                },
                                PropOrSpread::Spread(_) => KeyIs::Unknown,
                            };
                            self.write_at(reach.clone(), key, How::Define, &at, (Some(o), None));
                        }
                    }
                    _ => self.write_at(reach, KeyIs::Unknown, How::Define, &at, (Some(o), None)),
                }
            }
            "setPrototypeOf" => {
                let Some(o) = arg(0) else { return };
                let reach = self.reach(o);
                self.write_at(reach, KeyIs::Unknown, How::Define, &at, (Some(o), None));
            }
            _ => {}
        }
    }

    /// A class's members, `this` as each one has it: an instance in its constructor, its instance
    /// methods and accessors and its instance fields' values, the class in its static ones.
    fn class_body(&mut self, c: &swc_core::ecma::ast::Class, own: Option<Key>) {
        let saved = self.this.clone();
        let (inst, stat) = (ThisIs::Instance(own.clone()), ThisIs::Class(own));
        for m in &c.body {
            match m {
                ClassMember::Constructor(k) => {
                    self.this = inst.clone();
                    k.params.visit_with(self);
                    k.body.visit_with(self);
                }
                ClassMember::Method(mm) => {
                    mm.key.visit_with(self);
                    self.this = if mm.is_static { stat.clone() } else { inst.clone() };
                    mm.function.params.visit_with(self);
                    mm.function.body.visit_with(self);
                }
                ClassMember::PrivateMethod(mm) => {
                    self.this = if mm.is_static { stat.clone() } else { inst.clone() };
                    mm.function.params.visit_with(self);
                    mm.function.body.visit_with(self);
                }
                ClassMember::ClassProp(p) => {
                    p.key.visit_with(self);
                    self.this = if p.is_static { stat.clone() } else { inst.clone() };
                    p.value.visit_with(self);
                }
                ClassMember::PrivateProp(p) => {
                    self.this = if p.is_static { stat.clone() } else { inst.clone() };
                    p.value.visit_with(self);
                }
                ClassMember::StaticBlock(b) => {
                    self.this = stat.clone();
                    b.body.visit_with(self);
                }
                other => {
                    self.this = if matches!(other, ClassMember::AutoAccessor(a) if a.is_static) { stat.clone() } else { inst.clone() };
                    other.visit_children_with(self);
                }
            }
            self.this = saved.clone();
        }
    }
}

impl Visit for Scan<'_> {
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.naming = Some(key(&c.ident));
        c.class.visit_with(self);
    }
    fn visit_class(&mut self, c: &swc_core::ecma::ast::Class) {
        // A top-level class's binding; a class out of view's `this` is its own instance only.
        let own = self.naming.take().filter(|k| self.classes.get(k) == Some(&c.span.lo));
        let named = matches!(c.super_class.as_deref().map(unparen), Some(Expr::Ident(id)) if self.classes.contains_key(&key(id)));
        if let Some(sc) = &c.super_class {
            // A free name is a builtin (`extends Error`): no class of the program.
            if !matches!(unparen(sc), Expr::Ident(id) if self.declared.contains(&key(id)) || self.free.contains(&id.ctxt)) {
                self.dynamic = true;
                sites_log(&format!("MIXIN a class extends what is no class's name: {}", show(sc)));
            }
            if !self.top.contains(&c.span.lo) || !named {
                sc.visit_with(&mut KeysOf(&mut self.out.unseen));
            }
        }
        c.decorators.visit_with(self);
        // What a class extends by name is no use of it as a value.
        if let (Some(sc), false) = (&c.super_class, named) {
            sc.visit_with(self);
        }
        self.class_body(c, own);
    }
    fn visit_function(&mut self, f: &Function) {
        let saved = std::mem::replace(&mut self.this, ThisIs::Any);
        f.visit_children_with(self);
        self.this = saved;
    }
    fn visit_expr(&mut self, e: &Expr) {
        let held = std::mem::take(&mut self.held);
        match e {
            Expr::Ident(id) => {
                if self.classes.contains_key(&key(id)) {
                    self.out.values.insert(key(id));
                }
                if self.free_is(id, &["Object", "Reflect"]) {
                    self.write(Some(Reach::Any), KeyIs::Unknown, How::Define, &|| format!("`{}` used as a value", id.sym));
                }
            }
            Expr::New(n) if matches!(unparen(&n.callee), Expr::Ident(_)) => {
                n.args.visit_with(self);
            }
            // `x.constructor.name`: a name, no class.
            Expr::Member(m) if matches!(&m.prop, MemberProp::Ident(p) if &*p.sym == "name") && matches!(unparen(&m.obj), Expr::Member(c) if matches!(&c.prop, MemberProp::Ident(q) if &*q.sym == "constructor")) => {
                if let Expr::Member(c) = unparen(&m.obj) {
                    c.obj.visit_with(self);
                }
            }
            Expr::Member(m) if matches!(unparen(&m.obj), Expr::Ident(_)) => {
                self.proto_read(m, held);
                // `Object.defineProperty` read as a value: a write of anything.
                if let (Expr::Ident(id), MemberProp::Ident(p)) = (unparen(&m.obj), &m.prop) {
                    if self.free_is(id, &["Object", "Reflect"]) && matches!(&*p.sym, "assign" | "defineProperty" | "defineProperties" | "set" | "deleteProperty" | "setPrototypeOf") {
                        self.write(Some(Reach::Any), KeyIs::Unknown, How::Define, &|| format!("`{}.{}` used as a value", id.sym, p.sym));
                    }
                }
                if matches!(&m.prop, MemberProp::Ident(p) if matches!(&*p.sym, "__defineGetter__" | "__defineSetter__")) {
                    self.write(Some(Reach::Any), KeyIs::Unknown, How::Define, &|| show(e));
                }
                m.prop.visit_with(self);
            }
            Expr::Member(m) => {
                self.proto_read(m, held);
                if matches!(&m.prop, MemberProp::Ident(p) if matches!(&*p.sym, "__defineGetter__" | "__defineSetter__")) {
                    self.write(Some(Reach::Any), KeyIs::Unknown, How::Define, &|| show(e));
                }
                self.visit_member_expr(m);
            }
            Expr::Bin(b) if b.op == BinaryOp::InstanceOf && matches!(unparen(&b.right), Expr::Ident(_)) => {
                b.left.visit_with(self);
            }
            // A prototype read off an object only to be compared (`Object.getPrototypeOf(v) ===
            // Object.prototype`) reaches nothing.
            Expr::Bin(b) if matches!(b.op, BinaryOp::EqEqEq | BinaryOp::NotEqEq | BinaryOp::EqEq | BinaryOp::NotEq) => {
                for side in [&b.left, &b.right] {
                    match self.proto_call(side) {
                        Some(arg) => arg.visit_with(self),
                        None => {
                            self.held = true;
                            side.visit_with(self);
                        }
                    }
                }
            }
            Expr::OptChain(o) if matches!(&*o.base, OptChainBase::Member(m) if matches!(&m.prop, MemberProp::Ident(p) if &*p.sym == "name") && matches!(unparen(&m.obj), Expr::Member(c) if matches!(&c.prop, MemberProp::Ident(q) if &*q.sym == "constructor"))) => {
                if let OptChainBase::Member(m) = &*o.base {
                    if let Expr::Member(c) = unparen(&m.obj) {
                        c.obj.visit_with(self);
                    }
                }
            }
            Expr::SuperProp(_) => {}
            _ => e.visit_children_with(self),
        }
    }
    /// A member's object is held: a prototype there is read, not taken.
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        self.held = true;
        m.obj.visit_with(self);
        self.held = false;
        m.prop.visit_with(self);
    }
    fn visit_prop(&mut self, p: &Prop) {
        if let Prop::Shorthand(id) = p {
            if self.classes.contains_key(&key(id)) {
                self.out.values.insert(key(id));
            }
            if self.free_is(id, &["Object", "Reflect"]) {
                self.write(Some(Reach::Any), KeyIs::Unknown, How::Define, &|| format!("`{}` used as a value", id.sym));
            }
        }
        p.visit_children_with(self);
    }
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if let Expr::Member(m) = unparen(callee) {
                if let (Expr::Ident(id), MemberProp::Ident(p)) = (unparen(&m.obj), &m.prop) {
                    if self.free_is(id, &["Object", "Reflect"]) {
                        if &*p.sym == "getPrototypeOf" {
                            if let Some(x) = c.args.first().filter(|a| a.spread.is_none()) {
                                self.leak(Via::InstanceProto, &x.expr, &|| show(&Expr::Call(c.clone())));
                            }
                        }
                        self.reflect(&p.sym, &c.args, c);
                        c.args.visit_with(self);
                        return;
                    }
                }
                if let MemberProp::Ident(p) = &m.prop {
                    if matches!(&*p.sym, "__defineGetter__" | "__defineSetter__") {
                        let reach = self.reach(&m.obj);
                        let key = c.args.first().filter(|a| a.spread.is_none()).map_or(KeyIs::Unknown, |a| self.key_of(&a.expr));
                        self.write(reach, key, How::Define, &|| show(&Expr::Call(c.clone())));
                        m.obj.visit_with(self);
                        c.args.visit_with(self);
                        return;
                    }
                }
            }
        }
        c.visit_children_with(self);
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) => self.member_write(m, How::Set),
            AssignTarget::Simple(SimpleAssignTarget::SuperProp(s)) => self.super_write(s, How::Set),
            _ => {}
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        match unparen(&u.arg) {
            Expr::Member(m) => self.member_write(m, How::Set),
            Expr::SuperProp(s) => self.super_write(s, How::Set),
            _ => {}
        }
        u.visit_children_with(self);
    }
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete {
            if let Expr::Member(m) = unparen(&u.arg) {
                self.member_write(m, How::Delete);
            }
        }
        u.visit_children_with(self);
    }
    fn visit_pat(&mut self, p: &Pat) {
        if let Pat::Expr(e) = p {
            match unparen(e) {
                Expr::Member(m) => self.member_write(m, How::Set),
                Expr::SuperProp(s) => self.super_write(s, How::Set),
                _ => {}
            }
        }
        p.visit_children_with(self);
    }
}

/// A class declaration's member of a name, as the proof reads it.
#[derive(Clone, Copy)]
enum Slot<'a> {
    /// A plain method.
    Method(&'a Function),
    /// A getter, a setter beside it or not.
    Getter,
    /// A setter alone.
    Setter,
    /// A field, or two members of the name that are no getter and its setter (a method declared
    /// twice, a field beside a method).
    Other,
}

impl<'a> Slot<'a> {
    fn of(m: &'a ClassMember) -> Option<(&'a PropName, bool, Slot<'a>)> {
        Some(match m {
            ClassMember::Method(mm) => (
                &mm.key,
                mm.is_static,
                match mm.kind {
                    MethodKind::Method => Slot::Method(&mm.function),
                    MethodKind::Getter => Slot::Getter,
                    MethodKind::Setter => Slot::Setter,
                },
            ),
            ClassMember::ClassProp(p) => (&p.key, p.is_static, Slot::Other),
            _ => return None,
        })
    }

    /// Two members of one name.
    fn join(self, o: Slot<'a>) -> Slot<'a> {
        match (self, o) {
            (Slot::Getter, Slot::Setter) | (Slot::Setter, Slot::Getter) => Slot::Getter,
            _ => Slot::Other,
        }
    }
}

/// A top-level class declaration as the proof reads it.
struct Info<'a> {
    decl: &'a ClassDecl,
    /// The class it extends: `Ok(None)` nothing, `Err` what is no top-level class's name.
    parent: Result<Option<Key>, ()>,
    members: HashMap<Atom, Slot<'a>>,
    statics: HashMap<Atom, Slot<'a>>,
    /// A member under a computed key (it may have any name), an instance one or a static one.
    computed: bool,
    static_computed: bool,
}

/// The whole-program proof that a call or a read of a member on an instance of a top-level class
/// (of a static one on the class's name) reaches the member the class's declarations have, for a
/// typed class's members (`Inliner::plan`) and for `this.m(…)` in an ordinary class
/// ([`this_methods`]). Of the member `m` of the class `C`:
///
/// - **The member** is the one member of that name in the chain of `C` and the classes above it, a
///   plain method (a getter, for a read), not `constructor`.
/// - **No class below has one** (an override: an instance of `C` may be its), and no class of
///   either side has an instance member under a computed key (it may be named `m`).
/// - **Every class is in view**: the chain above ends at a class that extends nothing, each
///   `extends` names a top-level class declaration, no binding of the classes is assigned, and no
///   class this pass does not read extends `C` or one below it (where some class extends a mixin's
///   argument, a class used as a value may be what it extends).
/// - **Nothing visibly gives an instance or the prototype another `m`** ([`Program`]): no write of
///   `m` (or of a name it does not spell) on what is known to be an instance of `C` or of a class
///   above or below it (`this` in their code among them), `C`'s prototype or one below it (a getter
///   is held against definitions and deletions alone), and no such prototype taken as a value off
///   what is known to be one. A write on what nothing classifies is trusted not to reach `C`, as a
///   declaration of `C` is trusted to hold one (`CHISEL_INLINE_STRICT=1`: every write is held).
///
/// A static member: the class's binding is never assigned, it has one static member of that name
/// (and none under a computed key), nothing visibly writes the name (or a name it does not spell)
/// on the class, and the class is not used as a value nor its constructor taken off what is known
/// to be one of its instances.
///
/// One thing is still taken from the declarations and not proved: a method called with another
/// `this` (`C.prototype.m.call(other)`, a method read off an instance and called on another
/// object): its own `this.n(…)` are the class's.
pub(crate) struct Proof<'a> {
    infos: HashMap<Key, Info<'a>>,
    below: HashMap<Key, Vec<Key>>,
    pub(crate) program: Program,
}

impl<'a> Proof<'a> {
    pub(crate) fn new(program: Program, decls: &[&'a ClassDecl], classes: &HashMap<Key, BytePos>) -> Proof<'a> {
        let mut infos: HashMap<Key, Info> = HashMap::new();
        for c in decls {
            let parent = match c.class.super_class.as_deref().map(unparen) {
                None => Ok(None),
                Some(Expr::Ident(id)) if classes.contains_key(&key(id)) => Ok(Some(key(id))),
                Some(_) => Err(()),
            };
            let (mut members, mut statics): (HashMap<Atom, Slot>, HashMap<Atom, Slot>) = (HashMap::new(), HashMap::new());
            let (mut computed, mut static_computed) = (false, false);
            for m in &c.class.body {
                if let ClassMember::AutoAccessor(a) = m {
                    // An accessor field's name is not read here: as a computed key, any name.
                    if a.is_static {
                        static_computed = true;
                    } else {
                        computed = true;
                    }
                    continue;
                }
                let Some((k, is_static, slot)) = Slot::of(m) else { continue };
                let n = match k {
                    PropName::Ident(n) => n.sym.clone(),
                    PropName::Str(t) if t.value.as_str().is_some() => Atom::from(t.value.as_str().unwrap()),
                    // A symbol (`[Symbol.iterator]`) is no name.
                    PropName::Computed(c) if is_symbol(&c.expr, &program.free) => continue,
                    _ => {
                        if is_static {
                            static_computed = true;
                        } else {
                            computed = true;
                        }
                        continue;
                    }
                };
                let map = if is_static { &mut statics } else { &mut members };
                let slot = match map.get(&n) {
                    Some(s) => s.join(slot),
                    None => slot,
                };
                map.insert(n, slot);
            }
            // A binding declared twice proves nothing.
            if infos.insert(key(&c.ident), Info { decl: c, parent, members, statics, computed, static_computed }).is_some() {
                infos.get_mut(&key(&c.ident)).unwrap().computed = true;
            }
        }
        let mut below: HashMap<Key, Vec<Key>> = HashMap::new();
        for (k, i) in &infos {
            if let Ok(Some(p)) = &i.parent {
                below.entry(p.clone()).or_default().push(k.clone());
            }
        }
        Proof { infos, below, program }
    }

    /// `k` and the classes above it, when the chain is whole: it ends at a class that extends
    /// nothing, and every class of it is a top-level declaration.
    fn chain(&self, k: &Key) -> Option<Vec<Key>> {
        let mut chain = vec![k.clone()];
        loop {
            match &self.infos.get(chain.last().unwrap())?.parent {
                Ok(None) => return Some(chain),
                Ok(Some(p)) if self.infos.contains_key(p) && !chain.contains(p) => chain.push(p.clone()),
                _ => return None,
            }
        }
    }

    /// The classes below `k`.
    fn down(&self, k: &Key) -> Vec<Key> {
        let mut out = Vec::new();
        let mut work = vec![k.clone()];
        while let Some(c) = work.pop() {
            for d in self.below.get(&c).into_iter().flatten() {
                if !out.contains(d) && d != k {
                    out.push(d.clone());
                    work.push(d.clone());
                }
            }
        }
        out
    }

    /// Why a call or a read of `name` (of the kind) on an instance of `k` (on `k`, for a static
    /// member) may reach another member than the one `k`'s declarations have; `None`: it cannot
    /// (see the type's comment).
    pub(crate) fn refuse(&self, k: &Key, name: &Atom, kind: MemberKind) -> Option<String> {
        self.refuse_by(k, name, kind, true)
    }

    /// [`Self::refuse`], `closed` or not: an ordinary class's `this.m(…)` is held, as it was before
    /// the proof was closed for the typed classes, against a write that spells the name anywhere,
    /// and not against the writes of names the program does not spell, nor a prototype or a
    /// constructor read off any object (`this_methods`: what it takes from the declarations).
    fn refuse_by(&self, k: &Key, name: &Atom, kind: MemberKind, closed: bool) -> Option<String> {
        let Some(info) = self.infos.get(k) else { return Some("a class out of view".into()) };
        if &**name == "constructor" {
            return Some("`constructor`".into());
        }
        if matches!(kind, MemberKind::Static | MemberKind::StaticGetter) {
            if self.program.assigned.contains(k) {
                return Some("its binding is assigned".into());
            }
            if info.static_computed {
                return Some("a static member under a computed key".into());
            }
            match (kind, info.statics.get(name)) {
                (MemberKind::Static, Some(Slot::Method(_))) | (MemberKind::StaticGetter, Some(Slot::Getter)) => {}
                _ => return Some(format!("another static member is named `{name}`")),
            }
            // `k` and the classes above it in view (a constructor taken off one's instance may be
            // `k`'s).
            let mut above = vec![k.clone()];
            while let Some(Ok(Some(p))) = self.infos.get(above.last().unwrap()).map(|i| &i.parent) {
                if above.contains(p) || above.len() > 64 {
                    break;
                }
                above.push(p.clone());
            }
            return self.program.writes(name, kind, k, &|_| false, &|_| false).or_else(|| self.program.leaks(true, k, &|c| above.contains(c), &|_| false));
        }
        let Some(chain) = self.chain(k) else { return Some("the classes it extends are not all in view".into()) };
        let down = self.down(k);
        for c in chain.iter().chain(&down) {
            if self.program.assigned.contains(c) {
                return Some(format!("the binding of `{}` is assigned", c.0));
            }
            if self.infos[c].computed {
                return Some(format!("`{}` has a member under a computed key", c.0));
            }
        }
        if self.program.unseen.contains(k) || down.iter().any(|d| self.program.unseen.contains(d)) {
            return Some("a class out of view may extend it".into());
        }
        let owners: Vec<&Key> = chain.iter().filter(|c| self.infos[*c].members.contains_key(name)).collect();
        let [owner] = owners[..] else { return Some(format!("{} classes of its chain declare `{name}`", owners.len())) };
        match (kind, self.infos[owner].members[name]) {
            (MemberKind::Method, Slot::Method(_)) | (MemberKind::Getter, Slot::Getter) => {}
            _ => return Some(format!("`{name}` is another kind of member")),
        }
        if let Some(d) = down.iter().find(|d| self.infos[*d].members.contains_key(name)) {
            return Some(format!("`{}` below it declares `{name}`", d.0));
        }
        if !closed {
            return self.program.spelled(name).then(|| format!("`{name}` is written on an object"));
        }
        self.program.writes(name, kind, k, &|c| chain.contains(c), &|c| down.contains(c)).or_else(|| self.program.leaks(false, k, &|c| chain.contains(c), &|c| down.contains(c)))
    }

    /// Takes out of the typed class `cls` (bound to `k`) the members the proof refuses, each kept
    /// with why (`Class::refused`).
    fn settle(&self, k: &Key, cls: &mut Class) {
        let name = cls.name.clone();
        for (kind, map) in [(MemberKind::Method, &mut cls.methods), (MemberKind::Getter, &mut cls.getters), (MemberKind::Static, &mut cls.statics), (MemberKind::StaticGetter, &mut cls.static_getters)] {
            let refused: Vec<(Atom, String)> = map.keys().filter_map(|n| Some((n.clone(), self.refuse(k, n, kind)?))).collect();
            for (n, why) in refused {
                map.remove(&n);
                sites_log(&format!("REFUSED {name}.{n}: {why}"));
                cls.refused.insert((kind, n), why);
            }
        }
    }
}

/// The methods a call `this.m(…)` in an ordinary class's instance code can only reach (the
/// [`Proof`] holds of `m` for the class `this` is of, as it held before it was closed for the typed
/// classes: no write spells `m` anywhere; a write of a name the program does not spell
/// (`Object.assign(this, options)`, `x[name] = f`), a member a definition of such a name gives and
/// a method called with another `this` are not seen), by the class and the name: the class that
/// declares the method, a tag for the log, the body. `CHISEL_INLINE_OFF=methods` turns it off.
fn this_methods(graph: &ModuleGraph, proof: &Proof, classes: &HashMap<Key, BytePos>) -> HashMap<(BytePos, Atom), (Key, String, Body)> {
    let mut out = HashMap::new();
    for (k, info) in &proof.infos {
        // A typed class's calls are the typed classes' (`Inliner::plan`).
        if graph.types.typed.contains_key(&info.decl.class.span.lo) {
            continue;
        }
        let Some(chain) = proof.chain(k) else { continue };
        let names: HashSet<&Atom> = chain.iter().flat_map(|c| proof.infos[c].members.keys()).collect();
        for n in names {
            if proof.refuse_by(k, n, MemberKind::Method, false).is_some() {
                continue;
            }
            let Some(owner) = chain.iter().find(|c| proof.infos[*c].members.contains_key(n)) else { continue };
            let Slot::Method(f) = proof.infos[owner].members[n] else { continue };
            let body = function_body(f, &graph.declared, classes, false);
            let tag = format!("{}.{n} (on this)", proof.infos[owner].decl.ident.sym);
            out.insert((info.decl.class.span.lo, n.clone()), (owner.clone(), tag, body));
        }
    }
    out
}

// ---- what is known of the bindings -------------------------------------------------------------

/// The bindings assigned from a function other than the one that declares them (a closure's
/// writes): such a binding may change during any call, so it is never inert.
#[derive(Default)]
struct Global {
    closure_assigned: HashSet<Key>,
    /// The bindings assigned anywhere (a function's binding that is one is never inlined).
    assigned: HashSet<Key>,
    /// The sealed tuples ([`Sealed`]), by binding.
    sealed: HashMap<Key, Sealed>,
    /// The property names the bundle spells (a struct class's method no code names is taken as
    /// dropped by the linker, so a site in it does not count toward its callee's cap; a computed
    /// call that reaches one is a site counted too few, never a wrong program).
    used: HashSet<Atom>,
}

/// A module-level `const` array literal (no hole, no spread) every use of which is an element read
/// or write by a constant index in range, `.length` or `.slice()`: its length never changes, so
/// `X.slice()` is `[X[0], …, X[n - 1]]`, and its elements are the literal's when none is ever
/// written (`frozen`).
#[derive(Clone, Debug)]
struct Sealed {
    elems: Vec<Expr>,
    frozen: bool,
}

/// Finds the sealed tuples among `cands` and the property names read.
struct SealScan<'a> {
    cands: &'a mut HashMap<Key, Sealed>,
    out: HashSet<Key>,
    names: HashSet<Atom>,
}

impl SealScan<'_> {
    fn index_of(&self, k: &Key, p: &MemberProp) -> bool {
        let Some(c) = self.cands.get(k) else { return false };
        matches!(p, MemberProp::Computed(x) if matches!(unparen(&x.expr), Expr::Lit(Lit::Num(n)) if n.value >= 0.0 && n.value.fract() == 0.0 && (n.value as usize) < c.elems.len()))
    }
}

impl Visit for SealScan<'_> {
    // An element written by a destructuring pattern (an assignment's, a loop head's).
    fn visit_pat(&mut self, p: &Pat) {
        if let Pat::Expr(e) = p {
            if let Expr::Member(m) = unparen(e) {
                if let Expr::Ident(id) = unparen(&m.obj) {
                    if self.cands.contains_key(&key(id)) {
                        self.out.insert(key(id));
                    }
                }
            }
        }
        p.visit_children_with(self);
    }
    fn visit_prop(&mut self, p: &Prop) {
        if let Prop::Shorthand(id) = p {
            if self.cands.contains_key(&key(id)) {
                self.out.insert(key(id));
            }
        }
        p.visit_children_with(self);
    }
    fn visit_export_named_specifier(&mut self, s: &ExportNamedSpecifier) {
        if let ModuleExportName::Ident(id) = &s.orig {
            self.out.insert(key(id));
        }
    }
    fn visit_member_prop(&mut self, p: &MemberProp) {
        match p {
            MemberProp::Ident(n) => {
                self.names.insert(n.sym.clone());
            }
            MemberProp::Computed(c) => {
                if let Expr::Lit(Lit::Str(s)) = unparen(&c.expr) {
                    if let Some(v) = s.value.as_str() {
                        self.names.insert(Atom::from(v));
                    }
                }
                c.visit_children_with(self);
            }
            _ => {}
        }
    }
    fn visit_object_pat_prop(&mut self, p: &ObjectPatProp) {
        match p {
            ObjectPatProp::KeyValue(kv) => {
                if let PropName::Ident(n) = &kv.key {
                    self.names.insert(n.sym.clone());
                }
            }
            ObjectPatProp::Assign(a) => {
                self.names.insert(a.key.sym.clone());
            }
            _ => {}
        }
        p.visit_children_with(self);
    }
    fn visit_expr(&mut self, e: &Expr) {
        match e {
            Expr::Ident(id) if self.cands.contains_key(&key(id)) => {
                self.out.insert(key(id));
            }
            Expr::Member(m) => {
                if let Expr::Ident(id) = unparen(&m.obj) {
                    let k = key(id);
                    if self.cands.contains_key(&k) && (self.index_of(&k, &m.prop) || matches!(&m.prop, MemberProp::Ident(n) if &*n.sym == "length")) {
                        m.prop.visit_with(self);
                        return;
                    }
                }
                e.visit_children_with(self);
            }
            Expr::Call(c) => {
                if let Callee::Expr(callee) = &c.callee {
                    if let Expr::Member(m) = unparen(callee) {
                        if let (Expr::Ident(id), MemberProp::Ident(n)) = (unparen(&m.obj), &m.prop) {
                            if self.cands.contains_key(&key(id)) && &*n.sym == "slice" && c.args.is_empty() {
                                self.names.insert(n.sym.clone());
                                return;
                            }
                        }
                    }
                }
                e.visit_children_with(self);
            }
            Expr::Assign(a) => {
                if let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left {
                    if let Expr::Ident(id) = unparen(&m.obj) {
                        let k = key(id);
                        if self.index_of(&k, &m.prop) {
                            if let Some(c) = self.cands.get_mut(&k) {
                                c.frozen = false;
                            }
                            a.right.visit_with(self);
                            return;
                        }
                    }
                }
                e.visit_children_with(self);
            }
            Expr::Update(u) => {
                if let Expr::Member(m) = unparen(&u.arg) {
                    if let Expr::Ident(id) = unparen(&m.obj) {
                        let k = key(id);
                        if self.index_of(&k, &m.prop) {
                            if let Some(c) = self.cands.get_mut(&k) {
                                c.frozen = false;
                            }
                            return;
                        }
                    }
                }
                e.visit_children_with(self);
            }
            // `delete X[i]` leaves a hole.
            Expr::Unary(u) if u.op == UnaryOp::Delete => {
                if let Expr::Member(m) = unparen(&u.arg) {
                    if let Expr::Ident(id) = unparen(&m.obj) {
                        if self.cands.contains_key(&key(id)) {
                            self.out.insert(key(id));
                        }
                    }
                }
                e.visit_children_with(self);
            }
            _ => e.visit_children_with(self),
        }
    }
}

struct AssignScan {
    cur: u32,
    next: u32,
    decl_fn: HashMap<Key, u32>,
    assigned: Vec<(Key, u32)>,
}

impl AssignScan {
    fn enter(&mut self) -> u32 {
        self.next += 1;
        std::mem::replace(&mut self.cur, self.next)
    }
    fn assigned_in(&mut self, p: &Pat) {
        let mut ids = HashSet::new();
        p.visit_with(&mut PatIds(&mut ids));
        for k in ids {
            self.assigned.push((k, self.cur));
        }
    }
}

impl Visit for AssignScan {
    fn visit_function(&mut self, f: &Function) {
        let saved = self.enter();
        f.visit_children_with(self);
        self.cur = saved;
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        let saved = self.enter();
        a.visit_children_with(self);
        self.cur = saved;
    }
    fn visit_constructor(&mut self, c: &Constructor) {
        let saved = self.enter();
        c.visit_children_with(self);
        self.cur = saved;
    }
    fn visit_class_prop(&mut self, p: &ClassProp) {
        let saved = self.enter();
        p.visit_children_with(self);
        self.cur = saved;
    }
    fn visit_static_block(&mut self, b: &StaticBlock) {
        let saved = self.enter();
        b.visit_children_with(self);
        self.cur = saved;
    }
    fn visit_fn_decl(&mut self, f: &FnDecl) {
        self.decl_fn.insert(key(&f.ident), self.cur);
        f.function.visit_with(self);
    }
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.decl_fn.insert(key(&c.ident), self.cur);
        c.class.visit_with(self);
    }
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.decl_fn.entry(key(&b.id)).or_insert(self.cur);
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => self.assigned.push((key(&b.id), self.cur)),
            AssignTarget::Pat(p) => {
                let mut ids = HashSet::new();
                p.visit_with(&mut PatIds(&mut ids));
                for k in ids {
                    self.assigned.push((k, self.cur));
                }
            }
            AssignTarget::Simple(other) => other.visit_with(self),
        }
        a.right.visit_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        match unparen(&u.arg) {
            Expr::Ident(id) => self.assigned.push((key(id), self.cur)),
            _ => u.arg.visit_with(self),
        }
    }
    fn visit_for_in_stmt(&mut self, s: &ForInStmt) {
        match &s.left {
            ForHead::Pat(p) => self.assigned_in(p),
            other => other.visit_with(self),
        }
        s.right.visit_with(self);
        s.body.visit_with(self);
    }
    fn visit_for_of_stmt(&mut self, s: &ForOfStmt) {
        match &s.left {
            ForHead::Pat(p) => self.assigned_in(p),
            other => other.visit_with(self),
        }
        s.right.visit_with(self);
        s.body.visit_with(self);
    }
}

impl Global {
    fn scan(graph: &ModuleGraph) -> Global {
        let mut s = AssignScan { cur: 0, next: 0, decl_fn: HashMap::new(), assigned: Vec::new() };
        for m in &graph.modules {
            s.enter();
            m.module.visit_with(&mut s);
        }
        let closure_assigned = s.assigned.iter().filter(|(k, f)| s.decl_fn.get(k) != Some(f)).map(|(k, _)| k.clone()).collect();
        let assigned: HashSet<Key> = s.assigned.iter().map(|(k, _)| k.clone()).collect();
        let mut cands: HashMap<Key, Sealed> = HashMap::new();
        for m in &graph.modules {
            for item in &m.module.body {
                // An exported one is reached by name from outside the bundle.
                let ModuleItem::Stmt(Stmt::Decl(Decl::Var(v))) = item else { continue };
                if v.kind != VarDeclKind::Const {
                    continue;
                }
                for d in &v.decls {
                    if let (Pat::Ident(b), Some(Expr::Array(a))) = (&d.name, d.init.as_deref().map(unparen)) {
                        if let Some(elems) = a.elems.iter().map(|x| x.as_ref().filter(|x| x.spread.is_none()).map(|x| (*x.expr).clone())).collect::<Option<Vec<_>>>() {
                            if !elems.is_empty() && elems.len() <= 16 {
                                cands.insert(key(&b.id), Sealed { elems, frozen: true });
                            }
                        }
                    }
                }
            }
        }
        let mut scan = SealScan { cands: &mut cands, out: HashSet::new(), names: HashSet::new() };
        for m in &graph.modules {
            m.module.visit_with(&mut scan);
        }
        let (out, names) = (scan.out, scan.names);
        let sealed = cands.into_iter().filter(|(k, _)| !out.contains(k)).collect();
        Global { closure_assigned, assigned, sealed, used: names }
    }
}

/// What is known of a module's bindings (and, as the passes go, of their own temps and locals).
#[derive(Default)]
struct Facts {
    inst: HashMap<Key, Inst>,
    nums: HashSet<Key>,
    /// Bindings that hold an array declared `f64[]` (a field's, a variable's): its elements are
    /// numbers, or undefined out of its range (TypeScript's word, as the engine's hints take it).
    dense: HashSet<Key>,
    /// Temps that hold such an element, or arithmetic on them: a number or undefined, so an
    /// operator on it runs no code.
    prims: HashSet<Key>,
    ints: HashSet<Key>,
    objects: HashSet<Key>,
    tuples: HashMap<Key, usize>,
    elements: HashMap<Key, BytePos>,
    /// chisel's own temps and locals: assigned before every use, never by anything else.
    temps: HashSet<Key>,
    /// Those of them that hold a body's `const` (or a `let` it never assigns again) where an
    /// inlined body is an expression: a `let` of the caller's assigned once, in a comma
    /// expression, before every read.
    once: HashSet<Key>,
    /// The `let`s of chisel's assigned once in a comma expression before every read: those, and a
    /// receiver's or an argument's temp of a body inlined as an expression.
    expr_temps: HashSet<Key>,
}

#[derive(Clone, Copy, PartialEq)]
enum BindKind {
    Const,
    Let,
    Var,
    Param,
}

struct DeclInfo {
    key: Key,
    pos: BytePos,
    kind: BindKind,
    init: Option<Expr>,
    this: Option<BytePos>,
    /// A `for (const x of e)` binding: `e`.
    of: Option<Expr>,
}

enum Asg {
    Plain(Expr, Option<BytePos>),
    Op(AssignOp, Expr, Option<BytePos>),
    Update,
    Unknown,
}

struct DeclScan {
    this: Option<BytePos>,
    method_this: Option<Option<BytePos>>,
    kinds: Vec<VarDeclKind>,
    decls: Vec<DeclInfo>,
    assigns: HashMap<Key, Vec<Asg>>,
}

impl DeclScan {
    fn decl(&mut self, b: &BindingIdent, kind: BindKind, init: Option<&Expr>, of: Option<&Expr>) {
        self.decls.push(DeclInfo { key: key(&b.id), pos: b.id.span.lo, kind, init: init.cloned(), this: self.this, of: of.cloned() });
    }
    fn param(&mut self, p: &Pat) {
        match p {
            Pat::Ident(b) => self.decl(b, BindKind::Param, None, None),
            Pat::Assign(a) => {
                if let Pat::Ident(b) = &*a.left {
                    self.decl(b, BindKind::Param, None, None);
                }
                a.right.visit_with(self);
            }
            other => other.visit_with(self),
        }
    }
    fn unknown(&mut self, p: &Pat) {
        let mut ids = HashSet::new();
        p.visit_with(&mut PatIds(&mut ids));
        for k in ids {
            self.assigns.entry(k).or_default().push(Asg::Unknown);
        }
    }
}

impl Visit for DeclScan {
    fn visit_function(&mut self, f: &Function) {
        let this = self.method_this.take().unwrap_or(None);
        let saved = std::mem::replace(&mut self.this, this);
        for p in &f.params {
            self.param(&p.pat);
        }
        f.body.visit_with(self);
        self.this = saved;
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        for p in &a.params {
            self.param(p);
        }
        a.body.visit_with(self);
    }
    fn visit_class(&mut self, c: &swc_core::ecma::ast::Class) {
        let pos = c.span.lo;
        let saved = self.this;
        c.super_class.visit_with(self);
        for m in &c.body {
            match m {
                ClassMember::Constructor(k) => {
                    self.this = Some(pos);
                    for p in &k.params {
                        if let ParamOrTsParamProp::Param(p) = p {
                            self.param(&p.pat);
                        }
                    }
                    k.body.visit_with(self);
                }
                ClassMember::Method(mm) => {
                    self.method_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_with(self);
                }
                ClassMember::PrivateMethod(mm) => {
                    self.method_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_with(self);
                }
                ClassMember::ClassProp(p) => {
                    self.this = (!p.is_static).then_some(pos);
                    p.value.visit_with(self);
                }
                ClassMember::StaticBlock(b) => {
                    self.this = None;
                    b.visit_with(self);
                }
                other => {
                    self.this = None;
                    other.visit_with(self);
                }
            }
            self.this = saved;
        }
    }
    fn visit_var_decl(&mut self, v: &VarDecl) {
        self.kinds.push(v.kind);
        v.visit_children_with(self);
        self.kinds.pop();
    }
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        let kind = match self.kinds.last() {
            Some(VarDeclKind::Const) => BindKind::Const,
            Some(VarDeclKind::Let) => BindKind::Let,
            _ => BindKind::Var,
        };
        match &d.name {
            Pat::Ident(b) => self.decl(b, kind, d.init.as_deref(), None),
            other => other.visit_with(self),
        }
        d.init.visit_with(self);
    }
    fn visit_catch_clause(&mut self, c: &CatchClause) {
        if let Some(p) = &c.param {
            self.unknown(p);
        }
        c.body.visit_with(self);
    }
    fn visit_for_of_stmt(&mut self, s: &ForOfStmt) {
        match &s.left {
            ForHead::VarDecl(v) if v.decls.len() == 1 => match &v.decls[0].name {
                Pat::Ident(b) => {
                    let kind = if v.kind == VarDeclKind::Const { BindKind::Const } else { BindKind::Var };
                    self.decl(b, kind, None, Some(&s.right));
                }
                p => self.unknown(p),
            },
            ForHead::Pat(p) => self.unknown(p),
            other => other.visit_with(self),
        }
        s.right.visit_with(self);
        s.body.visit_with(self);
    }
    fn visit_for_in_stmt(&mut self, s: &ForInStmt) {
        match &s.left {
            ForHead::Pat(p) => self.unknown(p),
            ForHead::VarDecl(v) => {
                for d in &v.decls {
                    self.unknown(&d.name);
                }
            }
            _ => {}
        }
        s.right.visit_with(self);
        s.body.visit_with(self);
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                let asg = if a.op == AssignOp::Assign { Asg::Plain((*a.right).clone(), self.this) } else { Asg::Op(a.op, (*a.right).clone(), self.this) };
                self.assigns.entry(key(&b.id)).or_default().push(asg);
            }
            AssignTarget::Pat(p) => self.unknown(&Pat::from(p.clone())),
            AssignTarget::Simple(other) => other.visit_with(self),
        }
        a.right.visit_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        match unparen(&u.arg) {
            Expr::Ident(id) => self.assigns.entry(key(id)).or_default().push(Asg::Update),
            _ => u.arg.visit_with(self),
        }
    }
}

impl Facts {
    fn of(module: &Module, reg: &Registry, types: &Types) -> Facts {
        let mut s = DeclScan { this: None, method_this: None, kinds: Vec::new(), decls: Vec::new(), assigns: HashMap::new() };
        module.visit_with(&mut s);
        let mut f = Facts::default();
        let mut typed = HashSet::new();
        for d in &s.decls {
            if let Some(c) = reg.declared.bindings.get(&d.pos) {
                f.inst.insert(d.key.clone(), Inst { class: *c, fresh: false });
                typed.insert(d.key.clone());
            }
            if let Some(c) = reg.declared.elements.get(&d.pos) {
                f.elements.insert(d.key.clone(), *c);
            }
            if reg.declared.numbers.contains(&d.pos) {
                f.nums.insert(d.key.clone());
                typed.insert(d.key.clone());
            }
            if matches!(types.hints.get(&d.pos), Some(crate::types::Hint::Dense(_))) {
                f.dense.insert(d.key.clone());
            }
            if types.bindings.get(&d.pos) == Some(&NumType::I32) {
                f.ints.insert(d.key.clone());
            }
            if reg.declared.objects.contains(&d.pos) {
                f.objects.insert(d.key.clone());
            }
        }
        // A `const` / `let` with an initialiser whose every value is an instance of one class (a
        // number): the greatest set where that holds, so a `let` reassigned from itself
        // (`acc = acc.add(d)`) is one. First every binding whose initialiser is one, then out with
        // those a value of breaks, until none is left to take out.
        let free: Vec<&DeclInfo> = s.decls.iter().filter(|d| matches!(d.kind, BindKind::Const | BindKind::Let) && !typed.contains(&d.key)).collect();
        let asg_of = |k: &Key| s.assigns.get(k).map(|v| v.as_slice()).unwrap_or(&[]);
        let first = |f: &Facts, d: &DeclInfo| -> Option<Inst> {
            let know = Know { reg, facts: f, this: d.this };
            match (&d.init, &d.of) {
                (Some(init), _) => know.inst(init),
                (None, Some(of)) => match unparen(of) {
                    Expr::Ident(id) => f.elements.get(&key(id)).map(|c| Inst { class: *c, fresh: false }),
                    _ => None,
                },
                _ => None,
            }
        };
        loop {
            let mut changed = false;
            for d in &free {
                if !f.inst.contains_key(&d.key) {
                    if let Some(i) = first(&f, d) {
                        f.inst.insert(d.key.clone(), Inst { class: i.class, fresh: true });
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        loop {
            let mut out = Vec::new();
            for d in &free {
                let Some(cur) = f.inst.get(&d.key).copied() else { continue };
                let init = first(&f, d);
                let ok = init.is_some_and(|i| i.class == cur.class)
                    && asg_of(&d.key).iter().all(|a| match a {
                        Asg::Plain(rhs, this) => (Know { reg, facts: &f, this: *this }).inst(rhs).is_some_and(|j| j.class == cur.class),
                        _ => false,
                    });
                let fresh = ok
                    && init.is_some_and(|i| i.fresh)
                    && asg_of(&d.key).iter().all(|a| matches!(a, Asg::Plain(rhs, this) if (Know { reg, facts: &f, this: *this }).inst(rhs).is_some_and(|j| j.fresh)));
                if !ok || fresh != cur.fresh {
                    out.push((d.key.clone(), ok.then_some(Inst { class: cur.class, fresh })));
                }
            }
            if out.is_empty() {
                break;
            }
            for (k, v) in out {
                match v {
                    Some(i) => f.inst.insert(k, i),
                    None => f.inst.remove(&k),
                };
            }
        }
        let num_ok = |f: &Facts, d: &DeclInfo| {
            d.init.as_ref().is_some_and(|x| (Know { reg, facts: f, this: d.this }).num(x))
                && asg_of(&d.key).iter().all(|a| match a {
                    Asg::Plain(rhs, this) => (Know { reg, facts: f, this: *this }).num(rhs),
                    Asg::Op(op, rhs, this) => match op {
                        AssignOp::AddAssign => (Know { reg, facts: f, this: *this }).num(rhs),
                        AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => false,
                        _ => true,
                    },
                    Asg::Update => true,
                    Asg::Unknown => false,
                })
        };
        for d in &free {
            if d.init.is_some() {
                f.nums.insert(d.key.clone());
            }
        }
        loop {
            let out: Vec<Key> = free.iter().filter(|d| f.nums.contains(&d.key) && !num_ok(&f, d)).map(|d| d.key.clone()).collect();
            if out.is_empty() {
                break;
            }
            for k in out {
                f.nums.remove(&k);
            }
        }
        for d in &s.decls {
            if d.kind != BindKind::Const {
                continue;
            }
            if let Some(Expr::Array(a)) = d.init.as_ref().map(unparen) {
                if a.elems.iter().all(|e| matches!(e, Some(ExprOrSpread { spread: None, .. }))) {
                    f.tuples.insert(d.key.clone(), a.elems.len());
                }
            }
        }
        f
    }
}

/// What can be told of an expression from the registry and the facts, `this` being an instance of
/// the class at `this`.
struct Know<'r, 'f> {
    reg: &'r Registry,
    facts: &'f Facts,
    this: Option<BytePos>,
}

impl<'r> Know<'r, '_> {
    fn static_class(&self, e: &Expr) -> Option<&'r Class> {
        match unparen(e) {
            Expr::Ident(id) => self.reg.classes.get(&key(id)),
            _ => None,
        }
    }

    fn ret(&self, b: &Body, recv: Option<Inst>) -> Option<Inst> {
        match b.ret {
            Ret::Class(c, fresh) => Some(Inst { class: c, fresh }),
            Ret::This => recv,
            _ => None,
        }
    }

    /// The class `e` is an instance of, where that is known: by this pass's own facts, else by what
    /// chisel's inference proved of the program before it ([`Known`]).
    fn inst(&self, e: &Expr) -> Option<Inst> {
        self.inst_own(e).or_else(|| self.inferred(e))
    }

    /// What the inference proved of `e` before this pass: an instance of a typed class, or nothing.
    fn inferred(&self, e: &Expr) -> Option<Inst> {
        let known = &self.reg.known;
        let at = |s: Span| (!s.lo.is_dummy()).then(|| known.exprs.get(&(s.lo, s.hi))).flatten();
        let class = match unparen(e) {
            Expr::Ident(id) => known.bindings.get(&key(id)),
            Expr::Member(m) => match (&m.prop, unparen(&m.obj)) {
                (MemberProp::Computed(_), Expr::Ident(id)) => known.elements.get(&key(id)).or_else(|| at(m.span)),
                _ => at(m.span),
            },
            e @ (Expr::Call(_) | Expr::OptChain(_)) => at(e.span()),
            _ => None,
        }?;
        Some(Inst { class: *class, fresh: false })
    }

    fn inst_own(&self, e: &Expr) -> Option<Inst> {
        match e {
            Expr::Paren(p) => self.inst(&p.expr),
            Expr::New(n) => match unparen(&n.callee) {
                Expr::Ident(id) => self.reg.any_class.get(&key(id)).map(|c| Inst { class: *c, fresh: true }),
                _ => None,
            },
            Expr::This(_) => self.this.map(|c| Inst { class: c, fresh: true }),
            Expr::Ident(id) => self.facts.inst.get(&key(id)).copied(),
            Expr::Member(m) => match &m.prop {
                MemberProp::Ident(f) => {
                    if let Some(cls) = self.static_class(&m.obj) {
                        return cls.static_getters.get(&f.sym).and_then(|g| self.ret(g, None));
                    }
                    let i = self.inst(&m.obj)?;
                    if let Some(cls) = self.reg.class_at(i.class) {
                        if let Some(g) = cls.getters.get(&f.sym) {
                            return self.ret(g, Some(i));
                        }
                    }
                    self.reg.declared.fields.get(&i.class)?.get(f.sym.as_str()).map(|c| Inst { class: *c, fresh: false })
                }
                MemberProp::Computed(_) => match unparen(&m.obj) {
                    Expr::Ident(id) => self.facts.elements.get(&key(id)).map(|c| Inst { class: *c, fresh: false }),
                    _ => None,
                },
                _ => None,
            },
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return None };
                match unparen(callee) {
                    Expr::Member(m) => {
                        let MemberProp::Ident(n) = &m.prop else { return None };
                        if let Some(cls) = self.static_class(&m.obj) {
                            return cls.statics.get(&n.sym).and_then(|b| self.ret(b, None));
                        }
                        let i = self.inst(&m.obj)?;
                        let cls = self.reg.class_at(i.class)?;
                        self.ret(cls.methods.get(&n.sym)?, Some(i))
                    }
                    Expr::Ident(id) => {
                        if let Some((_, b)) = self.reg.fn_bodies.get(&key(id)) {
                            if let Some(i) = self.ret(b, None) {
                                return Some(i);
                            }
                        }
                        let pos = self.reg.fns.get(&key(id))?;
                        self.reg.declared.results.get(pos).map(|c| Inst { class: *c, fresh: false })
                    }
                    _ => None,
                }
            }
            Expr::Cond(c) => {
                let (a, b) = (self.inst(&c.cons)?, self.inst(&c.alt)?);
                (a.class == b.class).then_some(Inst { class: a.class, fresh: a.fresh && b.fresh })
            }
            Expr::Seq(s) => self.inst(s.exprs.last()?),
            Expr::Assign(a) if a.op == AssignOp::Assign => self.inst(&a.right),
            _ => None,
        }
    }

    /// The length of an array literal, or of a binding that holds one.
    fn tuple(&self, e: &Expr) -> Option<usize> {
        match unparen(e) {
            Expr::Array(a) if a.elems.iter().all(|e| matches!(e, Some(ExprOrSpread { spread: None, .. }))) => Some(a.elems.len()),
            Expr::Ident(id) => self.facts.tuples.get(&key(id)).copied(),
            _ => None,
        }
    }

    /// An array declared `f64[]`: a binding that holds one, a field declared so.
    fn dense(&self, e: &Expr) -> bool {
        match unparen(e) {
            Expr::Ident(id) => self.facts.dense.contains(&key(id)),
            Expr::Member(m) => match &m.prop {
                MemberProp::Ident(f) => self.inst(&m.obj).is_some_and(|i| self.reg.dense_fields.get(&i.class).is_some_and(|s| s.contains(&f.sym))),
                _ => false,
            },
            _ => false,
        }
    }

    /// A number, or undefined (an element of a dense array, arithmetic on those): what an
    /// operator converts without running code.
    fn prim(&self, e: &Expr) -> bool {
        if self.num(e) {
            return true;
        }
        match unparen(e) {
            Expr::Ident(id) => self.facts.prims.contains(&key(id)) || self.reg.is_global(id, "undefined"),
            Expr::Member(m) => matches!(m.prop, MemberProp::Computed(_)) && self.dense(&m.obj),
            Expr::Unary(u) => matches!(u.op, UnaryOp::Minus | UnaryOp::Plus) && self.prim(&u.arg) || u.op == UnaryOp::Void,
            Expr::Bin(b) => {
                matches!(b.op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::Exp) && self.prim(&b.left) && self.prim(&b.right)
            }
            _ => false,
        }
    }

    fn field_num(&self, obj: &Expr, f: &Atom, int: bool) -> bool {
        let Some(i) = self.inst(obj) else { return false };
        if let Some(cls) = self.reg.class_at(i.class) {
            if let Some(fi) = cls.field(f) {
                return if int { cls.fields[fi].int } else { cls.fields[fi].num };
            }
            if let Some(g) = cls.getters.get(f) {
                return !int && g.ret == Ret::Number;
            }
        }
        // A field the class's model does not list: the owned values' flat fields (`pos$x` of a
        // typed class that owns a `pos`, whose model lists the declared `pos`), numbers by the
        // value type's declarations.
        !int && self.reg.declared.number_fields.get(&i.class).is_some_and(|s| s.contains(f.as_str()))
    }

    fn call_num(&self, c: &CallExpr) -> bool {
        let Callee::Expr(callee) = &c.callee else { return false };
        match unparen(callee) {
            Expr::Member(m) => {
                if let Expr::Ident(id) = unparen(&m.obj) {
                    if self.reg.is_global(id, "Math") {
                        return true;
                    }
                }
                let MemberProp::Ident(n) = &m.prop else { return false };
                if let Some(cls) = self.static_class(&m.obj) {
                    return cls.statics.get(&n.sym).is_some_and(|b| b.ret == Ret::Number);
                }
                self.inst(&m.obj).and_then(|i| self.reg.class_at(i.class)).and_then(|cls| cls.methods.get(&n.sym)).is_some_and(|b| b.ret == Ret::Number)
            }
            Expr::Ident(id) => {
                if self.reg.is_global(id, "Number") || self.reg.is_global(id, "parseFloat") || self.reg.is_global(id, "parseInt") {
                    return true;
                }
                self.reg.fn_bodies.get(&key(id)).is_some_and(|(_, b)| b.ret == Ret::Number) || self.reg.fns.get(&key(id)).is_some_and(|pos| self.reg.declared.number_results.contains(pos))
            }
            _ => false,
        }
    }

    /// Whether the value is a number (or its evaluation throws before it is used).
    fn num(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(Lit::Num(_)) => true,
            Expr::Paren(p) => self.num(&p.expr),
            Expr::Seq(s) => s.exprs.last().is_some_and(|x| self.num(x)),
            Expr::Unary(u) => match u.op {
                UnaryOp::Plus => true,
                UnaryOp::Minus | UnaryOp::Tilde => self.num(&u.arg),
                _ => false,
            },
            Expr::Update(u) => self.num(&u.arg),
            Expr::Bin(b) => match b.op {
                BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::Exp | BinaryOp::BitOr | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::LShift | BinaryOp::RShift | BinaryOp::ZeroFillRShift => {
                    self.num(&b.left) || self.num(&b.right)
                }
                // A number and a number or a BigInt (which throws there): a number.
                BinaryOp::Add => {
                    let (l, r) = (self.num(&b.left), self.num(&b.right));
                    (l && r) || (l && numeric(&b.right)) || (numeric(&b.left) && r)
                }
                _ => false,
            },
            Expr::Cond(c) => self.num(&c.cons) && self.num(&c.alt),
            Expr::Assign(a) => match a.op {
                AssignOp::Assign | AssignOp::AddAssign => self.num(&a.right),
                AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => false,
                _ => true,
            },
            Expr::Ident(id) => self.facts.nums.contains(&key(id)) || self.reg.is_global(id, "NaN") || self.reg.is_global(id, "Infinity"),
            Expr::Member(m) => match &m.prop {
                MemberProp::Ident(f) => self.field_num(&m.obj, &f.sym, false),
                _ => false,
            },
            Expr::Call(c) => self.call_num(c),
            _ => false,
        }
    }

    /// Whether the value is an int32 (what an `i32` field stores unchanged).
    fn int(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(Lit::Num(n)) => n.value.fract() == 0.0 && n.value >= -2147483648.0 && n.value <= 2147483647.0 && !(n.value == 0.0 && n.value.is_sign_negative()),
            Expr::Paren(p) => self.int(&p.expr),
            Expr::Seq(s) => s.exprs.last().is_some_and(|x| self.int(x)),
            Expr::Unary(u) => match u.op {
                UnaryOp::Tilde => self.num(&u.arg),
                UnaryOp::Minus => matches!(&*u.arg, Expr::Lit(Lit::Num(n)) if n.value != 0.0 && n.value.fract() == 0.0 && n.value <= 2147483648.0),
                _ => false,
            },
            Expr::Bin(b) => match b.op {
                BinaryOp::BitOr | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::LShift | BinaryOp::RShift => self.num(&b.left) || self.num(&b.right),
                _ => false,
            },
            Expr::Cond(c) => self.int(&c.cons) && self.int(&c.alt),
            Expr::Ident(id) => self.facts.ints.contains(&key(id)),
            Expr::Member(m) => match &m.prop {
                MemberProp::Ident(f) => self.field_num(&m.obj, &f.sym, true),
                _ => false,
            },
            _ => false,
        }
    }

    /// `typeof e`, where it is known.
    fn type_of(&self, e: &Expr) -> Option<&'static str> {
        if self.num(e) {
            return Some("number");
        }
        match unparen(e) {
            Expr::Lit(Lit::Str(_)) | Expr::Tpl(_) => Some("string"),
            Expr::Lit(Lit::Bool(_)) => Some("boolean"),
            Expr::Lit(Lit::Null(_)) | Expr::Array(_) | Expr::Object(_) => Some("object"),
            Expr::Fn(_) | Expr::Arrow(_) => Some("function"),
            Expr::Unary(u) => match u.op {
                UnaryOp::Void => Some("undefined"),
                UnaryOp::TypeOf => Some("string"),
                UnaryOp::Bang => Some("boolean"),
                _ => None,
            },
            Expr::Bin(b) if matches!(b.op, BinaryOp::EqEq | BinaryOp::NotEq | BinaryOp::EqEqEq | BinaryOp::NotEqEq | BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq | BinaryOp::In | BinaryOp::InstanceOf) => Some("boolean"),
            Expr::Ident(id) if self.reg.is_global(id, "undefined") => Some("undefined"),
            e if self.inst(e).is_some_and(|i| i.fresh) || self.tuple(e).is_some() => Some("object"),
            _ => None,
        }
    }

    /// Whether `typeof e === "number"`, where it is known.
    fn is_number(&self, e: &Expr) -> Option<bool> {
        if self.num(e) {
            return Some(true);
        }
        if let Expr::Ident(id) = unparen(e) {
            if self.facts.objects.contains(&key(id)) || self.facts.inst.contains_key(&key(id)) {
                return Some(false);
            }
        }
        if self.inst(e).is_some() {
            return Some(false);
        }
        self.type_of(e).map(|t| t == "number")
    }

    /// Whether `e === undefined`, where it is known.
    fn undef(&self, e: &Expr) -> Option<bool> {
        match unparen(e) {
            Expr::Unary(u) if u.op == UnaryOp::Void => Some(true),
            Expr::Ident(id) if self.reg.is_global(id, "undefined") => Some(true),
            Expr::Lit(_) | Expr::Array(_) | Expr::Object(_) | Expr::Fn(_) | Expr::Arrow(_) | Expr::Tpl(_) | Expr::New(_) => Some(false),
            e if self.num(e) || self.inst(e).is_some_and(|i| i.fresh) || self.tuple(e).is_some() => Some(false),
            // A binding declared with a type that is not undefined (TypeScript's word, trusted as
            // the engine's hints trust it), or proved to hold an instance.
            Expr::Ident(id) if self.facts.objects.contains(&key(id)) || self.facts.inst.contains_key(&key(id)) => Some(false),
            _ => None,
        }
    }

    fn truthy(&self, e: &Expr) -> Option<bool> {
        match unparen(e) {
            Expr::Lit(Lit::Bool(b)) => Some(b.value),
            Expr::Lit(Lit::Num(n)) => Some(n.value != 0.0 && !n.value.is_nan()),
            Expr::Lit(Lit::Str(s)) => Some(!s.value.is_empty()),
            Expr::Lit(Lit::Null(_)) => Some(false),
            Expr::Array(_) | Expr::Object(_) | Expr::Fn(_) | Expr::Arrow(_) | Expr::New(_) => Some(true),
            e if self.undef(e) == Some(true) => Some(false),
            e if self.inst(e).is_some_and(|i| i.fresh) => Some(true),
            _ => None,
        }
    }

    /// A constructor's `if` test, where the arguments' kinds decide it (it runs no code then).
    fn test(&self, t: &Expr) -> Option<bool> {
        match unparen(t) {
            Expr::Unary(u) if u.op == UnaryOp::Bang => self.test(&u.arg).map(|b| !b),
            Expr::Bin(b) if matches!(b.op, BinaryOp::EqEqEq | BinaryOp::NotEqEq) => {
                let neg = b.op == BinaryOp::NotEqEq;
                let (l, r) = (unparen(&b.left), unparen(&b.right));
                let typeof_of = |x: &Expr| match x {
                    Expr::Unary(u) if u.op == UnaryOp::TypeOf => Some((*u.arg).clone()),
                    _ => None,
                };
                let str_of = |x: &Expr| match x {
                    Expr::Lit(Lit::Str(s)) => s.value.as_str().map(|s| s.to_string()),
                    _ => None,
                };
                if let (Some(arg), Some(s)) = (typeof_of(l).or_else(|| typeof_of(r)), str_of(l).or_else(|| str_of(r))) {
                    let is = if s == "number" { self.is_number(&arg)? } else { self.type_of(&arg)? == s };
                    return Some(is != neg);
                }
                // Two literals.
                let lit = |x: &Expr| match x {
                    Expr::Lit(Lit::Str(s)) => Some(LitVal::Str(s.value.as_str().map(|s| s.to_string()))),
                    Expr::Lit(Lit::Num(n)) => Some(LitVal::Num(n.value)),
                    Expr::Lit(Lit::Bool(b)) => Some(LitVal::Bool(b.value)),
                    Expr::Lit(Lit::Null(_)) => Some(LitVal::Null),
                    _ => None,
                };
                if let (Some(a), Some(b)) = (lit(l), lit(r)) {
                    let eq = match (a, b) {
                        (LitVal::Str(Some(a)), LitVal::Str(Some(b))) => a == b,
                        (LitVal::Str(_), LitVal::Str(_)) => return None,
                        (LitVal::Num(a), LitVal::Num(b)) => a == b,
                        (LitVal::Bool(a), LitVal::Bool(b)) => a == b,
                        (LitVal::Null, LitVal::Null) => true,
                        _ => false,
                    };
                    return Some(eq != neg);
                }
                let undef_lit = |x: &Expr| matches!(x, Expr::Unary(u) if u.op == UnaryOp::Void && matches!(&*u.arg, Expr::Lit(_))) || matches!(x, Expr::Ident(id) if self.reg.is_global(id, "undefined"));
                if undef_lit(r) {
                    return self.undef(l).map(|u| u != neg);
                }
                if undef_lit(l) {
                    return self.undef(r).map(|u| u != neg);
                }
                None
            }
            e => self.truthy(e),
        }
    }
}

/// Whether a body (`return E`) reads `p` once, as the first thing it evaluates (before it only
/// literals, `this`, the other parameters and bindings nothing assigns), and not as a callee (a
/// member there would be the call's `this`): its argument may be evaluated there instead of
/// before the body.
fn first_read(stmts: &[Stmt], p: &Key, params: &[Param], g: &Global) -> bool {
    #[derive(PartialEq)]
    enum At {
        Found,
        Clean,
        Blocked,
    }
    fn walk(e: &Expr, p: &Key, params: &[Param], g: &Global) -> At {
        let seq = |es: &mut dyn Iterator<Item = &Expr>| {
            for x in es {
                match walk(x, p, params, g) {
                    At::Clean => {}
                    other => return other,
                }
            }
            At::Clean
        };
        match e {
            Expr::Ident(id) if key(id) == *p => At::Found,
            Expr::Ident(id) if params.iter().any(|q| q.id == key(id)) || !g.assigned.contains(&key(id)) => At::Clean,
            Expr::Ident(_) => At::Blocked,
            Expr::Lit(_) | Expr::This(_) => At::Clean,
            Expr::Paren(x) => walk(&x.expr, p, params, g),
            Expr::Array(a) => match a.elems.iter().map(|x| x.as_ref().filter(|x| x.spread.is_none()).map(|x| &*x.expr)).collect::<Option<Vec<_>>>() {
                Some(xs) => seq(&mut xs.into_iter()),
                None => At::Blocked,
            },
            Expr::New(n) => {
                let args: Vec<&Expr> = n.args.iter().flatten().map(|a| &*a.expr).collect();
                match seq(&mut std::iter::once(&*n.callee).chain(args)) {
                    At::Clean => At::Blocked,
                    other => other,
                }
            }
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return At::Blocked };
                // `o.m(…)` reads `o.m` before the arguments.
                let head = match unparen(callee) {
                    Expr::Member(m) => match walk(&m.obj, p, params, g) {
                        At::Clean => return At::Blocked,
                        other => return other,
                    },
                    Expr::Ident(id) if key(id) == *p => return At::Blocked,
                    other => walk(other, p, params, g),
                };
                if head != At::Clean {
                    return head;
                }
                match seq(&mut c.args.iter().map(|a| &*a.expr)) {
                    At::Clean => At::Blocked,
                    other => other,
                }
            }
            Expr::Member(m) => match walk(&m.obj, p, params, g) {
                At::Clean => match &m.prop {
                    MemberProp::Computed(k) => match walk(&k.expr, p, params, g) {
                        At::Clean => At::Blocked,
                        other => other,
                    },
                    _ => At::Blocked,
                },
                other => other,
            },
            _ => At::Blocked,
        }
    }
    let [Stmt::Return(ReturnStmt { arg: Some(e), .. })] = stmts else { return false };
    let mut n = 0;
    struct Count<'a>(&'a Key, &'a mut usize);
    impl Visit for Count<'_> {
        fn visit_ident(&mut self, id: &Ident) {
            if key(id) == *self.0 {
                *self.1 += 1;
            }
        }
    }
    e.visit_with(&mut Count(p, &mut n));
    n == 1 && walk(e, p, params, g) == At::Found
}

/// A number or a BigInt, whatever its operands (or its evaluation throws): what arithmetic other
/// than `+` yields.
fn numeric(e: &Expr) -> bool {
    match unparen(e) {
        Expr::Lit(Lit::Num(_)) | Expr::Update(_) => true,
        Expr::Unary(u) => matches!(u.op, UnaryOp::Minus | UnaryOp::Tilde | UnaryOp::Plus),
        Expr::Bin(b) => matches!(
            b.op,
            BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::Exp | BinaryOp::BitOr | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::LShift | BinaryOp::RShift | BinaryOp::ZeroFillRShift
        ),
        _ => false,
    }
}

/// A literal's value, for comparing two (`Know::test`).
enum LitVal {
    Str(Option<String>),
    Num(f64),
    Bool(bool),
    Null,
}

/// `p.F ?? p[N]` written out, on a binding known to hold an instance or an array literal.
fn fold_nullish(know: &Know, e: &Expr) -> Option<Expr> {
    let Expr::Bin(b) = e else { return None };
    if b.op != BinaryOp::NullishCoalescing {
        return None;
    }
    let Expr::Member(l) = unparen(&b.left) else { return None };
    let (Expr::Ident(x), MemberProp::Ident(f)) = (unparen(&l.obj), &l.prop) else { return None };
    let xk = key(x);
    let index = match unparen(&b.right) {
        Expr::Member(r) if is_ident(&r.obj, &xk) => match &r.prop {
            MemberProp::Computed(c) => match unparen(&c.expr) {
                Expr::Lit(Lit::Num(n)) if n.value >= 0.0 && n.value.fract() == 0.0 && n.value < 65536.0 => Some(n.value as u32),
                _ => return None,
            },
            _ => return None,
        },
        e if is_ident(e, &xk) => None,
        _ => return None,
    };
    fold_like(know, &l.obj, &Helper { field: f.sym.clone(), index })
}

/// A helper's call (or its written-out form) on `arg`, folded where `arg` is known.
fn fold_like(know: &Know, arg: &Expr, h: &Helper) -> Option<Expr> {
    if let Some(i) = know.inst(arg) {
        let cls = know.reg.class_at(i.class)?;
        return cls.field(&h.field).map(|_| member(arg.clone(), &h.field));
    }
    know.tuple(arg)?;
    Some(match h.index {
        Some(n) => index(arg.clone(), n),
        None => arg.clone(),
    })
}

fn fold_helper(know: &Know, e: &Expr) -> Option<Expr> {
    let Expr::Call(c) = e else { return None };
    let Callee::Expr(callee) = &c.callee else { return None };
    let Expr::Ident(h) = unparen(callee) else { return None };
    let helper = know.reg.helpers.get(&key(h))?;
    if c.args.len() != 1 || c.args[0].spread.is_some() {
        return None;
    }
    fold_like(know, &c.args[0].expr, helper)
}

/// Folds the helpers' calls and their written-out forms in a tree (post-order).
struct Folder<'r, 'f, 's> {
    know: Know<'r, 'f>,
    folded: &'s mut usize,
}

impl VisitMut for Folder<'_, '_, '_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        if let Some(x) = fold_helper(&self.know, e).or_else(|| fold_nullish(&self.know, e)) {
            *e = x;
            *self.folded += 1;
        }
    }
}

/// A new instance of a struct class, built by the expression itself (the last of a sequence).
fn built_here(reg: &Registry, e: &Expr) -> bool {
    match unparen(e) {
        Expr::Seq(q) => q.exprs.last().is_some_and(|x| built_here(reg, x)),
        Expr::New(n) => matches!(unparen(&n.callee), Expr::Ident(id) if reg.classes.contains_key(&key(id))),
        Expr::Cond(c) => built_here(reg, &c.cons) && built_here(reg, &c.alt),
        _ => false,
    }
}

/// Evaluating it runs no code of the program's (reads of variables, properties and elements, the
/// bundler's assumption that a read runs no getter, and operators on them): an argument such that
/// a null receiver throws where the call would have, only with another message.
fn effect_free(e: &Expr) -> bool {
    match e {
        Expr::Lit(_) | Expr::Ident(_) | Expr::This(_) => true,
        Expr::Paren(p) => effect_free(&p.expr),
        Expr::Member(m) => effect_free(&m.obj) && !matches!(&m.prop, MemberProp::Computed(c) if !effect_free(&c.expr)),
        Expr::Unary(u) => u.op != UnaryOp::Delete && effect_free(&u.arg),
        Expr::Bin(b) => effect_free(&b.left) && effect_free(&b.right),
        Expr::Cond(c) => effect_free(&c.test) && effect_free(&c.cons) && effect_free(&c.alt),
        Expr::Array(a) => a.elems.iter().flatten().all(|x| x.spread.is_none() && effect_free(&x.expr)),
        _ => false,
    }
}

// ---- the statistics ----------------------------------------------------------------------------

/// Where a site is: a module's top-level item, and the member of a class it declares (`(name,
/// static)`), the units the linker's tree-shaking keeps or drops, so a report counts what ships.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Site {
    pub module: usize,
    pub item: usize,
    pub member: Option<(String, bool)>,
}

/// What the pass did to a bundle, by site (`CHISEL_INLINE_LOG`, [`Stats::summary`]).
#[derive(Default, Debug)]
pub struct Stats {
    /// Call sites inlined, by method (`Vec3.add`).
    pub inlined: Vec<(Site, String)>,
    /// Calls on a known struct instance left as calls, by reason.
    pub kept: Vec<(Site, String)>,
    /// Helper calls (and written-out forms) folded to a field or an element.
    pub folded: Vec<Site>,
    /// Objects replaced by their fields for good, by class (`an array literal` for a tuple).
    pub dissolved: Vec<(Site, String)>,
    /// Objects replaced by their fields until an escape, built there once, by class.
    pub materialized: Vec<(Site, String)>,
    /// Bindings of a new object that stayed objects, by reason.
    pub stayed: Vec<(Site, String)>,
    /// The struct classes' names, by their bindings ([`census`]).
    pub classes: HashMap<Key, String>,
    /// Sites inlined so far per method (the size rule's count).
    sites: HashMap<String, usize>,
    /// What the pass's parts cost, in milliseconds: the reading of the program for the proof, the
    /// inference before the pass, the registry, the pass itself.
    pub timing: Vec<(&'static str, f64)>,
}

/// [`Stats`] counted over the sites that ship.
#[derive(Default, Debug)]
pub struct Summary {
    pub inlined: BTreeMap<String, usize>,
    pub kept: BTreeMap<String, usize>,
    pub folded: usize,
    pub dissolved: BTreeMap<String, usize>,
    pub materialized: BTreeMap<String, usize>,
    pub stayed: BTreeMap<String, usize>,
    /// The `new C(...)` of typed classes left in the program, by where they stand ([`census`]).
    pub built: BTreeMap<String, usize>,
    pub timing: Vec<(&'static str, f64)>,
}

impl Stats {
    /// The counts over the sites `live` keeps.
    pub fn summary(&self, live: &dyn Fn(&Site) -> bool) -> Summary {
        let count = |v: &[(Site, String)]| {
            let mut m = BTreeMap::new();
            for (site, k) in v {
                if live(site) {
                    *m.entry(k.clone()).or_default() += 1;
                }
            }
            m
        };
        Summary {
            inlined: count(&self.inlined),
            kept: count(&self.kept),
            folded: self.folded.iter().filter(|s| live(s)).count(),
            dissolved: count(&self.dissolved),
            materialized: count(&self.materialized),
            stayed: count(&self.stayed),
            built: BTreeMap::new(),
            timing: self.timing.clone(),
        }
    }
}

impl Summary {
    pub fn report(&self) -> String {
        let sum = |m: &BTreeMap<String, usize>| m.values().sum::<usize>();
        let mut out = format!(
            "inline: {} call sites inlined, {} kept as calls; {} helper calls folded; objects: {} dissolved, {} dissolved until they escape, {} stayed; {} `new` of typed classes left\n",
            sum(&self.inlined),
            sum(&self.kept),
            self.folded,
            sum(&self.dissolved),
            sum(&self.materialized),
            sum(&self.stayed),
            sum(&self.built)
        );
        let top = |m: &BTreeMap<String, usize>| {
            let mut v: Vec<(String, usize)> = m.iter().map(|(k, n)| (k.clone(), *n)).collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            v
        };
        if !self.timing.is_empty() {
            out += &format!("  time: {}\n", self.timing.iter().map(|(what, ms)| format!("{what} {ms:.0} ms")).collect::<Vec<_>>().join(", "));
        }
        for (title, m) in [("inlined", &self.inlined), ("kept", &self.kept), ("dissolved", &self.dissolved), ("until an escape", &self.materialized), ("stayed", &self.stayed), ("built", &self.built)] {
            for (k, n) in top(m) {
                out += &format!("  {title}: {n} {k}\n");
            }
        }
        out
    }
}

// ---- the inliner -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum List {
    /// No statement list to put a temp in (a parameter's default, a class field).
    None,
    /// A module's own statements: what is declared there is a module binding, so no temp.
    Module,
    Block,
}

struct Plan<'r> {
    tag: String,
    /// A receiver that may be null, read for the method's name where the call looked it up.
    guard: Option<Atom>,
    /// The receiver of a site of the same method, inlined: one site of the chain for the cap.
    link: bool,
    stack: (Key, Atom),
    body: &'r Body,
    /// A static member: `this` is the class.
    class: Option<Key>,
    key: SiteKey,
}

/// A call site by the places of the calls being expanded around it and of its own: the same in
/// the trial and in the final pass, which keeps the trial's useful sites.
type SiteKey = Vec<(BytePos, BytePos)>;

/// What the trial knows of a site past [`SMALL`]: the bindings of the objects it takes (its
/// receiver's, its arguments', whatever holds its result) and whether its result is read once for
/// a field. It removes an object if one of them dissolves.
struct Record {
    key: SiteKey,
    bindings: Vec<Key>,
    /// How many objects reading its result once removes: its own (`a.rotate(q).y`), and an
    /// array of a field read once by index (`p.mul(m).m[8]`).
    field_read: usize,
    /// The size of what the site became (its body with the calls in it inlined in turn).
    expanded: usize,
}

/// What the trial learned of a site: the objects it removes, the size it expands to.
#[derive(Clone, Copy, Default)]
struct Trial {
    removed: usize,
    expanded: usize,
}

/// The size of a tree in nodes, as a body's cost counts them.
fn size<N: VisitWith<Shape>>(n: &N) -> usize {
    let mut s = Shape { why: None, cost: 0, function: false };
    n.visit_with(&mut s);
    s.cost
}

struct Inliner<'r, 'f> {
    reg: &'r Registry,
    g: &'r Global,
    facts: &'f mut Facts,
    stats: &'f mut Stats,
    this: Option<BytePos>,
    method_this: Option<Option<BytePos>>,
    list: List,
    pending: Vec<Stmt>,
    lets: Vec<Ident>,
    stack: Vec<(Key, Atom)>,
    assigned_here: Vec<HashSet<Key>>,
    /// `None`: the trial (every site past [`SMALL`] inlined and recorded); `Some`: the sites past
    /// it the trial found an object dissolved at.
    useful: Option<&'r HashMap<SiteKey, Trial>>,
    /// The sites being expanded (each one's call), outermost first: a site's identity.
    path: SiteKey,
    records: Vec<Record>,
    /// The trial's record of the expansion the expression just visited is (its value).
    produced: Option<usize>,
    site: Site,
    /// The class being visited is the top-level item's own (its members are sites of their own).
    class_top: bool,
    /// The module's top-level context: a temp at its top level is a module binding (the linker
    /// keys those by it), named `__chisel_<n>_…`.
    top: SyntaxContext,
    counter: usize,
    /// The fresh names of the locals the bodies being expanded never assign again.
    stable: Vec<HashSet<Key>>,
    /// Visiting a struct class's method no code reads by name: the linker drops it, so its sites
    /// do not count toward a callee's cap ([`BIG_SITES`]).
    dead: bool,
    /// The methods whose receiver is being visited (a chain: `a.mul(b).mul(c)`).
    recv_of: Vec<String>,
    /// The trial's record of the expansion whose result the member just visited read once.
    field_of: Option<usize>,
    /// chisel's temps an inlined body assigns (a parameter, a `let`): never inert.
    mutable: HashSet<Key>,
}

impl<'r> Inliner<'r, '_> {
    fn know(&self) -> Know<'r, '_> {
        Know { reg: self.reg, facts: self.facts, this: self.this }
    }

    /// Evaluating it has no effect, and nothing can change its value while an inlined body runs.
    fn inert(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(Lit::Regex(_)) => false,
            Expr::Lit(_) | Expr::This(_) => true,
            Expr::Paren(p) => self.inert(&p.expr),
            Expr::Unary(u) => matches!(u.op, UnaryOp::Minus | UnaryOp::Void) && matches!(&*u.arg, Expr::Lit(Lit::Num(_))),
            Expr::Ident(id) => {
                if self.reg.unresolved.contains(&id.ctxt) {
                    return matches!(&*id.sym, "undefined" | "NaN" | "Infinity");
                }
                let k = key(id);
                if self.assigned_here.iter().any(|s| s.contains(&k)) {
                    return false;
                }
                if self.facts.temps.contains(&k) {
                    // A parameter or a local an inlined body assigns is no snapshot.
                    return !self.mutable.contains(&k);
                }
                !self.g.closure_assigned.contains(&k)
            }
            _ => false,
        }
    }

    /// A binding of chisel's own here: a fresh identity in a block, a module binding at the top.
    fn fresh(&mut self, name: &str) -> Ident {
        if self.list == List::Module {
            self.counter += 1;
            Ident::new(Atom::from(format!("__chisel_{}_{name}", self.counter)), DUMMY_SP, self.top)
        } else {
            fresh(name)
        }
    }

    fn note(&mut self, id: &Ident, v: Option<&Expr>, stable: bool) {
        let k = key(id);
        self.facts.temps.insert(k.clone());
        let Some(v) = v.filter(|_| stable) else { return };
        let know = self.know();
        let (inst, num, int, tuple, dense, prim) = (know.inst(v), know.num(v), know.int(v), know.tuple(v), know.dense(v), know.prim(v));
        if let Some(i) = inst {
            self.facts.inst.insert(k.clone(), i);
        }
        if num {
            self.facts.nums.insert(k.clone());
        }
        if int {
            self.facts.ints.insert(k.clone());
        }
        if dense {
            self.facts.dense.insert(k.clone());
        }
        if prim {
            self.facts.prims.insert(k.clone());
        }
        if let Some(n) = tuple {
            self.facts.tuples.insert(k, n);
        }
    }

    /// `v` in a temp: a `const` before the statement, or a `let` assigned in `parts`.
    fn bind(&mut self, v: Expr, hoist: bool, parts: &mut Vec<Expr>, name: &str) -> Expr {
        self.bind_as(v, hoist, parts, name, false)
    }

    /// `v` in a temp the body assigns (`assigned`: a `let`, of which nothing is known).
    fn bind_as(&mut self, v: Expr, hoist: bool, parts: &mut Vec<Expr>, name: &str, assigned: bool) -> Expr {
        let mut id = self.fresh(name);
        if self.know().inst(&v).is_some() {
            // The engine's class hint for an object that may stay one, by the place of its value.
            let lo = v.span().lo;
            if !lo.is_dummy() {
                id.span = Span::new(lo, lo);
            }
        }
        self.note(&id, Some(&v), !assigned);
        if assigned {
            self.mutable.insert(key(&id));
        } else if !hoist {
            self.facts.expr_temps.insert(key(&id));
        }
        if hoist {
            let kind = if assigned { VarDeclKind::Let } else { VarDeclKind::Const };
            self.pending.push(var_stmt(kind, BindingIdent { id: id.clone(), type_ann: None }, Some(v)));
        } else {
            self.lets.push(id.clone());
            parts.push(assign(&id, v));
        }
        Expr::Ident(id)
    }

    fn discard(&mut self, v: Expr, hoist: bool, parts: &mut Vec<Expr>) {
        if hoist {
            self.pending.push(expr_stmt(v));
        } else {
            parts.push(v);
        }
    }

    fn plan(&mut self, obj: &Expr, name: &Atom, args: &[ExprOrSpread], getter: bool, span: Span, hoist: bool) -> Option<Plan<'r>> {
        if self.list == List::None {
            return None;
        }
        if !getter && matches!(unparen(obj), Expr::This(_)) {
            if let Some(plan) = self.plan_this(name, args, span, hoist) {
                return Some(plan);
            }
        }
        let know = self.know();
        let (cls, b, inst, kind) = if let Some(cls) = know.static_class(obj) {
            let b = if getter { cls.static_getters.get(name) } else { cls.statics.get(name) };
            (cls, b, None, if getter { MemberKind::StaticGetter } else { MemberKind::Static })
        } else {
            let i = know.inst(obj)?;
            let cls = self.reg.class_at(i.class)?;
            let b = if getter { cls.getters.get(name) } else { cls.methods.get(name) };
            (cls, b, Some(i), if getter { MemberKind::Getter } else { MemberKind::Method })
        };
        let is_static = inst.is_none();
        let Some(body) = b else {
            // A member the whole-program proof refused: it may be another at run time.
            if let Some(why) = cls.refused(kind, name) {
                let r = format!("{}.{name}: {why}", cls.name);
                if self.useful.is_some() {
                    sites_log(&format!("KEPT {r}: {}.{name}", show(obj)));
                }
                self.stats.kept.push((self.site.clone(), r));
            }
            return None;
        };
        let tag = format!("{}.{}{}", cls.name, name, if is_static { " (static)" } else { "" });
        let stack = (cls.key.clone(), Atom::from(format!("{}{}", if is_static { "static " } else { "" }, name)));
        let args_pure = args.iter().all(|a| a.spread.is_none() && effect_free(&a.expr));
        // A receiver that may be null throws where the call looked the method up: at the body's
        // first read of a field when nothing comes before it, else at a read of the method's
        // name (a getter's would run it: a getter's site is then a call).
        let maybe_null = inst.is_some_and(|i| !i.fresh);
        let needs_guard = maybe_null && !(args_pure && body.this_first);
        let nullish = needs_guard && getter;
        let class = is_static.then(|| cls.key.clone());
        let text = || format!("{}.{name}({})", show(obj), args.iter().map(|a| show(&a.expr)).collect::<Vec<_>>().join(", "));
        let site = text();
        let mut plan = self.settle(tag, stack, body, nullish, args, span, hoist, class, site)?;
        plan.guard = needs_guard.then(|| name.clone());
        Some(plan)
    }

    /// A call `this.m(…)` in an ordinary class's instance code, of the one method it can reach
    /// (`Registry::this_methods`): inlined where the method is small ([`SMALL`], the call being
    /// the costly part of it) and an expression, at a call inside a function, as a small
    /// function is (`plan_fn`).
    fn plan_this(&mut self, name: &Atom, args: &[ExprOrSpread], span: Span, hoist: bool) -> Option<Plan<'r>> {
        let (owner, tag, body) = self.reg.this_methods.get(&(self.this?, name.clone()))?;
        if body.cost > SMALL || body.form == Form::Stmts || self.list != List::Block {
            return None;
        }
        let stack = (owner.clone(), name.clone());
        let site = format!("this.{name}({})", args.iter().map(|a| show(&a.expr)).collect::<Vec<_>>().join(", "));
        self.settle(tag.clone(), stack, body, false, args, span, hoist, None, site)
    }

    /// A call of a top-level function whose binding never changes (`Registry::fn_bodies`), where
    /// it concerns a struct: the function returns an instance, or an argument is one.
    fn plan_fn(&mut self, f: &Ident, args: &[ExprOrSpread], span: Span, hoist: bool) -> Option<Plan<'r>> {
        if self.list == List::None {
            return None;
        }
        // A `*Like` helper folds instead (`fold_helper`).
        if self.reg.helpers.contains_key(&key(f)) || !on("fn") {
            return None;
        }
        let (name, body) = self.reg.fn_bodies.get(&key(f))?;
        let know = self.know();
        let is_struct = |c: BytePos| self.reg.class_at(c).is_some();
        let concerns = matches!(body.ret, Ret::Class(c, _) if is_struct(c)) || args.iter().any(|a| a.spread.is_none() && know.inst(&a.expr).is_some_and(|i| is_struct(i.class)));
        // Any other function only when it is small, about what the call itself is once written
        // out, and an expression (`clamp`, `mix`, a lookup): one with statements before its
        // `return` is a loop or a `throw` (`fail(msg)`), where the call's cost is not what matters
        // and each site would repeat them. Not in a module's own statements, which run once.
        if !concerns && (!on("fn-any") || body.cost > SMALL_FN || body.form == Form::Stmts || self.list != List::Block || self.reg.typed_fns.contains(&key(f))) {
            return None;
        }
        let tag = format!("{name} (function)");
        let stack = (key(f), Atom::from(""));
        let site = format!("{name}({})", args.iter().map(|a| show(&a.expr)).collect::<Vec<_>>().join(", "));
        self.settle(tag, stack, body, false, args, span, hoist, None, site)
    }

    /// The rules every site meets (see the module comment), the reason it is kept as a call noted.
    #[allow(clippy::too_many_arguments)]
    fn settle(&mut self, tag: String, stack: (Key, Atom), body: &'r Body, nullish: bool, args: &[ExprOrSpread], span: Span, hoist: bool, class: Option<Key>, site: String) -> Option<Plan<'r>> {
        let link = self.recv_of.last() == Some(&tag);
        let mut key = self.path.clone();
        key.push((span.lo, span.hi));
        // A site is as big as what it expands to (the trial's count, all of it inlined).
        let seen = self.useful.and_then(|u| u.get(&key)).copied();
        let trial = seen.unwrap_or_default();
        let cost = seen.map_or(body.cost, |t| t.expanded);
        let tentative = cost > SMALL;
        let reason = if let Some(why) = body.why_not {
            Some(format!("{tag}: {why}"))
        } else if body.form == Form::Stmts && !hoist {
            Some(format!("{tag}: statements, at a call that does not start its statement"))
        } else if self.stack.contains(&stack) {
            Some(format!("{tag}: recursion"))
        } else if args.iter().any(|a| a.spread.is_some()) {
            Some(format!("{tag}: a spread argument"))
        } else if nullish {
            Some(format!("{tag}: a getter of a receiver that may be null, read first"))
        } else if tentative && self.useful.is_some() && trial.removed == 0 {
            Some(format!("{tag}: too big for a site that removes no object"))
        } else if cost > MEDIUM && !on("big") {
            Some(format!("{tag}: too big (off)"))
        } else if cost > MEDIUM && self.useful.is_some() && trial.removed < 2 {
            Some(format!("{tag}: too big for a site that removes fewer than two objects"))
        } else if cost > MEDIUM && !hoist {
            // Inside an expression its own objects would stay objects (`let`s of the caller).
            Some(format!("{tag}: too big for a call that does not start its statement"))
        } else if cost > MEDIUM && self.useful.is_some() && !link && self.stats.sites.get(&tag).copied().unwrap_or(0) >= BIG_SITES {
            Some(format!("{tag}: too big, inlined at its first sites only"))
        } else {
            None
        };
        if reason.is_none() && tentative && self.useful.is_some() {
            sites_log(&format!("INLINED {tag} cost {} expands to {} removes {}: {site}", body.cost, trial.expanded, trial.removed));
        }
        if let Some(r) = reason {
            if self.useful.is_some() {
                sites_log(&format!("KEPT {r}: {site}"));
            }
            self.stats.kept.push((self.site.clone(), r));
            return None;
        }
        Some(Plan { tag, guard: None, link, stack, body, class, key })
    }

    /// The trial's note that `rec`'s site takes (or yields) the object a binding holds.
    fn takes(&mut self, rec: Option<usize>, e: &Expr) {
        if let (Some(r), Expr::Ident(id)) = (rec, unparen(e)) {
            let k = key(id);
            if self.facts.inst.contains_key(&k) || self.facts.tuples.contains_key(&k) {
                self.records[r].bindings.push(k);
            }
        }
    }

    /// The body of `plan` in place of the call: `recv` and `args` as written (processed here).
    fn expand(&mut self, recv: Option<Expr>, args: Vec<Expr>, plan: Plan<'r>, hoist: bool) -> Expr {
        let Plan { tag, guard, link, stack, body, class, key: site_key } = plan;
        let rec = self.useful.is_none().then(|| {
            self.records.push(Record { key: site_key.clone(), bindings: Vec::new(), field_read: 0, expanded: 0 });
            self.records.len() - 1
        });
        let mut targets = Targets::default();
        if let Some(r) = &recv {
            r.visit_with(&mut targets);
        }
        for a in &args {
            a.visit_with(&mut targets);
        }
        self.assigned_here.push(targets.0);
        let mut parts: Vec<Expr> = Vec::new();
        // The size of the receiver and the arguments as processed (their own expansions in):
        // what the site adds is the rest.
        let mut inner = 0;
        let pending_mark = self.pending.len();
        let this_val: Option<Expr> = match recv {
            Some(mut r) => {
                let mark = self.pending.len();
                self.recv_of.push(tag.clone());
                self.ex(&mut r, hoist);
                self.recv_of.pop();
                inner += size(&r) + self.pending[mark..].iter().map(size).sum::<usize>();
                let made = self.produced.take();
                let v = if self.inert(&r) { r } else { self.bind(r, hoist, &mut parts, &format!("this_{}", stack.1.trim_start_matches("static "))) };
                self.takes(made, &v);
                self.takes(rec, &v);
                if let Some(name) = &guard {
                    let read = member(v.clone(), name);
                    self.discard(read, hoist, &mut parts);
                }
                Some(v)
            }
            None => class.map(|k| Expr::Ident(Ident::new(k.0.clone(), DUMMY_SP, k.1))),
        };
        let mut vals = Vec::with_capacity(args.len());
        let mut made = Vec::with_capacity(args.len());
        // An argument is no link of a chain the call is one of. One that is not inert is bound
        // below, in order: an argument after it puts no temp before the statement.
        self.recv_of.push(String::new());
        let mut before_inert = true;
        for mut a in args {
            let mark = self.pending.len();
            self.ex(&mut a, hoist && before_inert);
            before_inert = before_inert && self.inert(&a);
            inner += size(&a) + self.pending[mark..].iter().map(size).sum::<usize>();
            made.push(self.produced.take());
            vals.push(a);
        }
        self.recv_of.pop();
        let mut made = made.into_iter();
        let mut env: HashMap<Key, Expr> = HashMap::new();
        // The parameter that takes its argument in place: the last whose argument is not inert,
        // read once, as the first thing the body evaluates (`fromArray([…])` is `new Mat4([…],
        // true)`), nothing evaluated after its argument before that read.
        let in_place = {
            let n = vals.len().min(body.params.len());
            let last = (0..n).rev().find(|&i| !self.inert(&vals[i]));
            last.filter(|&i| {
                vals.len() == n
                    && body.params[i + 1..].iter().all(|p| p.default.is_none())
                    && body.params[i].default.is_none()
                    && !body.assigned.contains(&body.params[i].id)
                    && first_read(&body.stmts, &body.params[i].id, &body.params, self.g)
            })
        };
        // The arguments in order (bound where they are not inert), then the defaults in order:
        // a default runs when the body is entered, after every argument.
        enum Arg {
            Value(Expr),
            Default,
            Maybe(Expr),
        }
        let mut vals = vals.into_iter();
        let mut given = Vec::with_capacity(body.params.len());
        for (pi, p) in body.params.iter().enumerate() {
            let name = p.id.0.to_string();
            let assigned = body.assigned.contains(&p.id);
            given.push(match (vals.next(), &p.default) {
                (Some(v), None) if in_place == Some(pi) => Arg::Value(self.gated(v, p)),
                (Some(v), None) => {
                    let v = self.gated(v, p);
                    Arg::Value(self.param_val(v, assigned, hoist, &mut parts, &name))
                }
                (Some(v), Some(_)) => match self.know().undef(&v) {
                    Some(false) => Arg::Value(self.param_val(v, assigned, hoist, &mut parts, &name)),
                    Some(true) => {
                        if !self.inert(&v) {
                            self.discard(v, hoist, &mut parts);
                        }
                        Arg::Default
                    }
                    None => Arg::Maybe(if self.inert(&v) { v } else { self.bind(v, hoist, &mut parts, &name) }),
                },
                (None, Some(_)) => Arg::Default,
                (None, None) => Arg::Value(if assigned { self.bind_as(void0(), hoist, &mut parts, &name, true) } else { void0() }),
            });
        }
        for v in vals {
            if !self.inert(&v) {
                self.discard(v, hoist, &mut parts);
            }
        }
        for (p, g) in body.params.iter().zip(given) {
            let name = p.id.0.to_string();
            let assigned = body.assigned.contains(&p.id);
            let made = made.next().flatten();
            let v = match (g, &p.default) {
                (Arg::Value(v), _) => v,
                (Arg::Default, Some(d)) => self.default_val(d, &env, this_val.as_ref(), assigned, hoist, &mut parts, &name),
                (Arg::Maybe(t), Some(d)) => {
                    let mut d = (**d).clone();
                    subst(&mut d, &env, &HashMap::new(), this_val.as_ref());
                    let mut c = cond(bin(t.clone(), BinaryOp::EqEqEq, void0()), d, t);
                    self.ex(&mut c, hoist);
                    self.bind_as(c, hoist, &mut parts, &name, assigned)
                }
                (_, None) => unreachable!("a parameter with no default takes its value"),
            };
            self.takes(made, &v);
            self.takes(rec, &v);
            env.insert(p.id.clone(), v);
        }
        self.stack.push(stack);
        self.path.push(*site_key.last().unwrap());
        let renames: HashMap<Key, Ident> = body
            .locals
            .iter()
            .map(|k| (k.clone(), if self.list == List::Module { self.fresh(&k.0) } else { fresh_like(&k.0, k) }))
            .collect();
        for (k, r) in &renames {
            if body.assigned.contains(k) {
                self.mutable.insert(key(r));
            }
        }
        let mut stmts = body.stmts.clone();
        for s in &mut stmts {
            s.visit_mut_with(&mut Subst { env: &env, renames: &renames, this: this_val.as_ref() });
        }
        self.stable.push(renames.iter().filter(|(k, _)| !body.assigned.contains(*k)).map(|(_, r)| key(r)).collect());
        let result = self.body_value(stmts, hoist, &mut parts, &renames, body);
        self.stable.pop();
        self.stack.pop();
        self.path.pop();
        self.assigned_here.pop();
        if !self.dead && !link {
            *self.stats.sites.entry(tag.clone()).or_default() += 1;
        }
        self.stats.inlined.push((self.site.clone(), format!("{tag} ({} nodes)", body.cost)));
        let out = seq(parts, result);
        if let Some(r) = rec {
            self.records[r].expanded = (size(&out) + self.pending[pending_mark..].iter().map(size).sum::<usize>()).saturating_sub(inner);
        }
        self.produced = rec;
        out
    }

    /// An inlined body's statements (substituted): those before the first that holds a `return`
    /// as statements (before the caller's statement where `hoist`, else parts of the comma
    /// expression at the call), the rest one expression ([`Self::conv`]), the body's value.
    fn body_value(&mut self, stmts: Vec<Stmt>, hoist: bool, parts: &mut Vec<Expr>, renames: &HashMap<Key, Ident>, body: &Body) -> Expr {
        let mut list: std::collections::VecDeque<Stmt> = stmts.into();
        while list.front().is_some_and(|s| !has_return(s)) {
            match list.pop_front().unwrap() {
                Stmt::Decl(Decl::Var(v)) => {
                    let kind = v.kind;
                    for d in v.decls {
                        let Pat::Ident(b) = d.name else { continue };
                        let init = d.init.map(|mut x| {
                            self.ex(&mut x, hoist);
                            *x
                        });
                        let made = self.produced.take();
                        let original = renames.iter().find(|(_, r)| key(r) == key(&b.id)).map(|(k, _)| k.clone());
                        let stable = original.is_some_and(|k| !body.assigned.contains(&k));
                        self.note(&b.id, init.as_ref(), stable);
                        self.takes(made, &Expr::Ident(b.id.clone()));
                        if hoist {
                            self.pending.push(var_stmt(kind, b, init));
                        } else {
                            if stable {
                                self.facts.once.insert(key(&b.id));
                                self.facts.expr_temps.insert(key(&b.id));
                            }
                            self.lets.push(b.id.clone());
                            parts.push(assign(&b.id, init.unwrap_or_else(void0)));
                        }
                    }
                }
                Stmt::Expr(es) => {
                    let mut x = *es.expr;
                    self.ex(&mut x, hoist);
                    if hoist {
                        self.pending.push(Stmt::Expr(ExprStmt { span: es.span, expr: Box::new(x) }));
                    } else {
                        parts.push(x);
                    }
                }
                Stmt::Empty(_) => {}
                // A statement of the caller's, before its statement.
                mut s if hoist => {
                    self.stmt(&mut s);
                    self.pending.push(s);
                }
                s => {
                    if let Some(x) = self.conv_unit(s) {
                        parts.push(x);
                    }
                }
            }
        }
        match list.len() {
            0 => void0(),
            1 if matches!(list[0], Stmt::Return(_)) => {
                let Some(Stmt::Return(r)) = list.pop_front() else { unreachable!() };
                r.arg.map_or_else(void0, |mut x| {
                    self.ex(&mut x, hoist);
                    *x
                })
            }
            _ => self.conv(list.into(), hoist && parts.is_empty()),
        }
    }

    /// A statement list whose returns [`expr_flow`] accepts, as one expression of `?:` and `,`
    /// whose value is what the list returns (`void 0` where it falls off its end): a declaration
    /// is a `let` of the caller's assigned there, an `if` that returns on one side takes the rest
    /// of the list on the other, one that returns on no side is an operand (`t && (…)`), a
    /// `switch` a chain of `===` tests. A test the arguments' kinds decide, or literals compared,
    /// takes its branch only. `hoist`: the first thing the list evaluates may put a temp before
    /// the caller's statement.
    fn conv(&mut self, list: Vec<Stmt>, hoist: bool) -> Expr {
        let mut parts: Vec<Expr> = Vec::new();
        let mut list: std::collections::VecDeque<Stmt> = list.into();
        let mut first = hoist;
        while let Some(s) = list.pop_front() {
            match s {
                Stmt::Empty(_) => {}
                Stmt::Decl(Decl::Var(v)) => {
                    for d in v.decls {
                        let Pat::Ident(b) = d.name else { continue };
                        let init = match d.init {
                            Some(mut x) => {
                                self.ex(&mut x, first);
                                *x
                            }
                            None => void0(),
                        };
                        self.produced = None;
                        first = false;
                        let stable = self.stable.last().is_some_and(|s| s.contains(&key(&b.id)));
                        self.note(&b.id, Some(&init), stable);
                        if stable {
                            self.facts.once.insert(key(&b.id));
                            self.facts.expr_temps.insert(key(&b.id));
                        }
                        self.lets.push(b.id.clone());
                        parts.push(assign(&b.id, init));
                    }
                }
                Stmt::Expr(es) => {
                    let mut x = *es.expr;
                    self.ex(&mut x, first);
                    first = false;
                    parts.push(x);
                }
                Stmt::Block(b) => {
                    for s in b.stmts.into_iter().rev() {
                        list.push_front(s);
                    }
                }
                Stmt::Return(r) => {
                    let v = r.arg.map_or_else(void0, |mut x| {
                        self.ex(&mut x, first);
                        *x
                    });
                    return seq(parts, v);
                }
                Stmt::If(i) => {
                    let mut test = *i.test;
                    self.ex(&mut test, first);
                    let cons = vec![*i.cons];
                    let alt: Vec<Stmt> = i.alt.map(|a| vec![*a]).unwrap_or_default();
                    let flow = |l: &[Stmt]| expr_flow(&l.iter().collect::<Vec<_>>()).unwrap_or(Ends::Some);
                    let (c, a) = (flow(&cons), flow(&alt));
                    let rest: Vec<Stmt> = list.drain(..).collect();
                    let decided = self.decide(&test);
                    if c == Ends::Never && a == Ends::Never {
                        let x = match decided {
                            Some(true) => self.conv_unit_list(cons),
                            Some(false) => self.conv_unit_list(alt),
                            None => {
                                let (x, y) = (self.conv_unit_list(cons), self.conv_unit_list(alt));
                                Some(match (x, y) {
                                    (Some(x), Some(y)) => cond(test, x, y),
                                    (Some(x), None) => bin(test, BinaryOp::LogicalAnd, x),
                                    (None, Some(y)) => bin(test, BinaryOp::LogicalOr, y),
                                    (None, None) => test,
                                })
                            }
                        };
                        parts.extend(x);
                        first = false;
                        list = rest.into();
                        continue;
                    }
                    let joined = |side: Vec<Stmt>, rest: &[Stmt]| -> Vec<Stmt> {
                        let mut l = side;
                        l.extend(rest.iter().cloned());
                        l
                    };
                    let (cons, alt) = match (c, a) {
                        (Ends::Always, Ends::Always) => (cons, alt),
                        _ if rest.is_empty() => (cons, alt),
                        (Ends::Always, _) => (cons, joined(alt, &rest)),
                        _ => (joined(cons, &rest), alt),
                    };
                    let v = match decided {
                        Some(true) => self.conv(cons, false),
                        Some(false) => self.conv(alt, false),
                        None => {
                            let x = self.conv(cons, false);
                            let y = self.conv(alt, false);
                            cond(test, x, y)
                        }
                    };
                    return seq(parts, v);
                }
                Stmt::Switch(sw) => {
                    let mut d = *sw.discriminant;
                    self.ex(&mut d, first);
                    let d = if self.inert(&d) { d } else { self.bind(d, false, &mut parts, "k") };
                    let rest: Vec<Stmt> = list.drain(..).collect();
                    // The cases in order, each group of tests with the statements it leads to; a
                    // test known to match ends the chain (the tests before it in its group are
                    // still evaluated, in order, as the switch evaluates them).
                    let mut chain: Vec<(Expr, Vec<Stmt>)> = Vec::new();
                    let mut tests: Vec<Expr> = Vec::new();
                    let mut last: Option<(Option<Expr>, Vec<Stmt>)> = None;
                    let mut matched = false;
                    for c in sw.cases {
                        let Some(t) = c.test else {
                            // The tests of the empty cases before it are still evaluated.
                            let group = tests.drain(..).reduce(|a, b| bin(a, BinaryOp::LogicalOr, b));
                            last = Some((group, c.cons));
                            break;
                        };
                        if !matched {
                            let mut t = *t;
                            self.ex(&mut t, false);
                            let eq = bin(d.clone(), BinaryOp::EqEqEq, t);
                            match self.decide(&eq) {
                                Some(false) => {}
                                Some(true) => matched = true,
                                None => tests.push(eq),
                            }
                        }
                        if c.cons.is_empty() {
                            continue;
                        }
                        let group = tests.drain(..).reduce(|a, b| bin(a, BinaryOp::LogicalOr, b));
                        if matched {
                            last = Some((group, c.cons));
                            break;
                        }
                        if let Some(g) = group {
                            chain.push((g, c.cons));
                        }
                    }
                    let mut v = match last {
                        Some((prefix, cons)) => {
                            let x = self.conv(cons, false);
                            match prefix {
                                Some(p) => seq(vec![p], x),
                                None => x,
                            }
                        }
                        None => self.conv(rest, false),
                    };
                    for (test, cons) in chain.into_iter().rev() {
                        let x = self.conv(cons, false);
                        v = cond(test, x, v);
                    }
                    return seq(parts, v);
                }
                _ => unreachable!("a statement `expr_flow` refuses"),
            }
        }
        seq(parts, void0())
    }

    /// A statement no path of which returns, as an expression evaluated for its effects (`None`:
    /// it has none).
    fn conv_unit(&mut self, s: Stmt) -> Option<Expr> {
        self.conv_unit_list(vec![s])
    }

    fn conv_unit_list(&mut self, list: Vec<Stmt>) -> Option<Expr> {
        let mut x = unparen_owned(self.conv(list, false));
        if let Expr::Seq(q) = &mut x {
            if q.exprs.last().is_some_and(|l| is_void0(l)) {
                q.exprs.pop();
            }
            if q.exprs.len() == 1 {
                return Some(*q.exprs.pop().unwrap());
            }
        }
        if is_void0(&x) {
            None
        } else {
            Some(paren(x))
        }
    }

    /// A test of an inlined body the arguments decide (their kinds, literals compared): it runs no
    /// code, so it is not evaluated.
    fn decide(&self, t: &Expr) -> Option<bool> {
        if !effect_free(t) {
            return None;
        }
        self.know().test(t)
    }

    /// The argument `v` of a parameter declared `f64` / `i32`, as the call's entry converted it:
    /// through the SDK's gate (`f64(v)`, `i32(v)`). A value that is that number already is left
    /// as it is: a number literal (an int32 one for `i32`), and for `f64` arithmetic that gives a
    /// number whatever its operands (`- * / %`, unary `-` / `+`).
    fn gated(&self, v: Expr, p: &Param) -> Expr {
        let Some(ty) = self.reg.num_params.get(&p.at).copied() else { return v };
        let Some(gate) = self.reg.gate_fns.get(&ty) else { return v };
        let number = match unparen(&v) {
            Expr::Lit(Lit::Num(n)) => ty == NumType::F64 || (n.value.fract() == 0.0 && n.value.abs() < 2147483648.0),
            Expr::Bin(b) => ty == NumType::F64 && matches!(b.op, BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod),
            Expr::Unary(u) => ty == NumType::F64 && matches!(u.op, UnaryOp::Minus | UnaryOp::Plus),
            // A call of the gate itself.
            Expr::Call(c) => matches!(&c.callee, Callee::Expr(f) if matches!(unparen(f), Expr::Ident(id) if key(id) == key(gate))),
            _ => false,
        };
        if number {
            return v;
        }
        Expr::Call(CallExpr { span: v.span(), ctxt: SyntaxContext::empty(), callee: Callee::Expr(Box::new(Expr::Ident(gate.clone()))), args: vec![ExprOrSpread { spread: None, expr: Box::new(v) }], type_args: None })
    }

    fn param_val(&mut self, v: Expr, assigned: bool, hoist: bool, parts: &mut Vec<Expr>, name: &str) -> Expr {
        if self.inert(&v) && !assigned {
            v
        } else {
            self.bind_as(v, hoist, parts, name, assigned)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn default_val(&mut self, d: &Expr, env: &HashMap<Key, Expr>, this: Option<&Expr>, assigned: bool, hoist: bool, parts: &mut Vec<Expr>, name: &str) -> Expr {
        let mut x = d.clone();
        subst(&mut x, env, &HashMap::new(), this);
        self.ex(&mut x, hoist);
        self.param_val(x, assigned, hoist, parts, name)
    }

    // ---- statements ----

    fn stmt(&mut self, s: &mut Stmt) {
        let root = self.list == List::Block;
        match s {
            Stmt::Expr(es) => {
                let was = matches!(unparen(&es.expr), Expr::Call(_) | Expr::Member(_));
                self.ex(&mut es.expr, root);
                // A value nothing reads, left by an inlined body (`v.set(…)` returns `this`).
                if was {
                    if self.inert(&es.expr) {
                        *s = Stmt::Empty(EmptyStmt { span: DUMMY_SP });
                    } else if let Expr::Paren(p) = &mut *es.expr {
                        if let Expr::Seq(q) = &mut *p.expr {
                            if q.exprs.len() > 1 && q.exprs.last().is_some_and(|x| self.inert(x)) {
                                q.exprs.pop();
                            }
                        }
                    }
                }
            }
            Stmt::Decl(Decl::Var(v)) => {
                for (i, d) in v.decls.iter_mut().enumerate() {
                    d.name.visit_mut_with(self);
                    if let Some(init) = &mut d.init {
                        self.ex(init, root && i == 0);
                        let made = self.produced.take();
                        if let Pat::Ident(b) = &d.name {
                            self.takes(made, &Expr::Ident(b.id.clone()));
                        }
                    }
                }
            }
            Stmt::Return(r) => {
                if let Some(a) = &mut r.arg {
                    self.ex(a, root);
                }
            }
            Stmt::Throw(t) => self.ex(&mut t.arg, root),
            Stmt::If(i) => {
                self.ex(&mut i.test, root);
                if !self.stack.is_empty() {
                    if let Some(taken) = self.decide(&i.test) {
                        let branch = if taken { Some(i.cons.take()) } else { i.alt.take() };
                        *s = match branch {
                            Some(mut b) => {
                                ensure_block(&mut b);
                                self.stmt(&mut b);
                                *b
                            }
                            None => Stmt::Empty(EmptyStmt { span: DUMMY_SP }),
                        };
                        return;
                    }
                }
                self.child(&mut i.cons);
                if let Some(a) = &mut i.alt {
                    self.child(a);
                }
            }
            Stmt::Switch(sw) => {
                self.ex(&mut sw.discriminant, root);
                for c in &mut sw.cases {
                    if let Some(t) = &mut c.test {
                        self.ex(t, false);
                    }
                    self.visit_mut_stmts(&mut c.cons);
                }
            }
            Stmt::For(f) => {
                match &mut f.init {
                    Some(VarDeclOrExpr::VarDecl(v)) => {
                        for (i, d) in v.decls.iter_mut().enumerate() {
                            if let Some(x) = &mut d.init {
                                self.ex(x, root && i == 0);
                            }
                        }
                    }
                    Some(VarDeclOrExpr::Expr(x)) => self.ex(x, root),
                    None => {}
                }
                if let Some(t) = &mut f.test {
                    self.ex(t, false);
                }
                if let Some(u) = &mut f.update {
                    self.ex(u, false);
                }
                self.child(&mut f.body);
            }
            Stmt::ForIn(f) => {
                self.ex(&mut f.right, root);
                f.left.visit_mut_with(self);
                self.child(&mut f.body);
            }
            Stmt::ForOf(f) => {
                self.ex(&mut f.right, root);
                f.left.visit_mut_with(self);
                self.child(&mut f.body);
            }
            Stmt::While(w) => {
                self.ex(&mut w.test, false);
                self.child(&mut w.body);
            }
            Stmt::DoWhile(w) => {
                self.child(&mut w.body);
                self.ex(&mut w.test, false);
            }
            Stmt::Labeled(l) => self.stmt(&mut l.body),
            Stmt::Block(b) => self.visit_mut_stmts(&mut b.stmts),
            _ => s.visit_mut_children_with(self),
        }
    }

    fn child(&mut self, s: &mut Box<Stmt>) {
        ensure_block(s);
        self.stmt(s);
    }

    // ---- expressions ----

    /// Visits `e`; `hoist`: everything the statement evaluates before `e` is inert, so a temp of
    /// `e` may be a `const` before the statement.
    fn ex(&mut self, e: &mut Expr, hoist: bool) {
        let is_member = matches!(e, Expr::Member(_));
        let expanded = match e {
            Expr::Paren(p) => {
                self.ex(&mut p.expr, hoist);
                return;
            }
            Expr::Call(_) => self.call(e, hoist),
            Expr::Member(_) => self.member(e, hoist),
            _ => {
                self.ex_other(e, hoist);
                false
            }
        };
        if !expanded {
            self.produced = None;
        }
        if !is_member || expanded {
            self.field_of = None;
        }
    }

    fn ex_other(&mut self, e: &mut Expr, hoist: bool) {
        match e {
            Expr::New(n) => {
                let callee_inert = self.inert(&n.callee);
                if !callee_inert {
                    self.ex(&mut n.callee, hoist);
                }
                let mut h = hoist && callee_inert;
                if let Some(args) = &mut n.args {
                    for a in args {
                        let hh = h && a.spread.is_none();
                        self.ex(&mut a.expr, hh);
                        h = hh && self.inert(&a.expr);
                    }
                }
            }
            Expr::Bin(b) => {
                self.ex(&mut b.left, hoist);
                let h = hoist && !matches!(b.op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr | BinaryOp::NullishCoalescing) && self.inert(&b.left);
                self.ex(&mut b.right, h);
                let folded = fold_nullish(&self.know(), e);
                if let Some(x) = folded {
                    *e = x;
                    self.stats.folded.push(self.site.clone());
                }
            }
            Expr::Cond(c) => {
                self.ex(&mut c.test, hoist);
                // In an inlined body, a test its arguments decide takes its branch only.
                if !self.stack.is_empty() {
                    if let Some(taken) = self.decide(&c.test) {
                        let mut x = if taken { c.cons.take() } else { c.alt.take() };
                        self.ex(&mut x, hoist);
                        *e = paren(*x);
                        return;
                    }
                }
                self.ex(&mut c.cons, false);
                self.ex(&mut c.alt, false);
            }
            Expr::Assign(a) => match &mut a.left {
                AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                    let logical = matches!(a.op, AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign);
                    let h = hoist && !logical && (a.op == AssignOp::Assign || self.inert(&Expr::Ident(b.id.clone())));
                    self.ex(&mut a.right, h);
                }
                AssignTarget::Simple(SimpleAssignTarget::Member(m)) => {
                    self.ex(&mut m.obj, hoist);
                    let mut h = hoist && self.inert(&m.obj);
                    if let MemberProp::Computed(c) = &mut m.prop {
                        self.ex(&mut c.expr, h);
                        h = h && self.inert(&c.expr);
                    }
                    let h = h && a.op == AssignOp::Assign;
                    self.ex(&mut a.right, h);
                }
                _ => {
                    a.left.visit_mut_with(self);
                    self.ex(&mut a.right, false);
                }
            },
            Expr::Seq(s) => {
                let mut h = hoist;
                for x in &mut s.exprs {
                    self.ex(x, h);
                    h = h && self.inert(x);
                }
            }
            Expr::Unary(u) => {
                if u.op == UnaryOp::Delete {
                    self.target(&mut u.arg);
                } else {
                    self.ex(&mut u.arg, hoist);
                }
            }
            Expr::Update(u) => self.target(&mut u.arg),
            Expr::Array(a) => {
                let mut h = hoist;
                for x in a.elems.iter_mut().flatten() {
                    let hh = h && x.spread.is_none();
                    self.ex(&mut x.expr, hh);
                    h = hh && self.inert(&x.expr);
                }
            }
            Expr::Tpl(t) => {
                // Each substitution is converted to a string before the next is evaluated: a
                // temp of the next goes before the statement only after a number.
                let mut h = hoist;
                for x in &mut t.exprs {
                    self.ex(x, h);
                    h = h && self.inert(x) && self.know().num(x);
                }
            }
            // A member called (`o.f?.()`, `o.f` as a template's tag) keeps `o` as its receiver: no
            // getter's body there.
            Expr::OptChain(o) => match &mut *o.base {
                OptChainBase::Call(c) => {
                    self.target(&mut c.callee);
                    for a in &mut c.args {
                        self.ex(&mut a.expr, false);
                    }
                }
                OptChainBase::Member(m) => {
                    self.ex(&mut m.obj, false);
                    if let MemberProp::Computed(k) = &mut m.prop {
                        self.ex(&mut k.expr, false);
                    }
                }
            },
            Expr::TaggedTpl(t) => {
                self.target(&mut t.tag);
                for x in &mut t.tpl.exprs {
                    self.ex(x, false);
                }
            }
            Expr::Await(a) => self.ex(&mut a.arg, hoist),
            Expr::Yield(y) => {
                if let Some(a) = &mut y.arg {
                    self.ex(a, hoist);
                }
            }
            _ => e.visit_mut_children_with(self),
        }
    }

    /// A member that is written or deleted: its object and key, never a getter's body.
    fn target(&mut self, e: &mut Expr) {
        match unparen_mut(e) {
            Expr::Member(m) => {
                self.ex(&mut m.obj, false);
                if let MemberProp::Computed(c) = &mut m.prop {
                    self.ex(&mut c.expr, false);
                }
            }
            other => self.ex(other, false),
        }
    }

    fn member(&mut self, e: &mut Expr, hoist: bool) -> bool {
        let plan = {
            let Expr::Member(m) = &*e else { return false };
            match &m.prop {
                MemberProp::Ident(n) => self.plan(&m.obj, &n.sym, &[], true, m.span, hoist),
                _ => None,
            }
        };
        if let Some(plan) = plan {
            let Expr::Member(m) = e.take() else { unreachable!() };
            let recv = plan.class.is_none().then(|| *m.obj);
            *e = self.expand(recv, vec![], plan, hoist);
            return true;
        }
        let Expr::Member(m) = e else { return false };
        self.ex(&mut m.obj, hoist);
        // An expansion's object read once for a field (`a.rotate(q).y`): the field's value, there,
        // where it is built right there (`new C(…)`, a `?:` of two); that value read once by
        // index (`p.mul(m).m[8]`), its element.
        let inner = self.field_of.take();
        let mut field_of = None;
        if let (Some(r), MemberProp::Ident(_)) = (self.produced.take(), &m.prop) {
            if built_here(self.reg, &m.obj) {
                self.records[r].field_read += 1;
                field_of = Some(r);
            }
        }
        if let (Some(r), MemberProp::Computed(c)) = (inner, &m.prop) {
            if matches!(unparen(&c.expr), Expr::Lit(Lit::Num(_))) {
                self.records[r].field_read += 1;
            }
        }
        if let MemberProp::Computed(c) = &mut m.prop {
            let h = hoist && self.inert(&m.obj);
            self.ex(&mut c.expr, h);
        }
        self.field_of = field_of;
        false
    }

    fn call(&mut self, e: &mut Expr, hoist: bool) -> bool {
        let plan = {
            let Expr::Call(c) = &*e else { return false };
            match &c.callee {
                Callee::Expr(callee) => match unparen(callee) {
                    Expr::Member(m) => match &m.prop {
                        MemberProp::Ident(n) => self.plan(&m.obj, &n.sym, &c.args, false, c.span, hoist),
                        _ => None,
                    },
                    Expr::Ident(f) => {
                        let f = f.clone();
                        self.plan_fn(&f, &c.args, c.span, hoist)
                    }
                    _ => None,
                },
                _ => None,
            }
        };
        if let Some(plan) = plan {
            let Expr::Call(c) = e.take() else { unreachable!() };
            let Callee::Expr(callee) = c.callee else { unreachable!() };
            let recv = match unparen_owned(*callee) {
                Expr::Member(m) => plan.class.is_none().then_some(*m.obj),
                _ => None,
            };
            let args = c.args.into_iter().map(|a| *a.expr).collect();
            *e = self.expand(recv, args, plan, hoist);
            return true;
        }
        let Expr::Call(c) = e else { return false };
        let mut args_hoist = false;
        if let Callee::Expr(callee) = &mut c.callee {
            match unparen_mut(callee) {
                Expr::Member(m) => {
                    self.ex(&mut m.obj, hoist);
                    if let MemberProp::Computed(k) = &mut m.prop {
                        let h = hoist && self.inert(&m.obj);
                        self.ex(&mut k.expr, h);
                    }
                    // The arguments run after the method is read, a property read: a temp of
                    // theirs goes before it only when that read runs no code (a `Math` function).
                    args_hoist = hoist && matches!(unparen(&m.obj), Expr::Ident(id) if self.reg.is_global(id, "Math"));
                }
                Expr::Ident(id) => {
                    let id = id.clone();
                    args_hoist = hoist && self.inert(&Expr::Ident(id));
                }
                other => self.ex(other, hoist),
            }
        } else {
            c.callee.visit_mut_children_with(self);
        }
        let mut prev = true;
        for a in &mut c.args {
            let h = args_hoist && prev && a.spread.is_none();
            self.ex(&mut a.expr, h);
            prev = h && self.inert(&a.expr);
        }
        let folded = fold_helper(&self.know(), e).or_else(|| self.spelled(e));
        if let Some(x) = folded {
            *e = x;
            self.stats.folded.push(self.site.clone());
        }
        false
    }

    /// A `*Like` helper's call on a binding of which nothing is known, written out: `h(v)` is
    /// `(v.F ?? v[N])`, what the helper's body computes, with no call. Only where `v` is read twice
    /// for nothing: `this` or a binding nothing can change between the two reads (`inert`), so the
    /// getter `v.F` may run changes neither. Any other argument stays a call.
    fn spelled(&self, e: &Expr) -> Option<Expr> {
        if !on("like") {
            return None;
        }
        let Expr::Call(c) = e else { return None };
        let Callee::Expr(callee) = &c.callee else { return None };
        let Expr::Ident(h) = unparen(callee) else { return None };
        let helper = self.reg.helpers.get(&key(h))?;
        if c.args.len() != 1 || c.args[0].spread.is_some() {
            return None;
        }
        let arg = unparen(&c.args[0].expr);
        if !matches!(arg, Expr::Ident(_) | Expr::This(_)) || !self.inert(arg) {
            return None;
        }
        let right = match helper.index {
            Some(n) => index(arg.clone(), n),
            None => arg.clone(),
        };
        Some(paren(Expr::Bin(BinExpr { span: c.span, op: BinaryOp::NullishCoalescing, left: Box::new(member(arg.clone(), &helper.field)), right: Box::new(right) })))
    }
}

impl VisitMut for Inliner<'_, '_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        self.ex(e, false);
    }

    fn visit_mut_stmts(&mut self, stmts: &mut Vec<Stmt>) {
        let saved_list = std::mem::replace(&mut self.list, List::Block);
        let saved_pending = std::mem::take(&mut self.pending);
        let saved_lets = std::mem::take(&mut self.lets);
        let mut out = Vec::with_capacity(stmts.len());
        // `const a = …, b = …` as one declaration each: each one's call starts its statement.
        let split: Vec<Stmt> = stmts
            .drain(..)
            .flat_map(|s| match s {
                Stmt::Decl(Decl::Var(v)) if v.decls.len() > 1 && v.kind != VarDeclKind::Var => {
                    let VarDecl { span, ctxt, kind, decls, .. } = *v;
                    decls.into_iter().map(|d| Stmt::Decl(Decl::Var(Box::new(VarDecl { span, ctxt, kind, declare: false, decls: vec![d] })))).collect::<Vec<_>>()
                }
                s => vec![s],
            })
            .collect();
        for mut s in split {
            self.stmt(&mut s);
            if !self.lets.is_empty() {
                out.push(lets_stmt(std::mem::take(&mut self.lets)));
            }
            out.append(&mut self.pending);
            if !matches!(s, Stmt::Empty(_)) {
                out.push(s);
            }
        }
        *stmts = out;
        self.list = saved_list;
        self.pending = saved_pending;
        self.lets = saved_lets;
    }

    fn visit_mut_module_items(&mut self, items: &mut Vec<ModuleItem>) {
        let saved = std::mem::replace(&mut self.list, List::Module);
        let mut out = Vec::with_capacity(items.len());
        for (i, it) in items.iter_mut().enumerate() {
            self.site = Site { module: self.site.module, item: i, member: None };
            self.class_top = matches!(item_decl(it), Some(Decl::Class(_)));
            let marks = (self.stats.inlined.len(), self.stats.kept.len(), self.stats.folded.len());
            match it {
                ModuleItem::Stmt(s) => self.stmt(s),
                ModuleItem::ModuleDecl(d) => d.visit_mut_with(self),
            }
            // At the top level every temp is a `let` of the module (the statement's roots are
            // never hoisted there), assigned where the call was.
            debug_assert!(self.pending.is_empty(), "a statement hoisted to a module's top level");
            if !self.lets.is_empty() {
                out.push(ModuleItem::Stmt(lets_stmt(std::mem::take(&mut self.lets))));
            }
            // The item's sites by its place in the module as it now is.
            let at = out.len();
            let st = &mut *self.stats;
            for (site, _) in st.inlined[marks.0..].iter_mut().chain(st.kept[marks.1..].iter_mut()) {
                site.item = at;
            }
            for site in st.folded[marks.2..].iter_mut() {
                site.item = at;
            }
            out.push(std::mem::replace(it, ModuleItem::Stmt(Stmt::Empty(EmptyStmt { span: DUMMY_SP }))));
        }
        *items = out;
        self.list = saved;
    }

    fn visit_mut_function(&mut self, f: &mut Function) {
        let this = self.method_this.take().unwrap_or(None);
        let saved_this = std::mem::replace(&mut self.this, this);
        let saved_list = std::mem::replace(&mut self.list, List::None);
        for p in &mut f.params {
            p.visit_mut_with(self);
        }
        if let Some(b) = &mut f.body {
            self.visit_mut_stmts(&mut b.stmts);
        }
        self.this = saved_this;
        self.list = saved_list;
    }

    fn visit_mut_arrow_expr(&mut self, a: &mut ArrowExpr) {
        let saved_list = std::mem::replace(&mut self.list, List::None);
        for p in &mut a.params {
            p.visit_mut_with(self);
        }
        match &mut *a.body {
            ArrowFunctionBody::FunctionBody(b) => self.visit_mut_stmts(&mut b.stmts),
            ArrowFunctionBody::Expr(x) => {
                let saved_pending = std::mem::take(&mut self.pending);
                let saved_lets = std::mem::take(&mut self.lets);
                self.list = List::Block;
                self.ex(x, true);
                if !self.pending.is_empty() || !self.lets.is_empty() {
                    let mut stmts = Vec::new();
                    if !self.lets.is_empty() {
                        stmts.push(lets_stmt(std::mem::take(&mut self.lets)));
                    }
                    stmts.append(&mut self.pending);
                    stmts.push(Stmt::Return(ReturnStmt { span: DUMMY_SP, arg: Some(x.take()) }));
                    *a.body = ArrowFunctionBody::FunctionBody(FunctionBody { span: DUMMY_SP, stmts });
                }
                self.pending = saved_pending;
                self.lets = saved_lets;
            }
        }
        self.list = saved_list;
    }

    fn visit_mut_class(&mut self, c: &mut swc_core::ecma::ast::Class) {
        let pos = c.span.lo;
        let (saved_this, saved_list) = (self.this, self.list);
        let top = std::mem::replace(&mut self.class_top, false);
        self.list = List::None;
        if let Some(sc) = &mut c.super_class {
            sc.visit_mut_with(self);
        }
        let is_struct = self.reg.class_at(pos).is_some();
        let saved_dead = self.dead;
        for m in &mut c.body {
            if top {
                self.site.member = member_site(m);
            }
            self.dead = saved_dead
                || (is_struct
                    && matches!(m, ClassMember::Method(mm) if matches!(&mm.key, PropName::Ident(n) if !self.g.used.contains(&n.sym))));
            match m {
                ClassMember::Constructor(k) => {
                    self.this = Some(pos);
                    self.list = List::None;
                    for p in &mut k.params {
                        p.visit_mut_with(self);
                    }
                    if let Some(b) = &mut k.body {
                        self.visit_mut_stmts(&mut b.stmts);
                    }
                }
                ClassMember::Method(mm) => {
                    self.method_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_mut_with(self);
                }
                ClassMember::PrivateMethod(mm) => {
                    self.method_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_mut_with(self);
                }
                ClassMember::ClassProp(p) => {
                    self.this = (!p.is_static).then_some(pos);
                    self.list = List::None;
                    p.visit_mut_children_with(self);
                }
                ClassMember::StaticBlock(b) => {
                    self.this = None;
                    self.visit_mut_stmts(&mut b.body.stmts);
                }
                other => {
                    self.this = None;
                    self.list = List::None;
                    other.visit_mut_children_with(self);
                }
            }
            self.this = saved_this;
            self.list = List::None;
        }
        if top {
            self.site.member = None;
        }
        self.dead = saved_dead;
        self.this = saved_this;
        self.list = saved_list;
    }
}

/// A class member's own unit of the linker's tree-shaking (a method, static or not, by its name).
fn member_site(m: &ClassMember) -> Option<(String, bool)> {
    match m {
        ClassMember::Method(mm) => match &mm.key {
            PropName::Ident(n) => Some((n.sym.to_string(), mm.is_static)),
            PropName::Str(s) => s.value.as_str().map(|v| (v.to_string(), mm.is_static)),
            _ => None,
        },
        _ => None,
    }
}

/// A copy of a body made the call site's: the parameters' values, fresh locals, the receiver.
struct Subst<'a> {
    env: &'a HashMap<Key, Expr>,
    renames: &'a HashMap<Key, Ident>,
    this: Option<&'a Expr>,
}

fn subst(e: &mut Expr, env: &HashMap<Key, Expr>, renames: &HashMap<Key, Ident>, this: Option<&Expr>) {
    e.visit_mut_with(&mut Subst { env, renames, this });
}

impl VisitMut for Subst<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Ident(id) => {
                let k = key(id);
                if let Some(v) = self.env.get(&k) {
                    *e = paren(v.clone());
                } else if let Some(r) = self.renames.get(&k) {
                    let span = id.span;
                    *id = r.clone();
                    id.span = span;
                }
            }
            Expr::This(_) => {
                if let Some(t) = self.this {
                    *e = paren(t.clone());
                }
            }
            _ => e.visit_mut_children_with(self),
        }
    }
    fn visit_mut_binding_ident(&mut self, b: &mut BindingIdent) {
        let k = key(&b.id);
        if let Some(r) = self.renames.get(&k) {
            let span = b.id.span;
            b.id = r.clone();
            b.id.span = span;
        } else if let Some(Expr::Ident(v)) = self.env.get(&k) {
            b.id = v.clone();
        }
    }
    fn visit_mut_prop(&mut self, p: &mut Prop) {
        if let Prop::Shorthand(id) = p {
            let k = key(id);
            let v = self.env.get(&k).cloned().or_else(|| self.renames.get(&k).map(|r| Expr::Ident(r.clone())));
            if let Some(v) = v {
                *p = Prop::KeyValue(KeyValueProp { key: PropName::Ident(IdentName::new(id.sym.clone(), id.span)), value: Box::new(v) });
            }
            return;
        }
        p.visit_mut_children_with(self);
    }
}

// ---- scalar replacement ------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum ObjShape {
    Struct(Key),
    Tuple(usize),
}

/// What the scalar replacement did, for the trial's count of the objects a site removes.
#[derive(Default)]
struct Gone {
    /// The bindings whose objects it replaced (an alias is one too).
    keys: HashSet<Key>,
    /// Each one's field locals (a Mat4's array, a tuple itself when it dissolves).
    parts: HashMap<Key, Vec<Key>>,
    /// Those that dissolved only as two paths of their constructor (`new Vec3(v)`, `v` of no
    /// known kind): they do not make a site past [`SMALL`] worth its size.
    branchy: HashSet<Key>,
}

impl Gone {
    /// The objects of `bindings` replaced, with those their fields held.
    fn count(&self, bindings: &[Key]) -> usize {
        let mut seen: HashSet<&Key> = HashSet::new();
        let mut todo: Vec<&Key> = bindings.iter().filter(|b| self.keys.contains(*b) && !self.branchy.contains(*b)).collect();
        while let Some(k) = todo.pop() {
            if seen.insert(k) {
                todo.extend(self.parts.get(k).into_iter().flatten().filter(|p| self.keys.contains(*p)));
            }
        }
        seen.len()
    }
}

#[derive(Clone)]
enum Step {
    Temp(Ident, Expr),
    Eval(Expr),
    Store(usize, Expr),
    /// Two paths on a test (a `?:` whose sides build the object unlike each other, a
    /// constructor's `if` the arguments do not decide): each stores every field once.
    Branch(Expr, Vec<Step>, Vec<Step>),
}

/// Every value the steps compute, branches included.
fn step_values(steps: &[Step]) -> Vec<&Expr> {
    let mut out = Vec::new();
    for s in steps {
        match s {
            Step::Temp(_, x) | Step::Eval(x) | Step::Store(_, x) => out.push(x),
            Step::Branch(t, a, b) => {
                out.push(t);
                out.extend(step_values(a));
                out.extend(step_values(b));
            }
        }
    }
    out
}

/// Every store of the steps, branches included.
fn step_stores(steps: &[Step]) -> Vec<(usize, &Expr)> {
    let mut out = Vec::new();
    for s in steps {
        match s {
            Step::Store(fi, x) => out.push((*fi, x)),
            Step::Branch(_, a, b) => {
                out.extend(step_stores(a));
                out.extend(step_stores(b));
            }
            _ => {}
        }
    }
    out
}

fn has_branch(steps: &[Step]) -> bool {
    steps.iter().any(|s| matches!(s, Step::Branch(..)))
}

/// The steps as statements: a store the assignment of its local (`let`s declared before them),
/// a branch an `if`.
fn step_stmts(steps: Vec<Step>, locals: &[Ident]) -> Vec<Stmt> {
    let block = |stmts: Vec<Stmt>| Box::new(Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts }));
    steps
        .into_iter()
        .map(|s| match s {
            Step::Temp(id, x) => var_stmt(VarDeclKind::Const, BindingIdent { id, type_ann: None }, Some(x)),
            Step::Eval(x) => expr_stmt(x),
            Step::Store(fi, x) => expr_stmt(assign(&locals[fi], x)),
            Step::Branch(t, a, b) => Stmt::If(IfStmt { span: DUMMY_SP, test: Box::new(t), cons: block(step_stmts(a, locals)), alt: Some(block(step_stmts(b, locals))) }),
        })
        .collect()
}

/// What a statement does with one of chisel's expression temps (`try_dissolve_temp`): assigns it
/// once, an operand of a comma expression whose value is not that operand's, and reads its fields
/// after; anything else is no case.
struct TempScan<'a> {
    k: &'a Key,
    init: Option<Expr>,
    fields: Vec<Atom>,
    ok: bool,
    depth: usize,
    /// Inside the operands after the assignment, of its comma expression: where a read may be.
    open: bool,
}

impl Visit for TempScan<'_> {
    fn visit_seq_expr(&mut self, q: &SeqExpr) {
        let n = q.exprs.len();
        let was = self.open;
        for (i, x) in q.exprs.iter().enumerate() {
            if let Expr::Assign(a) = unparen(x) {
                if let AssignTarget::Simple(SimpleAssignTarget::Ident(b)) = &a.left {
                    if key(&b.id) == *self.k {
                        if i + 1 == n || a.op != AssignOp::Assign || self.init.is_some() || self.depth > 0 || !self.fields.is_empty() {
                            self.ok = false;
                        }
                        self.init = Some((*a.right).clone());
                        a.right.visit_with(self);
                        self.open = true;
                        continue;
                    }
                }
            }
            x.visit_with(self);
        }
        self.open = was;
    }
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        if let (Expr::Ident(id), MemberProp::Ident(f)) = (unparen(&m.obj), &m.prop) {
            if key(id) == *self.k {
                if !self.open || self.depth > 0 {
                    self.ok = false;
                }
                self.fields.push(f.sym.clone());
                return;
            }
        }
        m.visit_children_with(self);
    }
    fn visit_simple_assign_target(&mut self, t: &SimpleAssignTarget) {
        match t {
            SimpleAssignTarget::Member(m) if matches!(unparen(&m.obj), Expr::Ident(id) if key(id) == *self.k) => self.ok = false,
            _ => t.visit_children_with(self),
        }
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if matches!(unparen(&u.arg), Expr::Member(m) if matches!(unparen(&m.obj), Expr::Ident(id) if key(id) == *self.k)) {
            self.ok = false;
        }
        u.visit_children_with(self);
    }
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete && refers(&*u.arg, self.k) {
            self.ok = false;
        }
        u.visit_children_with(self);
    }
    fn visit_callee(&mut self, c: &Callee) {
        if let Callee::Expr(e) = c {
            if matches!(unparen(e), Expr::Member(m) if matches!(unparen(&m.obj), Expr::Ident(id) if key(id) == *self.k)) {
                self.ok = false;
            }
        }
        c.visit_children_with(self);
    }
    fn visit_ident(&mut self, id: &Ident) {
        if key(id) == *self.k {
            self.ok = false;
        }
    }
    fn visit_function(&mut self, f: &Function) {
        self.depth += 1;
        f.visit_children_with(self);
        self.depth -= 1;
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        self.depth += 1;
        a.visit_children_with(self);
        self.depth -= 1;
    }
}

/// Puts the steps' expression in place of the temp's assignment.
struct PutTemp<'a> {
    k: &'a Key,
    value: Option<Expr>,
}

impl VisitMut for PutTemp<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        if let Expr::Assign(a) = e {
            if matches!(&a.left, AssignTarget::Simple(SimpleAssignTarget::Ident(b)) if key(&b.id) == *self.k) {
                if let Some(v) = self.value.take() {
                    *e = v;
                    return;
                }
            }
        }
        e.visit_mut_children_with(self);
    }
}

/// A model's steps as one expression (its value nothing): a temp an assignment of a `let` added
/// to `lets`, a store its local's, a branch a `?:`.
fn steps_expr(steps: Vec<Step>, locals: &[Ident], lets: &mut Vec<Ident>, once: &mut HashSet<Key>) -> Expr {
    let mut parts = Vec::new();
    for s in steps {
        match s {
            Step::Temp(id, x) => {
                once.insert(key(&id));
                lets.push(id.clone());
                parts.push(assign(&id, x));
            }
            Step::Eval(x) => parts.push(x),
            Step::Store(fi, x) => parts.push(assign(&locals[fi], x)),
            Step::Branch(t, a, b) => {
                let a = steps_expr(a, locals, lets, once);
                let b = steps_expr(b, locals, lets, once);
                parts.push(cond(t, a, b));
            }
        }
    }
    seq(parts, void0())
}

struct Dissolver<'r, 'f> {
    reg: &'r Registry,
    g: &'r Global,
    facts: &'f mut Facts,
    stats: &'f mut Stats,
    this: Option<BytePos>,
    method_this: Option<Option<BytePos>>,
    /// The bindings a model's arguments assign: not inert while it runs.
    assigned: HashSet<Key>,
    site: Site,
    class_top: bool,
    /// The bindings whose objects it replaced (for the trial: `Record`).
    gone: Gone,
    /// The model just made two paths of a constructor's `if`.
    ctor_branched: bool,
    /// A pass over a list that may be followed by another: what stays is noted by the last.
    quiet: bool,
    /// The bindings of a switch case's list another case reads.
    shared: HashSet<Key>,
}

impl<'r> Dissolver<'r, '_> {
    fn know(&self) -> Know<'r, '_> {
        Know { reg: self.reg, facts: self.facts, this: self.this }
    }

    fn inert(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(Lit::Regex(_)) => false,
            Expr::Lit(_) | Expr::This(_) => true,
            Expr::Paren(p) => self.inert(&p.expr),
            Expr::Unary(u) => matches!(u.op, UnaryOp::Minus | UnaryOp::Void) && matches!(&*u.arg, Expr::Lit(Lit::Num(_))),
            Expr::Ident(id) => {
                if self.reg.unresolved.contains(&id.ctxt) {
                    return matches!(&*id.sym, "undefined" | "NaN" | "Infinity");
                }
                let k = key(id);
                !self.assigned.contains(&k) && (self.facts.temps.contains(&k) || !self.g.closure_assigned.contains(&k))
            }
            _ => false,
        }
    }

    /// Only literals and chisel's own bindings under operators: evaluating it again gives the same.
    fn stable(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(Lit::Regex(_)) => false,
            Expr::Lit(_) => true,
            Expr::Paren(p) => self.stable(&p.expr),
            Expr::Ident(id) => self.facts.temps.contains(&key(id)),
            Expr::Unary(u) => !matches!(u.op, UnaryOp::Delete) && self.stable(&u.arg),
            Expr::Bin(b) => !matches!(b.op, BinaryOp::In | BinaryOp::InstanceOf) && self.stable(&b.left) && self.stable(&b.right),
            _ => false,
        }
    }

    fn note(&mut self, id: &Ident, v: &Expr) {
        let k = key(id);
        self.facts.temps.insert(k.clone());
        let know = self.know();
        let (inst, num, int, tuple, dense, prim) = (know.inst(v), know.num(v), know.int(v), know.tuple(v), know.dense(v), know.prim(v));
        if dense {
            self.facts.dense.insert(k.clone());
        }
        if prim {
            self.facts.prims.insert(k.clone());
        }
        if let Some(i) = inst {
            self.facts.inst.insert(k.clone(), i);
        }
        if num {
            self.facts.nums.insert(k.clone());
        }
        if int {
            self.facts.ints.insert(k.clone());
        }
        if let Some(n) = tuple {
            self.facts.tuples.insert(k, n);
        }
    }

    fn shape(&self, e: &Expr) -> Option<ObjShape> {
        match unparen(e) {
            Expr::New(n) => match unparen(&n.callee) {
                Expr::Ident(id) => {
                    let c = self.reg.classes.get(&key(id))?;
                    (!c.extends).then(|| ObjShape::Struct(key(id)))
                }
                _ => None,
            },
            Expr::Cond(c) => match (self.shape(&c.cons)?, self.shape(&c.alt)?) {
                (ObjShape::Struct(a), ObjShape::Struct(b)) if a == b => Some(ObjShape::Struct(a)),
                _ => None,
            },
            // What an inlined body with branches leaves (`(l = 1 / l, new C(…))`).
            Expr::Seq(q) => match self.shape(q.exprs.last()?)? {
                ObjShape::Struct(k) => Some(ObjShape::Struct(k)),
                _ => None,
            },
            Expr::Array(a) if !a.elems.is_empty() && a.elems.len() <= 16 && a.elems.iter().all(|e| matches!(e, Some(ExprOrSpread { spread: None, .. }))) => {
                Some(ObjShape::Tuple(a.elems.len()))
            }
            e => self.sealed_slice(e).map(|(_, t)| ObjShape::Tuple(t.elems.len())),
        }
    }

    /// `X.slice()` of a sealed tuple ([`Sealed`]): a copy of its elements.
    fn sealed_slice(&self, e: &Expr) -> Option<(Ident, &'r Sealed)> {
        let Expr::Call(c) = unparen(e) else { return None };
        let Callee::Expr(callee) = &c.callee else { return None };
        let Expr::Member(m) = unparen(callee) else { return None };
        let (Expr::Ident(x), MemberProp::Ident(n)) = (unparen(&m.obj), &m.prop) else { return None };
        if &*n.sym != "slice" || !c.args.is_empty() {
            return None;
        }
        self.g.sealed.get(&key(x)).map(|t| (x.clone(), t))
    }

    fn label(&self, s: &ObjShape) -> String {
        match s {
            ObjShape::Struct(k) => self.reg.classes.get(k).map_or_else(|| k.0.to_string(), |c| c.name.clone()),
            ObjShape::Tuple(_) => "an array literal".into(),
        }
    }

    fn names(&self, s: &ObjShape) -> Vec<String> {
        match s {
            ObjShape::Struct(k) => self.reg.classes[k].fields.iter().map(|f| f.name.to_string()).collect(),
            ObjShape::Tuple(n) => (0..*n).map(|i| i.to_string()).collect(),
        }
    }

    fn step_bind(&mut self, v: Expr, force: bool, steps: &mut Vec<Step>, name: &str) -> Expr {
        let lit = matches!(unparen(&v), Expr::Lit(_));
        if self.inert(&v) && (!force || lit) {
            v
        } else {
            let t = fresh(name);
            self.note(&t, &v);
            steps.push(Step::Temp(t.clone(), v));
            Expr::Ident(t)
        }
    }

    /// The steps that build the object `init` is, a read of a field it stored the local of
    /// `locals` (placeholders where that must not happen: a reassignment, [`Self::reassign`]).
    fn model(&mut self, init: &Expr, shape: &ObjShape, locals: &[Ident]) -> Option<Vec<Step>> {
        match (unparen(init), shape) {
            (Expr::New(n), ObjShape::Struct(k)) => {
                if !matches!(unparen(&n.callee), Expr::Ident(id) if key(id) == *k) {
                    return None;
                }
                let args = n.args.iter().flatten().map(|a| if a.spread.is_some() { None } else { Some((*a.expr).clone()) }).collect::<Option<Vec<_>>>()?;
                let cls = self.reg.classes.get(k)?;
                self.run_ctor(cls, args, locals)
            }
            (Expr::Seq(q), ObjShape::Struct(_)) => {
                let (last, prefix) = q.exprs.split_last()?;
                let mut steps: Vec<Step> = prefix.iter().filter(|x| !self.inert(x)).map(|x| Step::Eval((**x).clone())).collect();
                steps.extend(self.model(last, shape, locals)?);
                Some(steps)
            }
            (Expr::Cond(c), ObjShape::Struct(_)) => {
                let a = self.model(&c.cons, shape, locals)?;
                let b = self.model(&c.alt, shape, locals)?;
                let order = |s: &[Step]| s.iter().map(|x| if let Step::Store(i, _) = x { Some(*i) } else { None }).collect::<Option<Vec<_>>>();
                match (order(&a), order(&b)) {
                    (Some(oa), Some(ob)) if oa == ob => {}
                    // Sides that build it unlike each other: two paths.
                    _ => return Some(vec![Step::Branch((*c.test).clone(), a, b)]),
                }
                let mut steps = Vec::new();
                let test = if self.stable(&c.test) {
                    (*c.test).clone()
                } else {
                    let t = fresh("k");
                    self.note(&t, &c.test);
                    steps.push(Step::Temp(t.clone(), (*c.test).clone()));
                    Expr::Ident(t)
                };
                for (x, y) in a.into_iter().zip(b) {
                    if let (Step::Store(i, va), Step::Store(_, vb)) = (x, y) {
                        steps.push(Step::Store(i, cond(test.clone(), va, vb)));
                    }
                }
                Some(steps)
            }
            (Expr::Array(a), ObjShape::Tuple(n)) if a.elems.len() == *n => {
                a.elems.iter().enumerate().map(|(i, e)| Some(Step::Store(i, (*e.as_ref()?.expr).clone()))).collect()
            }
            (e, ObjShape::Tuple(n)) => {
                let (x, t) = self.sealed_slice(e)?;
                if t.elems.len() != *n {
                    return None;
                }
                // Its elements as they are when it is copied: the literal's where none is written.
                Some(
                    t.elems
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let lit = matches!(v, Expr::Lit(Lit::Num(_)) | Expr::Lit(Lit::Bool(_)) | Expr::Lit(Lit::Null(_)) | Expr::Lit(Lit::Str(_)))
                                || matches!(v, Expr::Unary(u) if u.op == UnaryOp::Minus && matches!(&*u.arg, Expr::Lit(Lit::Num(_))));
                            Step::Store(i, if t.frozen && lit { v.clone() } else { index(Expr::Ident(x.clone()), i as u32) })
                        })
                        .collect(),
                )
            }
            _ => None,
        }
    }

    /// The constructor run on what is known of `args` (see the module comment).
    fn run_ctor(&mut self, cls: &'r Class, args: Vec<Expr>, locals: &[Ident]) -> Option<Vec<Step>> {
        if cls.ctor.is_none() && cls.ctor_why.is_some() {
            return None;
        }
        let (params, stmts): (&[Param], &[Stmt]) = match &cls.ctor {
            Some(b) => (&b.params, &b.stmts),
            None => (&[], &[]),
        };
        let mut targets = Targets::default();
        for a in &args {
            a.visit_with(&mut targets);
        }
        let saved = std::mem::replace(&mut self.assigned, targets.0);
        let out = self.run_ctor_inner(cls, params, stmts, args, locals);
        self.assigned = saved;
        out
    }

    fn run_ctor_inner(&mut self, cls: &'r Class, params: &[Param], stmts: &[Stmt], args: Vec<Expr>, locals: &[Ident]) -> Option<Vec<Step>> {
        let mut steps = Vec::new();
        // The arguments as the caller evaluates them.
        let mut given = Vec::new();
        let mut args = args.into_iter();
        for p in params {
            given.push(match args.next() {
                Some(v) => Some(self.step_bind(v, false, &mut steps, &p.id.0)),
                None => None,
            });
        }
        let arg_temps: HashSet<Key> = steps.iter().filter_map(|s| if let Step::Temp(id, _) = s { Some(key(id)) } else { None }).collect();
        for extra in args {
            if !self.inert(&extra) {
                steps.push(Step::Eval(extra));
            }
        }
        // The fields' initialisers, before the parameters' defaults (a base class's order). A number
        // literal the body stores over (the owned values' `pos$x = 0`; a typed field's `x: f64 = 0`
        // that each branch of the constructor assigns, as `Vec3`'s does) is no store: it has no
        // effect where every path stores the field before reading it, which the walk holds the
        // body to (a read of a field not stored yet, a second store and a path that ends without
        // a store each refuse the model).
        let assigned: HashSet<Atom> = {
            fn collect(stmts: &[Stmt], out: &mut HashSet<Atom>) {
                for s in stmts {
                    match s {
                        Stmt::Expr(es) => {
                            if let Expr::Assign(a) = unparen(&es.expr) {
                                if let (AssignOp::Assign, AssignTarget::Simple(SimpleAssignTarget::Member(m))) = (a.op, &a.left) {
                                    if let (Expr::This(_), MemberProp::Ident(f)) = (unparen(&m.obj), &m.prop) {
                                        out.insert(f.sym.clone());
                                    }
                                }
                            }
                        }
                        Stmt::If(f) => {
                            collect(std::slice::from_ref(&*f.cons), out);
                            if let Some(alt) = &f.alt {
                                collect(std::slice::from_ref(&**alt), out);
                            }
                        }
                        Stmt::Block(b) => collect(&b.stmts, out),
                        _ => {}
                    }
                }
            }
            let mut out = HashSet::new();
            collect(stmts, &mut out);
            out
        };
        let mut stored: Vec<bool> = vec![false; cls.fields.len()];
        for (fi, x) in &cls.field_inits {
            if has_this(x) || stored[*fi] {
                return None;
            }
            if matches!(unparen(x), Expr::Lit(Lit::Num(_))) && assigned.contains(&cls.fields[*fi].name) {
                continue;
            }
            stored[*fi] = true;
            steps.push(Step::Store(*fi, x.clone()));
        }
        // The defaults.
        let mut env: HashMap<Key, Expr> = HashMap::new();
        for (p, v) in params.iter().zip(given) {
            let val = match (v, &p.default) {
                (Some(v), None) => v,
                (Some(v), Some(d)) => match self.know().undef(&v) {
                    Some(false) => v,
                    Some(true) => self.ctor_default(d, &env, &mut steps, &p.id.0)?,
                    None => {
                        let t = if self.inert(&v) { v } else { self.step_bind(v, true, &mut steps, &p.id.0) };
                        let mut x = (**d).clone();
                        if has_this(&x) {
                            return None;
                        }
                        subst(&mut x, &env, &HashMap::new(), None);
                        self.step_bind(cond(bin(t.clone(), BinaryOp::EqEqEq, void0()), x, t), true, &mut steps, &p.id.0)
                    }
                },
                (None, Some(d)) => self.ctor_default(d, &env, &mut steps, &p.id.0)?,
                (None, None) => void0(),
            };
            env.insert(p.id.clone(), val);
        }
        let returned = self.walk(stmts, &mut env, &mut steps, &mut stored, cls, locals, true)?;
        (returned || stored.iter().all(|s| *s)).then(|| self.defer_args(steps, &arg_temps))
    }

    /// An argument's temp read once, as the whole value of a field, stores the argument itself
    /// there when the arguments are stored in the order they are written (`this.x = x; this.y = y`):
    /// each is evaluated where it was, after the ones before it.
    fn defer_args(&self, steps: Vec<Step>, arg_temps: &HashSet<Key>) -> Vec<Step> {
        let mut uses: HashMap<Key, usize> = HashMap::new();
        struct Count<'a>(&'a mut HashMap<Key, usize>);
        impl Visit for Count<'_> {
            fn visit_ident(&mut self, id: &Ident) {
                *self.0.entry(key(id)).or_default() += 1;
            }
        }
        for x in step_values(&steps) {
            x.visit_with(&mut Count(&mut uses));
        }
        let mut out = Vec::with_capacity(steps.len());
        let mut queue: std::collections::VecDeque<(Ident, Expr)> = Default::default();
        for s in steps {
            match s {
                Step::Temp(id, x) if arg_temps.contains(&key(&id)) && uses.get(&key(&id)) == Some(&1) => queue.push_back((id, x)),
                Step::Store(fi, Expr::Ident(t)) if queue.front().is_some_and(|(q, _)| key(q) == key(&t)) => {
                    let (_, x) = queue.pop_front().unwrap();
                    out.push(Step::Store(fi, x));
                }
                Step::Store(fi, v) if self.inert(&v) && !queue.iter().any(|(q, _)| is_ident(&v, &key(q))) => out.push(Step::Store(fi, v)),
                other => {
                    for (id, x) in queue.drain(..) {
                        out.push(Step::Temp(id, x));
                    }
                    out.push(other);
                }
            }
        }
        for (id, x) in queue.drain(..) {
            out.push(Step::Temp(id, x));
        }
        out
    }

    fn ctor_default(&mut self, d: &Expr, env: &HashMap<Key, Expr>, steps: &mut Vec<Step>, name: &str) -> Option<Expr> {
        if has_this(d) {
            return None;
        }
        let mut x = d.clone();
        subst(&mut x, env, &HashMap::new(), None);
        Some(self.step_bind(x, false, steps, name))
    }

    /// A value of the constructor's body at this site: its parameters' values, `this.f` the local
    /// of a field already stored, the helpers folded. `None` where it reads another `this`.
    fn ctor_value(&mut self, x: &Expr, env: &HashMap<Key, Expr>, stored: &[bool], cls: &Class, locals: &[Ident]) -> Option<Expr> {
        struct CtorSubst<'a> {
            env: &'a HashMap<Key, Expr>,
            stored: &'a [bool],
            cls: &'a Class,
            locals: &'a [Ident],
            failed: bool,
        }
        impl VisitMut for CtorSubst<'_> {
            fn visit_mut_expr(&mut self, e: &mut Expr) {
                match e {
                    Expr::Member(m) if matches!(unparen(&m.obj), Expr::This(_)) => match &m.prop {
                        MemberProp::Ident(f) => match self.cls.field(&f.sym) {
                            Some(fi) if self.stored[fi] => *e = Expr::Ident(self.locals[fi].clone()),
                            _ => self.failed = true,
                        },
                        _ => self.failed = true,
                    },
                    Expr::This(_) => self.failed = true,
                    Expr::Ident(id) => {
                        if let Some(v) = self.env.get(&key(id)) {
                            *e = paren(v.clone());
                        }
                    }
                    _ => e.visit_mut_children_with(self),
                }
            }
        }
        let mut x = x.clone();
        let mut s = CtorSubst { env, stored, cls, locals, failed: false };
        x.visit_mut_with(&mut s);
        if s.failed {
            return None;
        }
        let mut folded = 0;
        x.visit_mut_with(&mut Folder { know: self.know(), folded: &mut folded });
        for _ in 0..folded {
            self.stats.folded.push(self.site.clone());
        }
        Some(x)
    }

    /// Runs the constructor's statements; `Some(true)` when the path returned (every field stored
    /// on it, checked there). An `if` the arguments decide takes its branch; another is two paths
    /// ([`Step::Branch`]) that either both go on, having stored the same fields, or, in the body's
    /// own list (`top`), one returns and the statements after the `if` are the other's.
    #[allow(clippy::too_many_arguments)]
    fn walk(&mut self, stmts: &[Stmt], env: &mut HashMap<Key, Expr>, steps: &mut Vec<Step>, stored: &mut Vec<bool>, cls: &'r Class, locals: &[Ident], top: bool) -> Option<bool> {
        for (i, s) in stmts.iter().enumerate() {
            match s {
                Stmt::Empty(_) => {}
                Stmt::Expr(es) => {
                    if let Expr::Assign(a) = unparen(&es.expr) {
                        if let (AssignOp::Assign, AssignTarget::Simple(SimpleAssignTarget::Member(m))) = (a.op, &a.left) {
                            if matches!(unparen(&m.obj), Expr::This(_)) {
                                let MemberProp::Ident(f) = &m.prop else { return None };
                                let fi = cls.field(&f.sym)?;
                                if stored[fi] {
                                    return None;
                                }
                                let v = self.ctor_value(&a.right, env, stored, cls, locals)?;
                                stored[fi] = true;
                                steps.push(Step::Store(fi, v));
                                continue;
                            }
                        }
                    }
                    let mut t = Targets::default();
                    es.expr.visit_with(&mut t);
                    if !t.0.is_empty() {
                        return None;
                    }
                    let v = self.ctor_value(&es.expr, env, stored, cls, locals)?;
                    steps.push(Step::Eval(v));
                }
                Stmt::If(f) => {
                    let t = self.ctor_value(&f.test, env, stored, cls, locals)?;
                    if let Some(taken) = self.know().test(&t) {
                        let branch = if taken { Some(&*f.cons) } else { f.alt.as_deref() };
                        if let Some(b) = branch {
                            if self.walk(std::slice::from_ref(b), env, steps, stored, cls, locals, false)? {
                                return Some(true);
                            }
                        }
                        continue;
                    }
                    if !on("ctor-branch") {
                        return None;
                    }
                    self.ctor_branched = true;
                    let rest = &stmts[i + 1..];
                    let path = |me: &mut Self, s: Option<&Stmt>| -> Option<(Vec<Step>, Vec<bool>, bool)> {
                        let (mut st, mut sd, mut en) = (Vec::new(), stored.clone(), env.clone());
                        let returned = match s {
                            Some(s) => me.walk(std::slice::from_ref(s), &mut en, &mut st, &mut sd, cls, locals, false)?,
                            None => false,
                        };
                        Some((st, sd, returned))
                    };
                    let (mut sa, mut da, ra) = path(self, Some(&f.cons))?;
                    let (mut sb, mut db, rb) = path(self, f.alt.as_deref())?;
                    match (ra, rb) {
                        (false, false) => {
                            if da != db {
                                return None;
                            }
                            *stored = da;
                            steps.push(Step::Branch(t, sa, sb));
                        }
                        (true, true) => {
                            steps.push(Step::Branch(t, sa, sb));
                            return Some(true);
                        }
                        _ if !top => return None,
                        (true, false) => {
                            let mut en = env.clone();
                            if !self.walk(rest, &mut en, &mut sb, &mut db, cls, locals, true)? && !db.iter().all(|s| *s) {
                                return None;
                            }
                            steps.push(Step::Branch(t, sa, sb));
                            return Some(true);
                        }
                        (false, true) => {
                            let mut en = env.clone();
                            if !self.walk(rest, &mut en, &mut sa, &mut da, cls, locals, true)? && !da.iter().all(|s| *s) {
                                return None;
                            }
                            steps.push(Step::Branch(t, sa, sb));
                            return Some(true);
                        }
                    }
                }
                Stmt::Block(b) => {
                    if self.walk(&b.stmts, env, steps, stored, cls, locals, false)? {
                        return Some(true);
                    }
                }
                Stmt::Return(r) if r.arg.is_none() => return stored.iter().all(|s| *s).then_some(true),
                Stmt::Decl(Decl::Var(v)) if v.kind == VarDeclKind::Const => {
                    for d in &v.decls {
                        let Pat::Ident(b) = &d.name else { return None };
                        let x = match &d.init {
                            Some(x) => self.ctor_value(x, env, stored, cls, locals)?,
                            None => void0(),
                        };
                        let t = fresh(&b.id.sym);
                        self.note(&t, &x);
                        steps.push(Step::Temp(t.clone(), x));
                        env.insert(key(&b.id), Expr::Ident(t));
                    }
                }
                _ => return None,
            }
        }
        Some(false)
    }

    /// `v = <init>` of a dissolved `v`: the steps that store the new object's fields in `locals`.
    /// Where a value reads the old fields, every value is computed into a temp first and the
    /// locals are assigned after them all, as the object is made before it is assigned. A field
    /// read the constructor makes of itself is no case of it (placeholders, refused).
    fn reassign(&mut self, init: &Expr, shape: &ObjShape, locals: &[Ident]) -> Option<Vec<Step>> {
        let placeholders: Vec<Ident> = locals.iter().map(|l| fresh(&l.sym)).collect();
        let steps = self.model(init, shape, &placeholders)?;
        let reads = |e: &Expr, ls: &[Ident]| ls.iter().any(|l| refers(e, &key(l)));
        if step_values(&steps).iter().any(|x| reads(x, &placeholders)) {
            return None;
        }
        if !step_values(&steps).iter().any(|x| reads(x, locals)) {
            return Some(steps);
        }
        self.defer_stores(steps, locals)
    }

    /// The steps with every value computed into a temp before the locals are assigned (in each
    /// branch, at its end); `None` where a step follows a branch (it could read a local the branch
    /// assigned).
    fn defer_stores(&mut self, steps: Vec<Step>, locals: &[Ident]) -> Option<Vec<Step>> {
        let mut out = Vec::new();
        let mut stores = Vec::new();
        let n = steps.len();
        for (i, s) in steps.into_iter().enumerate() {
            match s {
                Step::Store(fi, x) => {
                    let t = fresh_like(&format!("{}_new", locals[fi].sym), &key(&locals[fi]));
                    self.note(&t, &x);
                    out.push(Step::Temp(t.clone(), x));
                    stores.push(Step::Store(fi, Expr::Ident(t)));
                }
                Step::Branch(t, a, b) => {
                    if i + 1 != n {
                        return None;
                    }
                    let (a, b) = (self.defer_stores(a, locals)?, self.defer_stores(b, locals)?);
                    out.push(Step::Branch(t, a, b));
                }
                other => out.push(other),
            }
        }
        out.extend(stores);
        Some(out)
    }

    /// `new C(fields…)` where that call stores exactly the fields, or the array of them.
    fn materialize(&mut self, shape: &ObjShape, locals: &[Ident]) -> Option<Expr> {
        match shape {
            ObjShape::Tuple(_) => Some(Expr::Array(ArrayLit {
                span: DUMMY_SP,
                elems: locals.iter().map(|l| Some(ExprOrSpread { spread: None, expr: Box::new(Expr::Ident(l.clone())) })).collect(),
            })),
            ObjShape::Struct(k) => {
                let cls = self.reg.classes.get(k)?;
                let n = cls.ctor.as_ref().map_or(0, |b| b.params.len());
                if n < locals.len() {
                    return None;
                }
                let args: Vec<Expr> = locals.iter().map(|l| Expr::Ident(l.clone())).collect();
                let steps = self.run_ctor(cls, args.clone(), locals)?;
                let mut seen = vec![false; locals.len()];
                for s in &steps {
                    match s {
                        Step::Store(fi, Expr::Ident(id)) if key(id) == key(&locals[*fi]) => seen[*fi] = true,
                        _ => return None,
                    }
                }
                seen.iter().all(|s| *s).then(|| new_expr(k, args))
            }
        }
    }

    fn stayed(&mut self, label: &str, why: &str) {
        if !self.quiet {
            self.stats.stayed.push((self.site.clone(), format!("{label}: {why}")));
        }
    }

    fn stayed_at(&mut self, label: &str, why: &str, e: &Expr) {
        if !self.quiet {
            sites_log(&format!("STAYED {label}: {why}: {}", show(e)));
        }
        self.stayed(label, why);
    }

    fn list(&mut self, stmts: &mut Vec<Stmt>) {
        // Split the declarations of several objects, so each is one candidate.
        let mut i = 0;
        while i < stmts.len() {
            if let Stmt::Decl(Decl::Var(v)) = &stmts[i] {
                if v.decls.len() > 1 && v.kind != VarDeclKind::Var && v.decls.iter().any(|d| d.init.as_deref().is_some_and(|x| self.shape(x).is_some())) {
                    let Stmt::Decl(Decl::Var(v)) = stmts.remove(i) else { unreachable!() };
                    let n = v.decls.len();
                    for (j, d) in v.decls.into_iter().enumerate() {
                        stmts.insert(i + j, Stmt::Decl(Decl::Var(Box::new(VarDecl { span: v.span, ctxt: v.ctxt, kind: v.kind, declare: false, decls: vec![d] }))));
                    }
                    i += n;
                    continue;
                }
            }
            i += 1;
        }
        // Until nothing more dissolves (an object passed to a constructor that dissolved after it
        // is a field read now), then once more to note why the others stay.
        self.quiet = true;
        loop {
            let mut changed = false;
            let mut i = 0;
            while i < stmts.len() {
                match self.try_dissolve(stmts, i) {
                    Some(()) => changed = true,
                    None => i += 1,
                }
            }
            if !changed || !on("retry") {
                break;
            }
        }
        self.quiet = false;
        let mut i = 0;
        while i < stmts.len() {
            if self.try_dissolve(stmts, i).is_none() {
                i += 1;
            }
        }
        // The objects chisel's expression temps hold (a receiver or an argument of a body inlined
        // as an expression): until none dissolves more (an object built from another's fields).
        if on("expr-temps") {
            loop {
                let mut changed = false;
                for i in 0..stmts.len() {
                    while self.try_dissolve_temp(stmts, i).is_some() {
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
        }
    }

    /// An object one of chisel's `let`s holds, assigned once in a comma expression of the next
    /// statement that uses it (`(r = new Ray(…), r.x * k)`), read only for its fields after: its
    /// fields are `let`s, assigned there as its constructor stores them, the reads theirs. The
    /// same values in the same order; nothing between the store and the reads can reach an object
    /// no one else holds.
    fn try_dissolve_temp(&mut self, stmts: &mut Vec<Stmt>, i: usize) -> Option<()> {
        let Stmt::Decl(Decl::Var(v)) = &stmts[i] else { return None };
        if v.kind != VarDeclKind::Let {
            return None;
        }
        for (di, d) in v.decls.iter().enumerate() {
            let (Pat::Ident(b), None) = (&d.name, &d.init) else { continue };
            let k = key(&b.id);
            if !self.facts.expr_temps.contains(&k) || self.gone.keys.contains(&k) {
                continue;
            }
            let users: Vec<usize> = (i + 1..stmts.len()).filter(|j| refers(&stmts[*j], &k)).collect();
            let [j] = users[..] else { continue };
            let mut scan = TempScan { k: &k, init: None, fields: Vec::new(), ok: true, depth: 0, open: false };
            stmts[j].visit_with(&mut scan);
            let (true, Some(init)) = (scan.ok, scan.init.clone()) else { continue };
            let Some(shape @ ObjShape::Struct(_)) = self.shape(&init) else { continue };
            let ObjShape::Struct(ck) = &shape else { unreachable!() };
            let fields: Vec<Field> = self.reg.classes[ck].fields.clone();
            if scan.fields.iter().any(|f| !fields.iter().any(|x| x.name == *f)) || fields.iter().any(|f| f.int) {
                continue;
            }
            let class = self.reg.any_class.get(ck).copied();
            let locals: Vec<Ident> = fields.iter().map(|f| field_local(&format!("{}_{}", b.id.sym, f.name), class.filter(|_| f.contract && !f.int))).collect();
            self.ctor_branched = false;
            let Some(steps) = self.model(&init, &shape, &locals) else { continue };
            if self.ctor_branched && step_values(&steps).iter().map(|x| size(*x)).sum::<usize>() > PATHS {
                continue;
            }
            for (f, l) in fields.iter().zip(&locals) {
                self.facts.temps.insert(key(l));
                self.facts.expr_temps.insert(key(l));
                if f.num {
                    self.facts.nums.insert(key(l));
                }
            }
            // The steps as one expression, its temps `let`s of the declaration too.
            let mut lets = locals.clone();
            let value = steps_expr(steps, &locals, &mut lets, &mut self.facts.expr_temps);
            let keys: HashSet<Key> = [k.clone()].into_iter().collect();
            let mut put = PutTemp { k: &k, value: Some(value) };
            stmts[j].visit_mut_with(&mut put);
            stmts[j].visit_mut_with(&mut FieldSub { keys: &keys, shape: &shape, reg: self.reg, locals: &locals });
            let Stmt::Decl(Decl::Var(v)) = &mut stmts[i] else { unreachable!() };
            let at = v.decls.remove(di);
            let _ = at;
            for (n, id) in lets.into_iter().enumerate() {
                v.decls.insert(di + n, VarDeclarator { span: DUMMY_SP, name: Pat::Ident(BindingIdent { id, type_ann: None }), init: None, definite: false });
            }
            self.gone.keys.insert(k.clone());
            self.gone.parts.insert(k, locals.iter().map(key).collect());
            self.stats.dissolved.push((self.site.clone(), self.label(&shape)));
            return Some(());
        }
        None
    }

    fn try_dissolve(&mut self, stmts: &mut Vec<Stmt>, i: usize) -> Option<()> {
        let (b, kind, init) = {
            let Stmt::Decl(Decl::Var(v)) = &stmts[i] else { return None };
            if v.decls.len() != 1 || v.kind == VarDeclKind::Var {
                return None;
            }
            let d = &v.decls[0];
            let Pat::Ident(b) = &d.name else { return None };
            (b.clone(), v.kind, (**d.init.as_ref()?).clone())
        };
        let k = key(&b.id);
        let shape = self.shape(&init)?;
        let label = self.label(&shape);
        if self.shared.contains(&k) {
            self.stayed_at(&label, "read by another case of its switch", &init);
            return None;
        }
        let fields: Vec<Field> = match &shape {
            ObjShape::Struct(c) => self.reg.classes[c].fields.clone(),
            ObjShape::Tuple(n) => (0..*n).map(|i| Field { name: Atom::from(i.to_string()), num: false, int: false, contract: false }).collect(),
        };
        let class = match &shape {
            ObjShape::Struct(c) => self.reg.any_class.get(c).copied(),
            ObjShape::Tuple(_) => None,
        };
        let locals: Vec<Ident> = fields.iter().map(|f| field_local(&format!("{}_{}", b.id.sym, f.name), class.filter(|_| f.contract && !f.int))).collect();
        for (f, l) in fields.iter().zip(&locals) {
            self.facts.temps.insert(key(l));
            if f.num {
                self.facts.nums.insert(key(l));
            }
            if f.int {
                self.facts.ints.insert(key(l));
            }
        }
        let mut assigned = Targets::default();
        for s in &stmts[i + 1..] {
            s.visit_with(&mut assigned);
        }
        let once = std::mem::take(&mut self.facts.once);
        let mut uses = Uses::new(&k, &shape, self.reg, &assigned.0, &once);
        let mut p = None;
        // The uses before the statement it escapes in (what dissolving it there gains).
        let mut gain = 0;
        for (j, s) in stmts.iter().enumerate().skip(i + 1) {
            let before = uses.reads + uses.writes.len() + uses.reassigns.len();
            s.visit_with(&mut uses);
            if uses.escape.is_some() {
                p = Some(j);
                gain = before;
                break;
            }
        }
        let Uses { keys, escape, writes, reassigns, aliases, .. } = uses;
        self.facts.once = once;
        // A function declaration of the block that reads it (or another name of it) may run
        // before anything of it, or after.
        if stmts.iter().any(|s| matches!(s, Stmt::Decl(Decl::Fn(f)) if keys.iter().any(|k| refers(f, k)))) {
            self.stayed_at(&label, "read by a function declaration of its block", &init);
            return None;
        }
        // A `let` of chisel's that held it is read no more where it escapes.
        if let Some(p) = p {
            if aliases.iter().any(|a| a.once && stmts[p..].iter().any(|s| refers(s, &key(&a.id)))) {
                self.stayed_at(&label, "another name of it is used where it escapes", &init);
                return None;
            }
        }
        self.ctor_branched = false;
        let model = self.model(&init, &shape, &locals);
        let branched = self.ctor_branched;
        let Some(steps) = model else {
            self.stayed_at(&label, "its constructor is not modelled at this site", &init);
            return None;
        };
        // Two paths of a constructor are code the call did not have: a small constructor's only.
        if branched && step_values(&steps).iter().map(|x| size(*x)).sum::<usize>() > PATHS {
            self.stayed_at(&label, "its constructor takes two paths here, too big to write out", &init);
            return None;
        }
        // An i32 field keeps a value the engine would not change (`x | 0`).
        let int_ok = |know: &Know, fi: usize, v: &Expr| !fields[fi].int || know.int(v);
        {
            let know = self.know();
            let stores_ok = step_stores(&steps).iter().all(|(fi, v)| int_ok(&know, *fi, v));
            let writes_ok = writes.iter().all(|(fi, op, v)| !fields[*fi].int || (*op == Some(AssignOp::Assign) && v.as_ref().is_some_and(|v| know.int(v))));
            if !stores_ok || !writes_ok {
                drop(know);
                self.stayed_at(&label, "an i32 field gets a value not proved an int32", &init);
                return None;
            }
        }
        for r in &reassigns {
            let mut r = r.clone();
            r.visit_mut_with(&mut FieldSub { keys: &keys, shape: &shape, reg: self.reg, locals: &locals });
            let ok = match self.reassign(&r, &shape, &locals) {
                Some(st) => {
                    let know = self.know();
                    step_stores(&st).iter().all(|(fi, v)| int_ok(&know, *fi, v))
                }
                None => false,
            };
            if !ok {
                self.stayed_at(&label, "reassigned with a value not modelled", &init);
                return None;
            }
        }
        let mat = match p {
            Some(p) => {
                // Built at once where nothing but other names of it comes first: no gain (and
                // the declaration it leaves would be the same candidate again).
                if p == i + 1 || gain == 0 {
                    let why = escape.unwrap_or("used as a value");
                    self.stayed_at(&label, why, &init);
                    return None;
                }
                match self.materialize(&shape, &locals) {
                    Some(m) => Some(m),
                    None => {
                        self.stayed_at(&label, "no call of its constructor rebuilds it where it escapes", &init);
                        return None;
                    }
                }
            }
            None => None,
        };
        // Commit.
        let end = p.unwrap_or(stmts.len());
        let reassigned = !reassigns.is_empty();
        let written: HashSet<usize> = writes.iter().map(|(fi, _, _)| *fi).collect();
        let mut decl = Vec::new();
        if has_branch(&steps) {
            // The fields are assigned on each path: `let`s first.
            decl.push(lets_stmt(locals.clone()));
            decl.extend(step_stmts(steps, &locals));
        } else {
            for s in steps {
                match s {
                    Step::Temp(id, x) => decl.push(var_stmt(VarDeclKind::Const, BindingIdent { id, type_ann: None }, Some(x))),
                    Step::Eval(x) => decl.push(expr_stmt(x)),
                    Step::Store(fi, x) => {
                        if matches!(shape, ObjShape::Tuple(_)) && !reassigned && !written.contains(&fi) && self.know().num(&x) {
                            self.facts.nums.insert(key(&locals[fi]));
                        }
                        let k = if reassigned || written.contains(&fi) { VarDeclKind::Let } else { VarDeclKind::Const };
                        decl.push(var_stmt(k, BindingIdent { id: locals[fi].clone(), type_ann: None }, Some(x)));
                    }
                    Step::Branch(..) => unreachable!(),
                }
            }
        }
        let mut mid: Vec<Stmt> = stmts.drain(i + 1..end).collect();
        let alias_keys: HashSet<Key> = aliases.iter().map(|a| key(&a.id)).collect();
        {
            let mut rw = Rewrite { d: self, key: &k, keys: &keys, aliases: &alias_keys, shape: &shape, locals: &locals };
            rw.visit_mut_stmts(&mut mid);
        }
        let tail: Vec<Stmt> = stmts.drain(i + 1..).collect();
        stmts.truncate(i);
        stmts.extend(decl);
        stmts.extend(mid);
        self.gone.keys.extend(keys.iter().cloned());
        self.gone.parts.insert(k.clone(), locals.iter().map(key).collect());
        if branched {
            self.gone.branchy.extend(keys.iter().cloned());
        }
        if let Some(m) = mat {
            let name = b.id.clone();
            stmts.push(var_stmt(kind, b, Some(m)));
            // Its other names of the list, the same object again.
            for a in aliases.iter() {
                if let Some(k) = a.top {
                    stmts.push(var_stmt(k, BindingIdent { id: a.id.clone(), type_ann: None }, Some(Expr::Ident(name.clone()))));
                }
            }
            self.stats.materialized.push((self.site.clone(), label));
        } else {
            self.stats.dissolved.push((self.site.clone(), label));
        }
        stmts.extend(tail);
        Some(())
    }
}

impl Dissolver<'_, '_> {
    /// A value whose evaluation runs no code and throws nothing: literals, numbers, chisel's own
    /// locals, a field of an instance built here, operators on those.
    fn pure_value(&self, e: &Expr) -> bool {
        let know = self.know();
        match e {
            Expr::Lit(Lit::Regex(_)) => false,
            Expr::Lit(_) => true,
            Expr::Paren(p) => self.pure_value(&p.expr),
            Expr::Ident(id) => {
                let k = key(id);
                self.facts.nums.contains(&k) || self.facts.temps.contains(&k) || self.reg.is_global(id, "NaN") || self.reg.is_global(id, "Infinity") || self.reg.is_global(id, "undefined")
            }
            Expr::Unary(u) => match u.op {
                UnaryOp::Minus | UnaryOp::Plus | UnaryOp::Tilde => know.prim(&u.arg) && self.pure_value(&u.arg),
                UnaryOp::Bang | UnaryOp::TypeOf | UnaryOp::Void => self.pure_value(&u.arg),
                UnaryOp::Delete => false,
            },
            Expr::Bin(b) => match b.op {
                BinaryOp::In | BinaryOp::InstanceOf => false,
                BinaryOp::EqEqEq | BinaryOp::NotEqEq | BinaryOp::LogicalAnd | BinaryOp::LogicalOr | BinaryOp::NullishCoalescing => self.pure_value(&b.left) && self.pure_value(&b.right),
                _ => know.prim(&b.left) && know.prim(&b.right) && self.pure_value(&b.left) && self.pure_value(&b.right),
            },
            Expr::Cond(c) => self.pure_value(&c.test) && self.pure_value(&c.cons) && self.pure_value(&c.alt),
            // An element of an array declared `f64[]` held in a temp (TypeScript's word that it is
            // an array): a number or undefined.
            Expr::Member(m) if matches!(m.prop, MemberProp::Computed(_)) => {
                matches!(unparen(&m.obj), Expr::Ident(id) if self.facts.temps.contains(&key(id))) && know.dense(&m.obj) && matches!(&m.prop, MemberProp::Computed(c) if matches!(unparen(&c.expr), Expr::Lit(Lit::Num(_))))
            }
            Expr::Member(m) => matches!(&m.prop, MemberProp::Ident(_)) && matches!(unparen(&m.obj), Expr::Ident(_)) && know.inst(&m.obj).is_some_and(|i| i.fresh),
            _ => false,
        }
    }

    /// `new C(…).f`, the object read once for a field: the field's value, where the other fields'
    /// values run no code (`(…, new C(…)).f` keeps what comes before, `(t ? new C(…) : new
    /// C(…)).f` is `t ? … : …`).
    fn field_of_new(&mut self, e: &Expr) -> Option<Expr> {
        let Expr::Member(m) = e else { return None };
        let (v, label) = self.field_value(&m.obj, &m.prop)?;
        self.stats.dissolved.push((self.site.clone(), format!("{label} (read once for a field)")));
        Some(v)
    }

    fn field_value(&mut self, obj: &Expr, prop: &MemberProp) -> Option<(Expr, String)> {
        match unparen(obj) {
            Expr::Seq(q) => {
                let (last, prefix) = q.exprs.split_last()?;
                let (v, label) = self.field_value(last, prop)?;
                Some((seq(prefix.iter().map(|x| (**x).clone()).collect(), v), label))
            }
            Expr::Cond(c) => {
                let (a, label) = self.field_value(&c.cons, prop)?;
                let (b, _) = self.field_value(&c.alt, prop)?;
                Some((cond((*c.test).clone(), a, b), label))
            }
            obj => {
                let shape = self.shape(obj)?;
                let fi = field_index(&shape, self.reg, prop)?;
                let locals: Vec<Ident> = self.names(&shape).iter().map(|n| fresh(n)).collect();
                let steps = self.model(obj, &shape, &locals)?;
                let mut value = None;
                for st in steps {
                    let Step::Store(i, v) = st else { return None };
                    if locals.iter().any(|l| refers(&v, &key(l))) {
                        return None;
                    }
                    if i == fi {
                        value = Some(v);
                    } else if !self.pure_value(&v) {
                        return None;
                    }
                }
                Some((value?, self.label(&shape)))
            }
        }
    }
}

impl VisitMut for Dissolver<'_, '_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        if let Some(x) = self.field_of_new(e) {
            *e = x;
        }
    }

    fn visit_mut_stmts(&mut self, stmts: &mut Vec<Stmt>) {
        for s in stmts.iter_mut() {
            s.visit_mut_with(self);
        }
        self.list(stmts);
    }

    fn visit_mut_module_items(&mut self, items: &mut Vec<ModuleItem>) {
        for (i, it) in items.iter_mut().enumerate() {
            self.site = Site { module: self.site.module, item: i, member: None };
            self.class_top = matches!(item_decl(it), Some(Decl::Class(_)));
            it.visit_mut_children_with(self);
        }
    }

    fn visit_mut_switch_stmt(&mut self, sw: &mut SwitchStmt) {
        sw.discriminant.visit_mut_with(self);
        for c in &mut sw.cases {
            c.test.visit_mut_with(self);
            for s in c.cons.iter_mut() {
                s.visit_mut_with(self);
            }
        }
        // Each case's statements are a list of their own, but its declarations are the switch
        // block's: one another case reads stays.
        let seen: Vec<HashSet<Key>> = (0..sw.cases.len())
            .map(|i| {
                let mut declared = HashSet::new();
                for s in &sw.cases[i].cons {
                    if let Stmt::Decl(Decl::Var(v)) = s {
                        for d in &v.decls {
                            d.name.visit_with(&mut PatIds(&mut declared));
                        }
                    }
                }
                declared.into_iter().filter(|k| sw.cases.iter().enumerate().any(|(j, c)| j != i && c.cons.iter().any(|s| refers(s, k)))).collect()
            })
            .collect();
        for (c, seen) in sw.cases.iter_mut().zip(seen) {
            let saved = std::mem::replace(&mut self.shared, seen);
            self.list(&mut c.cons);
            self.shared = saved;
        }
    }

    fn visit_mut_function(&mut self, f: &mut Function) {
        let this = self.method_this.take().unwrap_or(None);
        let saved = std::mem::replace(&mut self.this, this);
        f.visit_mut_children_with(self);
        self.this = saved;
    }

    fn visit_mut_class(&mut self, c: &mut swc_core::ecma::ast::Class) {
        let pos = c.span.lo;
        let saved = self.this;
        let top = std::mem::replace(&mut self.class_top, false);
        for m in &mut c.body {
            if top {
                self.site.member = member_site(m);
            }
            match m {
                ClassMember::Constructor(k) => {
                    self.this = Some(pos);
                    k.visit_mut_children_with(self);
                }
                ClassMember::Method(mm) => {
                    self.method_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_mut_with(self);
                }
                ClassMember::PrivateMethod(mm) => {
                    self.method_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_mut_with(self);
                }
                other => {
                    self.this = None;
                    other.visit_mut_children_with(self);
                }
            }
            self.this = saved;
        }
        if top {
            self.site.member = None;
        }
        c.super_class.visit_mut_with(self);
    }
}

/// A binding that is the candidate's object under another name: `const e = d` (or a `let` nothing
/// assigns again), or a `let` of chisel's that holds an inlined body's `const` assigned once in a
/// comma expression (`(a = d, a[0])`).
struct Alias {
    id: Ident,
    /// Declared by a statement of the candidate's own list: declared again after the object
    /// where it is built.
    top: Option<VarDeclKind>,
    once: bool,
}

/// The uses of a candidate in the statements after it, up to its first escape.
struct Uses<'a> {
    /// The candidate's binding and its aliases.
    keys: HashSet<Key>,
    main: Key,
    shape: &'a ObjShape,
    reg: &'a Registry,
    /// The bindings assigned after the candidate (a `let` that is one is no alias).
    assigned: &'a HashSet<Key>,
    once: &'a HashSet<Key>,
    depth: usize,
    /// Statements entered: 0 at the candidate's own list.
    nest: usize,
    kinds: Vec<VarDeclKind>,
    /// Visiting a declaration that is a statement of the candidate's own list.
    top_decl: bool,
    /// Visiting a declaration that is a statement (not a loop's head).
    decl_stmt: bool,
    reason: &'static str,
    escape: Option<&'static str>,
    reads: usize,
    /// Field, operator (`None`: `++` / `--`), value.
    writes: Vec<(usize, Option<AssignOp>, Option<Expr>)>,
    reassigns: Vec<Expr>,
    aliases: Vec<Alias>,
}

impl<'a> Uses<'a> {
    fn new(key: &Key, shape: &'a ObjShape, reg: &'a Registry, assigned: &'a HashSet<Key>, once: &'a HashSet<Key>) -> Uses<'a> {
        Uses {
            keys: [key.clone()].into_iter().collect(),
            main: key.clone(),
            shape,
            reg,
            assigned,
            once,
            depth: 0,
            nest: 0,
            kinds: Vec::new(),
            top_decl: false,
            decl_stmt: false,
            reason: "used as a value",
            escape: None,
            reads: 0,
            writes: Vec::new(),
            reassigns: Vec::new(),
            aliases: Vec::new(),
        }
    }

    fn is_b(&self, e: &Expr) -> bool {
        matches!(unparen(e), Expr::Ident(id) if self.keys.contains(&key(id)))
    }

    fn field_of(&self, p: &MemberProp) -> Option<usize> {
        field_index(self.shape, self.reg, p)
    }

    fn with<F: FnOnce(&mut Self)>(&mut self, reason: &'static str, f: F) {
        let saved = std::mem::replace(&mut self.reason, reason);
        f(self);
        self.reason = saved;
    }

    /// `a = d`, `a` a `let` of chisel's assigned once: an alias.
    fn once_alias(&mut self, e: &Expr) -> bool {
        let Expr::Assign(a) = unparen(e) else { return false };
        let AssignTarget::Simple(SimpleAssignTarget::Ident(b)) = &a.left else { return false };
        if a.op != AssignOp::Assign || self.depth > 0 || !self.once.contains(&key(&b.id)) || !self.is_b(&a.right) || !on("alias") {
            return false;
        }
        self.keys.insert(key(&b.id));
        self.aliases.push(Alias { id: b.id.clone(), top: None, once: true });
        true
    }
}

fn field_index(shape: &ObjShape, reg: &Registry, p: &MemberProp) -> Option<usize> {
    match (shape, p) {
        (ObjShape::Struct(k), MemberProp::Ident(f)) => reg.classes.get(k)?.field(&f.sym),
        (ObjShape::Tuple(n), MemberProp::Computed(c)) => match unparen(&c.expr) {
            Expr::Lit(Lit::Num(x)) if x.value >= 0.0 && x.value.fract() == 0.0 && (x.value as usize) < *n => Some(x.value as usize),
            _ => None,
        },
        _ => None,
    }
}

impl Visit for Uses<'_> {
    fn visit_function(&mut self, f: &Function) {
        self.depth += 1;
        f.visit_children_with(self);
        self.depth -= 1;
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        self.depth += 1;
        a.visit_children_with(self);
        self.depth -= 1;
    }
    fn visit_class(&mut self, c: &swc_core::ecma::ast::Class) {
        self.depth += 1;
        c.visit_children_with(self);
        self.depth -= 1;
    }
    fn visit_stmt(&mut self, s: &Stmt) {
        if self.escape.is_some() {
            return;
        }
        if self.depth == 0 {
            if let Stmt::Expr(es) = s {
                match unparen(&es.expr) {
                    Expr::Assign(a) if a.op == AssignOp::Assign && matches!(&a.left, AssignTarget::Simple(SimpleAssignTarget::Ident(b)) if key(&b.id) == self.main) => {
                        // Another object in it while a name still holds the old one: not one object.
                        if !self.aliases.is_empty() {
                            self.escape = Some("reassigned while another name holds it");
                            return;
                        }
                        self.reassigns.push((*a.right).clone());
                        a.right.visit_with(self);
                        return;
                    }
                    e if self.is_b(e) => return,
                    e if self.once_alias(e) => return,
                    _ => {}
                }
            }
        }
        let saved = std::mem::replace(&mut self.top_decl, self.nest == 0 && matches!(s, Stmt::Decl(_)));
        let saved_decl = std::mem::replace(&mut self.decl_stmt, matches!(s, Stmt::Decl(_)));
        self.nest += 1;
        match s {
            Stmt::Return(r) => self.with("returned", |u| r.visit_children_with(u)),
            Stmt::Throw(t) => self.with("thrown", |u| t.visit_children_with(u)),
            _ => self.with("used as a value", |u| s.visit_children_with(u)),
        }
        self.nest -= 1;
        self.top_decl = saved;
        self.decl_stmt = saved_decl;
    }
    fn visit_var_decl(&mut self, v: &VarDecl) {
        self.kinds.push(v.kind);
        v.visit_children_with(self);
        self.kinds.pop();
    }
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        if self.depth == 0 && self.escape.is_none() {
            if let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) {
                let kind = self.kinds.last().copied();
                let fixed = match kind {
                    Some(VarDeclKind::Const) => true,
                    Some(VarDeclKind::Let) => !self.assigned.contains(&key(&b.id)),
                    _ => false,
                };
                if fixed && self.decl_stmt && self.is_b(init) && on("alias") {
                    self.keys.insert(key(&b.id));
                    self.aliases.push(Alias { id: b.id.clone(), top: self.top_decl.then(|| kind.unwrap()), once: false });
                    return;
                }
            }
        }
        self.with("aliased", |u| d.visit_children_with(u));
    }
    fn visit_expr(&mut self, e: &Expr) {
        if self.escape.is_some() {
            return;
        }
        match e {
            Expr::Ident(id) if self.keys.contains(&key(id)) => {
                self.escape = Some(if self.depth > 0 { "captured by a closure" } else { self.reason });
            }
            Expr::Seq(q) => {
                let n = q.exprs.len();
                for (i, x) in q.exprs.iter().enumerate() {
                    if i + 1 < n && self.once_alias(x) {
                        continue;
                    }
                    x.visit_with(self);
                }
            }
            Expr::Member(m) if self.is_b(&m.obj) => {
                if self.depth > 0 {
                    self.escape = Some("captured by a closure");
                    return;
                }
                match self.field_of(&m.prop) {
                    Some(_) => self.reads += 1,
                    None => {
                        self.escape = Some(if matches!(m.prop, MemberProp::Ident(_)) { "a member that is no field (a method not inlined)" } else { "a computed member" });
                        return;
                    }
                }
                if let MemberProp::Computed(c) = &m.prop {
                    c.expr.visit_with(self);
                }
            }
            Expr::Assign(a) => match &a.left {
                AssignTarget::Simple(SimpleAssignTarget::Member(m)) if self.is_b(&m.obj) => {
                    if self.depth > 0 {
                        self.escape = Some("captured by a closure");
                        return;
                    }
                    match self.field_of(&m.prop) {
                        Some(fi) => self.writes.push((fi, Some(a.op), Some((*a.right).clone()))),
                        None => {
                            self.escape = Some("an element or a member written");
                            return;
                        }
                    }
                    a.right.visit_with(self);
                }
                AssignTarget::Simple(SimpleAssignTarget::Ident(b)) if self.keys.contains(&key(&b.id)) => {
                    self.escape = Some("reassigned inside an expression");
                }
                _ => self.with("stored into a field, an element or a variable", |u| a.visit_children_with(u)),
            },
            Expr::Update(up) => match unparen(&up.arg) {
                Expr::Member(m) if self.is_b(&m.obj) => {
                    if self.depth > 0 {
                        self.escape = Some("captured by a closure");
                        return;
                    }
                    match self.field_of(&m.prop) {
                        Some(fi) => self.writes.push((fi, None, None)),
                        None => self.escape = Some("an element or a member written"),
                    }
                }
                _ => up.visit_children_with(self),
            },
            Expr::Call(c) => {
                self.with("passed to a call that is not inlined", |u| c.args.visit_with(u));
                self.with("used as a value", |u| c.callee.visit_with(u));
            }
            Expr::New(n) => self.with("passed to a constructor", |u| n.visit_children_with(u)),
            Expr::Unary(u) if u.op == UnaryOp::Delete && matches!(unparen(&u.arg), Expr::Member(m) if self.is_b(&m.obj)) => {
                self.escape = Some("a member deleted");
            }
            Expr::Array(_) | Expr::Object(_) => self.with("stored into an array or an object literal", |u| e.visit_children_with(u)),
            Expr::Bin(_) | Expr::Unary(_) | Expr::Tpl(_) => self.with("an operation on the object itself", |u| e.visit_children_with(u)),
            _ => e.visit_children_with(self),
        }
    }
    fn visit_prop(&mut self, p: &Prop) {
        if let Prop::Shorthand(id) = p {
            if self.keys.contains(&key(id)) {
                self.escape = Some("stored into an array or an object literal");
                return;
            }
        }
        p.visit_children_with(self);
    }
    // A field or an element written by a destructuring pattern.
    fn visit_pat(&mut self, p: &Pat) {
        if self.escape.is_some() {
            return;
        }
        if let Pat::Expr(e) = p {
            if matches!(unparen(e), Expr::Member(m) if self.is_b(&m.obj)) {
                self.escape = Some("written by a destructuring pattern");
                return;
            }
        }
        p.visit_children_with(self);
    }
}

/// A dissolved object's members as its locals, under any of its names.
struct FieldSub<'a> {
    keys: &'a HashSet<Key>,
    shape: &'a ObjShape,
    reg: &'a Registry,
    locals: &'a [Ident],
}

impl FieldSub<'_> {
    fn is_b(&self, e: &Expr) -> bool {
        matches!(unparen(e), Expr::Ident(id) if self.keys.contains(&key(id)))
    }
}

impl VisitMut for FieldSub<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        if let Expr::Member(m) = e {
            if self.is_b(&m.obj) {
                if let Some(fi) = field_index(self.shape, self.reg, &m.prop) {
                    let mut id = self.locals[fi].clone();
                    id.span = m.span;
                    *e = Expr::Ident(id);
                }
            }
        }
    }
    fn visit_mut_simple_assign_target(&mut self, t: &mut SimpleAssignTarget) {
        t.visit_mut_children_with(self);
        if let SimpleAssignTarget::Member(m) = t {
            if self.is_b(&m.obj) {
                if let Some(fi) = field_index(self.shape, self.reg, &m.prop) {
                    *t = SimpleAssignTarget::Ident(BindingIdent { id: self.locals[fi].clone(), type_ann: None });
                }
            }
        }
    }
}

/// The statements between a dissolved object's declaration and its escape, made its locals'
/// (its aliases' declarations and assignments gone).
struct Rewrite<'a, 'r, 'f> {
    d: &'a mut Dissolver<'r, 'f>,
    key: &'a Key,
    keys: &'a HashSet<Key>,
    aliases: &'a HashSet<Key>,
    shape: &'a ObjShape,
    locals: &'a [Ident],
}

impl Rewrite<'_, '_, '_> {
    fn sub(&self) -> FieldSub<'_> {
        FieldSub { keys: self.keys, shape: self.shape, reg: self.d.reg, locals: self.locals }
    }

    /// `a = d` of an alias.
    fn alias_assign(&self, e: &Expr) -> bool {
        matches!(unparen(e), Expr::Assign(a) if a.op == AssignOp::Assign
            && matches!(&a.left, AssignTarget::Simple(SimpleAssignTarget::Ident(b)) if self.aliases.contains(&key(&b.id)))
            && matches!(unparen(&a.right), Expr::Ident(id) if self.keys.contains(&key(id))))
    }
}

impl VisitMut for Rewrite<'_, '_, '_> {
    fn visit_mut_stmts(&mut self, stmts: &mut Vec<Stmt>) {
        let mut out = Vec::with_capacity(stmts.len());
        for mut s in stmts.drain(..) {
            if let Stmt::Expr(es) = &mut s {
                if matches!(unparen(&es.expr), Expr::Ident(id) if self.keys.contains(&key(id))) || self.alias_assign(&es.expr) {
                    continue;
                }
                if let Expr::Assign(a) = unparen_mut(&mut es.expr) {
                    if a.op == AssignOp::Assign && matches!(&a.left, AssignTarget::Simple(SimpleAssignTarget::Ident(b)) if key(&b.id) == *self.key) {
                        let mut r = (*a.right).clone();
                        r.visit_mut_with(&mut self.sub());
                        let steps = self.d.reassign(&r, self.shape, self.locals).expect("a reassignment modelled before");
                        out.extend(step_stmts(steps, self.locals));
                        continue;
                    }
                }
            }
            if let Stmt::Decl(Decl::Var(v)) = &mut s {
                let keys = self.keys;
                let aliases = self.aliases;
                v.decls.retain(|d| !matches!((&d.name, d.init.as_deref().map(unparen)), (Pat::Ident(b), Some(Expr::Ident(id))) if aliases.contains(&key(&b.id)) && keys.contains(&key(id))));
                if v.decls.is_empty() {
                    continue;
                }
            }
            s.visit_mut_with(self);
            out.push(s);
        }
        *stmts = out;
    }
    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        // A loop or a branch whose body is one statement: its own list.
        match s {
            Stmt::Block(b) => self.visit_mut_stmts(&mut b.stmts),
            _ => s.visit_mut_children_with(self),
        }
    }
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        if let Expr::Seq(q) = e {
            let n = q.exprs.len();
            let mut i = 0;
            q.exprs.retain(|x| {
                i += 1;
                i == n || !self.alias_assign(x)
            });
            if q.exprs.len() == 1 {
                *e = *q.exprs.pop().unwrap();
            }
        }
        e.visit_mut_with(&mut self.sub());
    }
    fn visit_mut_simple_assign_target(&mut self, t: &mut SimpleAssignTarget) {
        t.visit_mut_with(&mut self.sub());
    }
}

/// A line of the sites' log (`CHISEL_INLINE_SITES`).
fn sites_log(line: &str) {
    if let Some(p) = std::env::var_os("CHISEL_INLINE_SITES") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = std::io::Write::write_all(&mut f, format!("{line}
").as_bytes());
        }
    }
}

/// An expression's code, for the sites' log.
fn show(e: &Expr) -> String {
    use swc_core::common::sync::Lrc;
    use swc_core::ecma::codegen::text_writer::JsWriter;
    use swc_core::ecma::codegen::{Config, Emitter};
    let cm: Lrc<swc_core::common::SourceMap> = Default::default();
    let module = Module { span: DUMMY_SP, body: vec![ModuleItem::Stmt(expr_stmt(e.clone()))], shebang: None };
    let mut buf = Vec::new();
    {
        let writer = JsWriter::new(cm.clone(), "
", &mut buf, None);
        let mut em = Emitter { cfg: Config::default().with_minify(true), cm, comments: None, wr: writer };
        let _ = em.emit_module(&module);
    }
    let s = String::from_utf8_lossy(&buf).to_string();
    if s.len() > 300 { format!("{}…", &s[..s.char_indices().nth(300).map_or(s.len(), |(i, _)| i)]) } else { s }
}

// ---- what is left ------------------------------------------------------------------------------

/// The `new C(...)` of struct classes left in a module, by where each stands.
struct Census<'a> {
    classes: &'a HashMap<Key, String>,
    place: &'static str,
    out: BTreeMap<String, usize>,
}

impl Census<'_> {
    fn with<F: FnOnce(&mut Self)>(&mut self, place: &'static str, f: F) {
        let saved = std::mem::replace(&mut self.place, place);
        f(self);
        self.place = saved;
    }
}

impl Visit for Census<'_> {
    fn visit_expr(&mut self, e: &Expr) {
        match e {
            Expr::New(n) => {
                if let Expr::Ident(id) = unparen(&n.callee) {
                    if let Some(c) = self.classes.get(&key(id)) {
                        *self.out.entry(format!("{c}: {}", self.place)).or_default() += 1;
                    }
                }
                self.with("an argument", |c| n.visit_children_with(c));
            }
            Expr::Call(c) => self.with("an argument", |s| c.visit_children_with(s)),
            Expr::Assign(a) => self.with("stored into a field, an element or a variable", |s| a.visit_children_with(s)),
            Expr::Array(_) | Expr::Object(_) => self.with("an element of a literal", |s| e.visit_children_with(s)),
            Expr::Cond(c) => {
                c.test.visit_with(self);
                c.cons.visit_with(self);
                c.alt.visit_with(self);
            }
            Expr::Paren(_) | Expr::Seq(_) => e.visit_children_with(self),
            _ => self.with("an operand", |s| e.visit_children_with(s)),
        }
    }
    fn visit_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Return(_) => self.with("returned", |c| s.visit_children_with(c)),
            Stmt::Throw(_) => self.with("thrown", |c| s.visit_children_with(c)),
            _ => self.with("a statement's value", |c| s.visit_children_with(c)),
        }
    }
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        self.with("bound to a variable", |c| d.visit_children_with(c));
    }
    fn visit_class_prop(&mut self, p: &ClassProp) {
        self.with("a class field's value", |c| p.visit_children_with(c));
    }
}

/// The `new C(...)` of the struct classes `classes` names in `items` (the linked bundle's, before
/// its names are made unique), by where each stands.
pub fn census(items: &[ModuleItem], classes: &HashMap<Key, String>) -> BTreeMap<String, usize> {
    let mut c = Census { classes, place: "a statement's value", out: BTreeMap::new() };
    for it in items {
        it.visit_with(&mut c);
    }
    c.out
}

/// The bindings left in a module that hold an instance of a typed class the engine is handed:
/// where each one's name starts, and the class.
struct Preds<'a> {
    reg: &'a Registry,
    facts: &'a Facts,
    typed: &'a HashMap<BytePos, Vec<(String, Option<NumType>)>>,
    out: Vec<(BytePos, BytePos)>,
}

impl Visit for Preds<'_> {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        let lo = b.id.span.lo;
        if lo.is_dummy() {
            return;
        }
        if let Some(i) = self.facts.inst.get(&key(&b.id)) {
            if self.typed.contains_key(&i.class) && self.reg.class_at(i.class).is_some() {
                self.out.push((lo, i.class));
            }
        }
    }
}

/// Runs the pass over every module of `graph` (after the linker's identities are unified, before
/// tree-shaking). The bindings left holding an instance of a typed class the engine is handed
/// become its class hints (`Hint::Class`).
pub fn run(graph: &mut ModuleGraph) -> Stats {
    let t0 = std::time::Instant::now();
    let g = Global::scan(graph);
    let mut program = Program::scan(graph);
    let t1 = std::time::Instant::now();
    let known = known(graph, &mut program);
    let t2 = std::time::Instant::now();
    let reg = Registry::build(graph, &g, known, program);
    let t3 = std::time::Instant::now();
    let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f64() * 1000.0;
    let mut stats = Stats { classes: reg.classes.iter().map(|(k, c)| (k.clone(), c.name.clone())).collect(), ..Default::default() };
    stats.timing = vec![("the program read", ms(t0, t1)), ("the inference", ms(t1, t2)), ("the registry", ms(t2, t3))];
    // Nothing to do without a typed class, a function or a method a call could be replaced by.
    if reg.classes.is_empty() && (reg.fn_bodies.is_empty() || !on("fn-any")) && reg.this_methods.is_empty() {
        return stats;
    }
    let mut preds = Vec::new();
    let ModuleGraph { modules, types, .. } = graph;
    for (mid, m) in modules.iter_mut().enumerate() {
        let top = m.top_level_ctxt;
        let site = Site { module: mid, item: 0, member: None };
        // The trial, on a copy: every site past SMALL inlined; the ones an object dissolved at
        // are the useful ones.
        let mut copy = m.module.clone();
        let mut trial = Stats::default();
        let (records, gone, _) = pass(&reg, &g, &mut copy, types, &mut trial, None, site.clone(), top);
        // The sites an object dissolved at, with how many (a site met twice, in a body inlined
        // at two places, counts the objects of both).
        let mut useful: HashMap<SiteKey, Trial> = HashMap::new();
        for r in records {
            let t = useful.entry(r.key).or_default();
            t.removed += gone.count(&r.bindings) + r.field_read;
            t.expanded = t.expanded.max(r.expanded);
        }
        let module = &mut m.module;
        let facts = pass(&reg, &g, module, types, &mut stats, Some(&useful), site, top).2;
        let mut p = Preds { reg: &reg, facts: &facts, typed: &types.typed, out: Vec::new() };
        module.visit_with(&mut p);
        preds.extend(p.out);
    }
    for (at, c) in preds {
        types.hints.entry(at).or_insert(crate::types::Hint::Class(c));
    }
    stats.timing.push(("the pass", ms(t3, std::time::Instant::now())));
    stats
}

/// What chisel's inference proves of the program's receivers ([`Known`]): its walk and its
/// fixpoint (`infer::receivers`) over the modules as this pass gets them, on the identities the
/// linker unified (no resolver: each binding is one already), for the typed classes' instances
/// only, and only where a typed class's member could be the one a site reaches; and what it says
/// of the objects and the keys of the program's writes of names it does not spell, which narrows
/// them ([`Program::refine`]). The inference that types the table for the engine runs again on
/// the linked tree after this pass (`lib.rs`), which this pass changes. `CHISEL_INLINE_OFF=infer`
/// (or `CHISEL_TYPES_INFER=off`) leaves it out.
fn known(graph: &ModuleGraph, program: &mut Program) -> Known {
    let Some(typing) = graph.typing.as_ref().filter(|_| on("infer") && !graph.types.typed.is_empty()) else { return Known::default() };
    let typed: HashSet<BytePos> = graph.types.typed.keys().copied().collect();
    // The names of the typed classes' members: a receiver of another name is none of theirs.
    let mut names: HashSet<Atom> = HashSet::new();
    for m in &graph.modules {
        for item in &m.module.body {
            let Some(Decl::Class(c)) = item_decl(item) else { continue };
            if !typed.contains(&c.class.span.lo) {
                continue;
            }
            for member in &c.class.body {
                if let ClassMember::Method(mm) = member {
                    if let PropName::Ident(n) = &mm.key {
                        names.insert(n.sym.clone());
                    }
                }
            }
        }
    }
    let modules: Vec<&Module> = graph.modules.iter().map(|m| &m.module).collect();
    let unresolved: HashSet<SyntaxContext> = graph.modules.iter().map(|m| m.unresolved_ctxt).collect();
    let probes = if on("writes-by-type") { program.probes() } else { HashSet::new() };
    let r = crate::infer::receivers(&modules, unresolved, typing, &typed, &names, &probes);
    if !probes.is_empty() {
        let classes: HashMap<BytePos, Key> = graph
            .modules
            .iter()
            .flat_map(|m| m.module.body.iter())
            .filter_map(|item| match item_decl(item) {
                Some(Decl::Class(c)) => Some((c.class.span.lo, key(&c.ident))),
                _ => None,
            })
            .collect();
        program.refine(&r.probes, &classes);
        program.log(" after the inference");
    }
    Known { bindings: r.bindings, elements: r.elements, exprs: r.exprs }
}

/// The struct classes an instance of which `new C(f0, f1, …)` builds again from its fields alone:
/// the constructor, run on its fields as its arguments (numbers), stores exactly each one in its
/// field (what the scalar replacement checks before it builds an escaping object from its locals). By class,
/// its name and its fields in the order the constructor takes them. `comptime.rs` writes a struct
/// instance a build computed so.
pub fn rebuildable(graph: &ModuleGraph) -> HashMap<Key, (String, Vec<Atom>)> {
    let g = Global::scan(graph);
    // (No member of a class is inlined here: the proof is not needed.)
    let reg = Registry::build(graph, &g, Known::default(), Program::default());
    let (mut facts, mut stats) = (Facts::default(), Stats::default());
    let mut dis = Dissolver {
        reg: &reg,
        g: &g,
        facts: &mut facts,
        stats: &mut stats,
        this: None,
        method_this: None,
        assigned: HashSet::new(),
        site: Site { module: 0, item: 0, member: None },
        class_top: false,
        gone: Gone::default(),
        ctor_branched: false,
        quiet: true,
        shared: HashSet::new(),
    };
    let mut out = HashMap::new();
    for (k, cls) in &reg.classes {
        if cls.extends {
            continue;
        }
        // Each argument a number (a struct's field is one): no default of the constructor's runs.
        let locals: Vec<Ident> = cls.fields.iter().map(|f| fresh(&f.name)).collect();
        for l in &locals {
            dis.facts.nums.insert(key(l));
        }
        if dis.materialize(&ObjShape::Struct(k.clone()), &locals).is_some() {
            out.insert(k.clone(), (cls.name.clone(), cls.fields.iter().map(|f| f.name.clone()).collect()));
        }
    }
    out
}

/// The inliner and the scalar replacement over one module, the trial's (`useful` is `None`) or the
/// final one: the trial's records, the bindings whose objects dissolved, what is known of the
/// module's bindings.
#[allow(clippy::too_many_arguments)]
fn pass(reg: &Registry, g: &Global, module: &mut Module, types: &Types, stats: &mut Stats, useful: Option<&HashMap<SiteKey, Trial>>, site: Site, top: SyntaxContext) -> (Vec<Record>, Gone, Facts) {
    let mut facts = Facts::of(module, reg, types);
    module.visit_mut_with(&mut BlockIfy);
    let records = {
        let mut inl = Inliner {
            reg,
            g,
            facts: &mut facts,
            stats,
            this: None,
            method_this: None,
            list: List::None,
            pending: Vec::new(),
            lets: Vec::new(),
            stack: Vec::new(),
            assigned_here: Vec::new(),
            useful,
            path: Vec::new(),
            records: Vec::new(),
            produced: None,
            site: site.clone(),
            class_top: false,
            top,
            counter: 0,
            stable: Vec::new(),
            dead: false,
            recv_of: Vec::new(),
            field_of: None,
            mutable: HashSet::new(),
        };
        module.visit_mut_with(&mut inl);
        inl.records
    };
    let gone = {
        let mut dis = Dissolver { reg, g, facts: &mut facts, stats, this: None, method_this: None, assigned: HashSet::new(), site, class_top: false, gone: Gone::default(), ctor_branched: false, quiet: false, shared: HashSet::new() };
        module.visit_mut_with(&mut dis);
        dis.gone
    };
    (records, gone, facts)
}
