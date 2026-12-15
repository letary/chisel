//! Owned values: a field declared with a struct class's type is a value its object owns.
//!
//! The rule, for the author: a field of any class whose declared type is a struct class (`class
//! Ship { pos: Vec3 }`; a struct class implements the SDK's `Struct`, the vocabulary's
//! `types.struct`) holds a value, not a reference. Reading the field gives a copy, a write through
//! the owner changes the owner, an assignment copies the components in:
//!
//! ```text
//! const p = ship.pos      // a copy
//! ship.pos.x += 10        // the ship's
//! ship.pos = p            // p's components copied in
//! ship.pos.add(v)         // the ship's numbers read, no object kept
//! ```
//!
//! What stays a reference: a field declared optional, nullable, a union, an array (dense or not),
//! with the SDK's `Shared<T>` (`types.shared`, `T` to TypeScript), or with a name that starts with
//! `_` (a backing field: the hosts read such fields by name); a binding; an element; a plain
//! object. A struct class is a *value type* when every field of it is a number (`f64` / `i32`) or
//! an owned value of another value type, and it has no private member (`Mat4`, whose field is an
//! `f64[]`, is none: a `Mat4` field stays a reference). A field with no annotation is owned when
//! its initialiser is `new V(…)` of a value type `V`. The rule is the author's word `implements
//! Struct` (`Types::structs`): a typed class whose fields alone say so (`Types::typed`, an
//! ordinary class with `x: f64 = 0`) is no value type, and a field declared with it is a reference.
//!
//! The pass changes the program into another ordinary program, the same on every engine:
//!
//! - **Flat fields.** An owned field `pos` of `Vec3` is the owner's own fields `pos$x`, `pos$y`,
//!   `pos$z`, in the field's place among the others (a nested value flattens recursively:
//!   `seg.ray.origin.x` is `seg.ray$origin$x`). The minifier keeps property names. The class gets
//!   an accessor pair `pos` (the getter makes a copy, `new Vec3(this.pos$x, …)`; the setter copies
//!   in from what the type accepts, the struct's own instance field by field, anything else
//!   through `new V(v)` where the struct's constructor takes a value like itself, else field by
//!   field by name), and a `toJSON` (where neither the class nor a base declares one) that gives
//!   `JSON.stringify` the nested shape it gave before. The accessors and `toJSON` are kept live
//!   whenever their class is (a computed read, a host or another bundle may name them).
//! - **Construction.** `pos = new Vec3(1, 2, 3)` stores the three numbers; any other initialiser is
//!   copied in; a field with no initialiser that the constructor does not assign at its top level
//!   is the struct's `new V()` where every parameter of its constructor has a default (`Quat`'s is
//!   the identity), else an error of the build that asks for an initialiser.
//! - **Known owner.** Where the owner's class is known (`this` in its methods, `new`, a declared
//!   binding, field, element or result, a local initialised with one), `ship.pos.x` and every
//!   write of it (`=`, `op=`, `++`, a destructuring target) are the flat field; `ship.pos` read is
//!   `new Vec3(ship.pos$x, …)` where `ship` is read without effect, a pure method on the path runs
//!   on that copy (the struct inliner dissolves it), a method that writes its `this` (`set`,
//!   `copy`: read from the struct's source) runs on a copy that is stored back; `ship.pos = v` as
//!   a statement stores the components.
//! - **Unknown owner.** Elsewhere a component's read or write by a name a class that ships owns is
//!   `"pos$x" in o ? o.pos$x op= v : o.pos.x op= v`: the owner's flat field (a native owner's
//!   accessor) when the object has it, else exactly what the source says, each branch in the
//!   source's order; a destructuring target, or a value that makes a function, goes through
//!   chisel's helpers (`__chisel_vref`, `__chisel_vw`, emitted where used). So a plain record
//!   `{ pos: { x } }` behaves as written.
//! - **Native owners.** A class whose values live in the native engine lists its vector
//!   properties in `static _comps` (the vocabulary's `compWrite.list`, read then stripped) and
//!   answers a component through its hooks (`_writeComp(prop, axis, v)`, `_readComp(prop, axis)`):
//!   it gets accessors `position$x` … that call them, so both paths above reach it the same way.
//!   An owner that declares the whole-value method of a property itself (`position$xyz(x, y, z)`:
//!   the property, `$`, its components run together) has that called with the numbers, where the
//!   hook would be called with the property's name first: a body of one property, short enough
//!   for an engine to write into its caller. Either call stands at the place of the property the
//!   source wrote, and its function is named the site's target (`Types::targets`).
//!
//!   An owner with a whole-value hook too (`_writeVec(prop, x, y, z)`, `compWrite.whole`) has a
//!   whole value written as a literal, as a statement, passed to it as its numbers:
//!   `o.position = [a, b, c]` (or `{ x: a, y: b, z: c }`, or `new V(a, b, c)` of a value type whose
//!   arguments are all numbers by their form or declared types) is `o._writeVec("position", a, b,
//!   c)` where the owner is known, `"position$xyz" in o ? o.position$xyz(a, b, c) : o.position =
//!   [a, b, c]` by name (the owner's method of that name calls the hook). The components are
//!   evaluated in the source's order (an object literal's in another order only where each is
//!   quiet); a write whose value is used, any other operator, a spread, a hole or another count of
//!   components is as written.
//!
//! The only change of behaviour against the source is the rule itself: a read of an owned field is
//! a copy. `CHISEL_VALUES_REPORT=<file>` lists every site where that changes what the code does
//! (a copy mutated through another name, compared by identity, stored, passed to a function that
//! writes its parameter, …), and `CHISEL_VALUES_LOG` what the pass rewrote.

use std::collections::{BTreeMap, HashMap, HashSet};

use swc_core::atoms::{Atom, Wtf8Atom};
use swc_core::common::util::take::Take;
use swc_core::common::{BytePos, Mark, Span, Spanned, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::graph::ModuleGraph;
use crate::structs::{Declared, Ty, Typing};
use crate::types::NumType;
use crate::vocab::CompWrite;
use swc_core::common::sync::Lrc;
use swc_core::common::SourceMap;

type Key = (Atom, SyntaxContext);

fn key(id: &Ident) -> Key {
    (id.sym.clone(), id.ctxt)
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        _ => e,
    }
}

// ---- AST constructors ----------------------------------------------------------------------------

fn ident(sym: &str, ctxt: SyntaxContext) -> Ident {
    Ident::new(Atom::from(sym), DUMMY_SP, ctxt)
}

fn fresh(name: &str) -> Ident {
    Ident::new(Atom::from(name), DUMMY_SP, SyntaxContext::empty().apply_mark(Mark::new()))
}

fn str_lit(s: &str) -> Expr {
    Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: Wtf8Atom::from(s), raw: None }))
}

fn num(v: f64) -> Expr {
    Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: v, raw: None }))
}

fn paren(e: Expr) -> Box<Expr> {
    match e {
        Expr::Ident(_) | Expr::This(_) | Expr::Member(_) | Expr::Call(_) | Expr::Lit(_) | Expr::Paren(_) | Expr::New(_) => Box::new(e),
        e => Box::new(Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(e) })),
    }
}

fn member(obj: Expr, name: &str, span: Span) -> Expr {
    Expr::Member(MemberExpr { span, obj: paren(obj), prop: MemberProp::Ident(IdentName::new(Atom::from(name), DUMMY_SP)) })
}

fn call(callee: Expr, args: Vec<Expr>, span: Span) -> Expr {
    Expr::Call(CallExpr {
        span,
        ctxt: SyntaxContext::empty(),
        callee: Callee::Expr(paren(callee)),
        args: args.into_iter().map(|e| ExprOrSpread { spread: None, expr: Box::new(e) }).collect(),
        type_args: None,
    })
}

fn new_expr(callee: Expr, args: Vec<Expr>) -> Expr {
    Expr::New(NewExpr {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        callee: paren(callee),
        args: Some(args.into_iter().map(|e| ExprOrSpread { spread: None, expr: Box::new(e) }).collect()),
        type_args: None,
    })
}

fn assign_to(target: SimpleAssignTarget, op: AssignOp, value: Expr) -> Expr {
    Expr::Assign(AssignExpr { span: DUMMY_SP, op, left: AssignTarget::Simple(target), right: Box::new(value) })
}

fn set_ident(id: &Ident, value: Expr) -> Expr {
    assign_to(SimpleAssignTarget::Ident(BindingIdent { id: id.clone(), type_ann: None }), AssignOp::Assign, value)
}

fn set_member(obj: Expr, name: &str, value: Expr) -> Expr {
    let Expr::Member(m) = member(obj, name, DUMMY_SP) else { unreachable!() };
    assign_to(SimpleAssignTarget::Member(m), AssignOp::Assign, value)
}

fn bin(left: Expr, op: BinaryOp, right: Expr) -> Expr {
    Expr::Bin(BinExpr { span: DUMMY_SP, op, left: paren(left), right: paren(right) })
}

fn seq(parts: Vec<Expr>) -> Expr {
    if parts.len() == 1 {
        return parts.into_iter().next().unwrap();
    }
    Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(Expr::Seq(SeqExpr { span: DUMMY_SP, exprs: parts.into_iter().map(Box::new).collect() })) })
}

fn expr_stmt(e: Expr) -> Stmt {
    Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(e) })
}

fn var_decl(kind: VarDeclKind, decls: Vec<(Ident, Option<Expr>)>) -> Stmt {
    Stmt::Decl(Decl::Var(Box::new(VarDecl {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        kind,
        declare: false,
        decls: decls
            .into_iter()
            .map(|(id, init)| VarDeclarator { span: DUMMY_SP, name: Pat::Ident(BindingIdent { id, type_ann: None }), init: init.map(Box::new), definite: false })
            .collect(),
    })))
}

fn class_prop(name: &str, value: Option<Expr>, span: Span) -> ClassMember {
    ClassMember::ClassProp(ClassProp { span, key: PropName::Ident(IdentName::new(Atom::from(name), DUMMY_SP)), value: value.map(Box::new), ..Default::default() })
}

fn flat(prefix: &str, suffix: &str) -> String {
    format!("{prefix}${suffix}")
}

/// The components' names run together: the suffix of a native owner's whole-value method
/// (`position$xyz`).
fn joined(comps: &[Atom]) -> String {
    comps.iter().map(|c| c.as_str()).collect()
}

// ---- what the modules say ------------------------------------------------------------------------

/// A class of the bundle (a declaration or an expression, at any depth), by where its node starts.
#[derive(Default, Clone, Debug)]
struct ClassAst {
    module: usize,
    /// Its binding: a declaration's name.
    key: Option<Key>,
    name: String,
    /// `extends X` with `X` an identifier.
    base: Option<Key>,
    /// Instance members by name (fields, methods, accessors).
    members: HashSet<Atom>,
    /// Its instance fields in order, with the class an initialiser `new X(…)` builds.
    props: Vec<(Atom, Option<Key>)>,
    methods: HashMap<Atom, BytePos>,
    getters: HashMap<Atom, BytePos>,
    statics: HashMap<Atom, BytePos>,
    has_ctor: bool,
    /// The constructor's parameters (an identifier and whether it has a default), `None` for a
    /// pattern.
    ctor_params: Vec<Option<(Key, bool)>>,
    /// Each parameter's default where it is a number literal.
    ctor_defaults: Vec<Option<f64>>,
    /// The fields the constructor assigns at its top level (`this.f = …`).
    ctor_assigns: HashSet<Atom>,
    /// The constructor's body when it is only `this.f = e` statements.
    ctor_stores: Option<Vec<(Atom, Expr)>>,
    has_private: bool,
    has_tojson: bool,
    hook: bool,
    read_hook: bool,
    /// It declares the whole-value hook (`compWrite.whole`).
    whole_hook: bool,
    /// `static _comps = ["…"]` (the native owners' list), when well formed.
    comps: Option<Vec<Atom>>,
    /// The instance methods that write their `this` (`set`, `copy`) and the `this.<chain>.m()`
    /// calls of the others, for the fixpoint.
    writes: HashSet<Atom>,
    this_calls: HashMap<Atom, Vec<Vec<Atom>>>,
}

struct Scan<'a> {
    module: usize,
    vocab: &'a CompWrite,
    out: &'a mut HashMap<BytePos, ClassAst>,
    by_key: &'a mut HashMap<Key, BytePos>,
}

impl Scan<'_> {
    fn class(&mut self, c: &Class, id: Option<&Ident>) {
        let mut a = ClassAst { module: self.module, key: id.map(key), name: id.map(|i| i.sym.to_string()).unwrap_or_default(), ..Default::default() };
        if let Some(sc) = &c.super_class {
            if let Expr::Ident(b) = unparen(sc) {
                a.base = Some(key(b));
            }
        }
        for m in &c.body {
            match m {
                ClassMember::ClassProp(p) if !p.is_static => {
                    if let PropName::Ident(n) = &p.key {
                        a.members.insert(n.sym.clone());
                        let built = p.value.as_deref().and_then(|v| match unparen(v) {
                            Expr::New(n) => match unparen(&n.callee) {
                                Expr::Ident(c) => Some(key(c)),
                                _ => None,
                            },
                            _ => None,
                        });
                        a.props.push((n.sym.clone(), built));
                    }
                }
                ClassMember::ClassProp(p) => {
                    if let (PropName::Ident(n), Some(v)) = (&p.key, &p.value) {
                        if n.sym == self.vocab.list.as_str() {
                            a.comps = comps_of(v);
                        }
                    }
                }
                ClassMember::Method(mm) => {
                    let PropName::Ident(n) = &mm.key else {
                        if !mm.is_static {
                            if let PropName::Str(s) = &mm.key {
                                if let Some(v) = s.value.as_str() {
                                    a.members.insert(Atom::from(v));
                                }
                            }
                        }
                        continue;
                    };
                    let pos = mm.function.span.lo;
                    if mm.is_static {
                        a.statics.insert(n.sym.clone(), pos);
                        continue;
                    }
                    a.members.insert(n.sym.clone());
                    match mm.kind {
                        MethodKind::Method => {
                            a.methods.insert(n.sym.clone(), pos);
                            if n.sym == "toJSON" {
                                a.has_tojson = true;
                            }
                            if n.sym == self.vocab.hook.as_str() {
                                a.hook = true;
                            }
                            if n.sym == self.vocab.read.as_str() && !self.vocab.read.is_empty() {
                                a.read_hook = true;
                            }
                            if n.sym == self.vocab.whole.as_str() && !self.vocab.whole.is_empty() {
                                a.whole_hook = true;
                            }
                            let mut w = ThisUse::default();
                            if let Some(b) = &mm.function.body {
                                b.visit_with(&mut w);
                            }
                            if w.writes {
                                a.writes.insert(n.sym.clone());
                            }
                            a.this_calls.insert(n.sym.clone(), w.calls);
                        }
                        MethodKind::Getter => {
                            a.getters.insert(n.sym.clone(), pos);
                        }
                        MethodKind::Setter => {}
                    }
                }
                ClassMember::Constructor(k) => {
                    a.has_ctor = true;
                    a.ctor_params = k
                        .params
                        .iter()
                        .map(|p| match p {
                            ParamOrTsParamProp::Param(p) => match &p.pat {
                                Pat::Ident(b) => Some((key(&b.id), false)),
                                Pat::Assign(asg) => match &*asg.left {
                                    Pat::Ident(b) => Some((key(&b.id), true)),
                                    _ => None,
                                },
                                _ => None,
                            },
                            _ => None,
                        })
                        .collect();
                    a.ctor_defaults = k
                        .params
                        .iter()
                        .map(|p| match p {
                            ParamOrTsParamProp::Param(Param { pat: Pat::Assign(asg), .. }) => num_lit(&asg.right),
                            _ => None,
                        })
                        .collect();
                    let stmts: &[Stmt] = k.body.as_ref().map_or(&[], |b| &b.stmts);
                    let mut stores = Some(Vec::new());
                    for s in stmts {
                        let store = match s {
                            Stmt::Expr(es) => match unparen(&es.expr) {
                                Expr::Assign(asg) if asg.op == AssignOp::Assign => match &asg.left {
                                    AssignTarget::Simple(SimpleAssignTarget::Member(m)) => match (unparen(&m.obj), &m.prop) {
                                        (Expr::This(_), MemberProp::Ident(f)) => Some((f.sym.clone(), (*asg.right).clone())),
                                        _ => None,
                                    },
                                    _ => None,
                                },
                                _ => None,
                            },
                            _ => None,
                        };
                        match store {
                            Some((f, e)) => {
                                a.ctor_assigns.insert(f.clone());
                                if let Some(v) = &mut stores {
                                    v.push((f, e));
                                }
                            }
                            None => stores = None,
                        }
                    }
                    a.ctor_stores = stores;
                }
                ClassMember::PrivateProp(_) | ClassMember::PrivateMethod(_) => a.has_private = true,
                _ => {}
            }
        }
        if let Some(k) = &a.key {
            self.by_key.insert(k.clone(), c.span.lo);
        }
        self.out.insert(c.span.lo, a);
    }
}

/// A number literal (`1`, `-0.5`).
fn num_lit(e: &Expr) -> Option<f64> {
    match unparen(e) {
        Expr::Lit(Lit::Num(n)) => Some(n.value),
        Expr::Unary(u) if u.op == UnaryOp::Minus => match unparen(&u.arg) {
            Expr::Lit(Lit::Num(n)) => Some(-n.value),
            _ => None,
        },
        _ => None,
    }
}

fn comps_of(v: &Expr) -> Option<Vec<Atom>> {
    let Expr::Array(arr) = unparen(v) else { return None };
    let mut names = Vec::new();
    for el in &arr.elems {
        let Some(ExprOrSpread { spread: None, expr }) = el else { return None };
        let Expr::Lit(Lit::Str(s)) = &**expr else { return None };
        names.push(Atom::from(s.value.as_str()?));
    }
    Some(names)
}

impl Visit for Scan<'_> {
    fn visit_class_decl(&mut self, d: &ClassDecl) {
        self.class(&d.class, Some(&d.ident));
        d.class.visit_children_with(self);
    }
    fn visit_class_expr(&mut self, e: &ClassExpr) {
        self.class(&e.class, e.ident.as_ref());
        e.class.visit_children_with(self);
    }
    /// `const X = class { … }`: the class is `X`'s.
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        if let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) {
            if let Expr::Class(c) = unparen(init) {
                if c.ident.is_none() {
                    self.class(&c.class, Some(&b.id));
                    c.class.visit_children_with(self);
                    return;
                }
            }
        }
        d.visit_children_with(self);
    }
}

/// How a method uses its `this`: whether it writes it (a field written, deleted, `this` handed on
/// or kept), and the `this.<chain>.m(…)` calls it makes (the chain: the fields on the way).
#[derive(Default)]
struct ThisUse {
    writes: bool,
    calls: Vec<Vec<Atom>>,
}

/// The fields of a member chain rooted at `this` (`this.a.b` → `[a, b]`).
fn this_chain(e: &Expr) -> Option<Vec<Atom>> {
    match unparen(e) {
        Expr::This(_) => Some(Vec::new()),
        Expr::Member(m) => {
            let MemberProp::Ident(n) = &m.prop else { return None };
            let mut c = this_chain(&m.obj)?;
            c.push(n.sym.clone());
            Some(c)
        }
        _ => None,
    }
}

fn target_rooted_at_this(t: &Expr) -> bool {
    match unparen(t) {
        Expr::This(_) => true,
        Expr::Member(m) => target_rooted_at_this(&m.obj),
        _ => false,
    }
}

struct PatThis(bool);
impl Visit for PatThis {
    fn visit_expr(&mut self, e: &Expr) {
        if let Expr::Member(m) = e {
            if target_rooted_at_this(&m.obj) {
                self.0 = true;
            }
        }
    }
}

impl Visit for ThisUse {
    fn visit_function(&mut self, _: &Function) {}
    fn visit_class(&mut self, _: &Class) {}
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) if target_rooted_at_this(&m.obj) => self.writes = true,
            AssignTarget::Pat(p) => {
                let mut t = PatThis(false);
                p.visit_with(&mut t);
                self.writes |= t.0;
            }
            _ => {}
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Member(m) = unparen(&u.arg) {
            if target_rooted_at_this(&m.obj) {
                self.writes = true;
            }
        }
        u.visit_children_with(self);
    }
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete {
            if let Expr::Member(m) = unparen(&u.arg) {
                if target_rooted_at_this(&m.obj) {
                    self.writes = true;
                }
            }
        }
        u.visit_children_with(self);
    }
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if let Expr::Member(m) = unparen(callee) {
                if let (Some(chain), MemberProp::Ident(n)) = (this_chain(&m.obj), &m.prop) {
                    let mut call = chain;
                    call.push(n.sym.clone());
                    self.calls.push(call);
                    for a in &c.args {
                        a.visit_with(self);
                    }
                    return;
                }
            }
        }
        c.visit_children_with(self);
    }
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        // `this.x` read: no write. Its object visited only past `this`.
        if !matches!(unparen(&m.obj), Expr::This(_)) {
            m.obj.visit_with(self);
        }
        if let MemberProp::Computed(c) = &m.prop {
            c.visit_with(self);
        }
    }
    fn visit_return_stmt(&mut self, r: &ReturnStmt) {
        if let Some(a) = &r.arg {
            if matches!(unparen(a), Expr::This(_)) {
                return;
            }
            a.visit_with(self);
        }
    }
    /// Any other `this`: handed on, kept, compared: taken as a write.
    fn visit_this_expr(&mut self, _: &ThisExpr) {
        self.writes = true;
    }
}

// ---- the model -----------------------------------------------------------------------------------

/// A field of a value type.
#[derive(Clone, Debug)]
enum VKind {
    Num(NumType),
    Owned(BytePos),
}

/// A number of a value type's flattened layout: its name in an instance (`x`, `origin$x`), the
/// fields on the way (`[origin, x]`), its kind.
#[derive(Clone, Debug)]
struct Leaf {
    suffix: String,
    path: Vec<Atom>,
    num: NumType,
}

/// How an instance of a value type is made from its numbers.
#[derive(Clone, Debug)]
enum Make {
    /// `new V(…)` with its numbers in the constructor's order (indices into the leaves).
    Rebuild(Vec<usize>),
    /// `new V(…)` with each field in order: a number, or an instance of its own value type.
    Canonical,
    /// `__chisel_make_V(…)`: `Object.create(V.prototype)` and the numbers stored.
    Create,
}

#[derive(Clone, Debug)]
struct VType {
    pos: BytePos,
    key: Key,
    name: String,
    module: usize,
    fields: Vec<(Atom, VKind)>,
    leaves: Vec<Leaf>,
    make: Make,
    /// `new V(v)` takes a value like an instance (`constructor(x: number | Vec3Like = 0, …)`).
    like_ctor: bool,
    /// `new V()` works: no constructor, or a default for each parameter.
    no_arg: bool,
    mutating: HashSet<Atom>,
    methods: HashSet<Atom>,
}

/// A field a class owns.
#[derive(Clone, Debug)]
enum Own {
    /// chisel's: flat fields.
    Gen(BytePos),
    /// A native owner's listed property: its components (the getter's struct class's, else the
    /// vocabulary's axes), answered by its hooks.
    Native { comps: Vec<Atom>, vt: Option<BytePos> },
}

/// What a name some class owns may be, for the sites whose owner is unknown.
#[derive(Default, Debug)]
struct NameInfo {
    /// The leaf paths below the name (`[x]`, `[origin, x]`).
    leaves: HashSet<Vec<Atom>>,
    /// The value types at the paths below the name (`[]`: the name's own, `[origin]`, …).
    values: HashMap<Vec<Atom>, HashSet<BytePos>>,
    /// The flat key of the first leaf of each owner (a presence test).
    first: HashSet<String>,
    /// Owned by chisel's flat fields somewhere (else only by native owners).
    generated: bool,
    /// The components of each native owner of the name that has the whole-value hook.
    wholes: HashSet<Vec<Atom>>,
}

struct Model {
    classes: HashMap<BytePos, ClassAst>,
    class_by_key: HashMap<Key, BytePos>,
    vtypes: HashMap<BytePos, VType>,
    /// A class's own owned fields, in its order.
    owned: HashMap<BytePos, Vec<(Atom, Own)>>,
    names: HashMap<Atom, NameInfo>,
    declared: Declared,
    /// A top-level function's or a method's node start → class pos of its declared result: in
    /// `declared.results`.
    fns: HashMap<Key, BytePos>,
}

impl Model {
    fn base(&self, c: BytePos) -> Option<BytePos> {
        self.classes.get(&c)?.base.as_ref().and_then(|k| self.class_by_key.get(k).copied())
    }

    /// The field `f` that the class `c` (or a base) owns.
    fn own(&self, c: BytePos, f: &str) -> Option<&Own> {
        let mut at = Some(c);
        for _ in 0..32 {
            let c = at?;
            if let Some(list) = self.owned.get(&c) {
                if let Some((_, o)) = list.iter().find(|(n, _)| &**n == f) {
                    return Some(o);
                }
            }
            // A member of the same name declared here hides what a base owns.
            if self.classes.get(&c).is_some_and(|a| a.members.contains(&Atom::from(f))) {
                return None;
            }
            at = self.base(c);
        }
        None
    }

    /// The class the field `f` of instances of `c` is declared exactly (searching the bases).
    fn field_class(&self, c: BytePos, f: &str) -> Option<BytePos> {
        let mut at = Some(c);
        for _ in 0..32 {
            let c = at?;
            if let Some(k) = self.declared.fields.get(&c).and_then(|fs| fs.get(f)) {
                return Some(*k);
            }
            if self.classes.get(&c).is_some_and(|a| a.members.contains(&Atom::from(f))) {
                return None;
            }
            at = self.base(c);
        }
        None
    }

    /// A data field (a class property no class makes an accessor) of instances of `c`.
    fn data_field(&self, c: BytePos, f: &str) -> bool {
        let mut at = Some(c);
        for _ in 0..32 {
            let Some(cc) = at else { return false };
            if let Some(a) = self.classes.get(&cc) {
                if a.props.iter().any(|(n, _)| &**n == f) {
                    return self.own(c, f).is_none();
                }
                if a.members.contains(&Atom::from(f)) {
                    return false;
                }
            }
            at = self.base(cc);
        }
        false
    }

    /// An instance method's or getter's node start, searching the bases.
    fn method_pos(&self, c: BytePos, m: &str, getter: bool) -> Option<BytePos> {
        let mut at = Some(c);
        for _ in 0..32 {
            let c = at?;
            let a = self.classes.get(&c)?;
            let map = if getter { &a.getters } else { &a.methods };
            if let Some(p) = map.get(&Atom::from(m)) {
                return Some(*p);
            }
            at = self.base(c);
        }
        None
    }

    /// The generated owned fields of `c` and its bases, base first.
    fn all_owned(&self, c: BytePos) -> Vec<(Atom, BytePos)> {
        let mut chain = Vec::new();
        let mut at = Some(c);
        for _ in 0..32 {
            let Some(cc) = at else { break };
            chain.push(cc);
            at = self.base(cc);
        }
        let mut out: Vec<(Atom, BytePos)> = Vec::new();
        for cc in chain.iter().rev() {
            for (n, o) in self.owned.get(cc).into_iter().flatten() {
                if let Own::Gen(v) = o {
                    if !out.iter().any(|(m, _)| m == n) {
                        out.push((n.clone(), *v));
                    }
                }
            }
        }
        out
    }

    /// Whether instances of `c` have a member `name` (a field, a method, an accessor, its own or a
    /// base's).
    fn has_member(&self, c: BytePos, name: &str) -> bool {
        let a = Atom::from(name);
        let mut at = Some(c);
        for _ in 0..32 {
            let Some(cc) = at else { return false };
            if self.classes.get(&cc).is_some_and(|x| x.members.contains(&a)) {
                return true;
            }
            at = self.base(cc);
        }
        false
    }

    /// The method `name` the class resolves to (its own or a base's): where its function starts.
    /// For an owner's whole-value method of one property that the class declares itself
    /// (`position$xyz(x, y, z)`): then that is the write, and none is made that passes the
    /// property's name on to the hook.
    fn method_fn(&self, c: BytePos, name: &str) -> Option<BytePos> {
        let name = Atom::from(name);
        let mut at = Some(c);
        for _ in 0..32 {
            let cc = at?;
            if let Some(f) = self.classes.get(&cc).and_then(|a| a.methods.get(&name)) {
                return Some(*f);
            }
            at = self.base(cc);
        }
        None
    }

    /// The whole-value hook the class resolves to (its own or a base's): where its function starts.
    fn whole_fn(&self, c: BytePos, name: &str) -> Option<BytePos> {
        let mut at = Some(c);
        for _ in 0..32 {
            let cc = at?;
            if let Some(f) = self.classes.get(&cc).filter(|a| a.whole_hook).and_then(|a| a.methods.get(&Atom::from(name))) {
                return Some(*f);
            }
            at = self.base(cc);
        }
        None
    }

    /// Whether the class or a base declares the whole-value hook.
    fn whole_hook(&self, c: BytePos) -> bool {
        let mut at = Some(c);
        for _ in 0..32 {
            let Some(cc) = at else { return false };
            if self.classes.get(&cc).is_some_and(|a| a.whole_hook) {
                return true;
            }
            at = self.base(cc);
        }
        false
    }

    /// Whether the class or a base declares `toJSON` of its own.
    fn has_tojson(&self, c: BytePos) -> bool {
        let mut at = Some(c);
        for _ in 0..32 {
            let Some(cc) = at else { return false };
            if self.classes.get(&cc).is_some_and(|a| a.has_tojson) {
                return true;
            }
            at = self.base(cc);
        }
        false
    }
}

/// What the pass did, for `CHISEL_VALUES_LOG`.
#[derive(Default, Debug)]
pub struct Stats {
    pub value_types: Vec<String>,
    pub owners: Vec<String>,
    pub owned_fields: usize,
    pub flat_fields: usize,
    pub native: usize,
    pub known: BTreeMap<&'static str, usize>,
    pub unknown: BTreeMap<&'static str, usize>,
}

impl Stats {
    pub fn text(&self) -> String {
        let mut out = format!(
            "values: {} value types ({}); {} owner classes, {} owned fields, {} flat fields; {} native owners\n",
            self.value_types.len(),
            self.value_types.join(", "),
            self.owners.len(),
            self.owned_fields,
            self.flat_fields,
            self.native
        );
        let known: usize = self.known.values().sum();
        let unknown: usize = self.unknown.values().sum();
        out += &format!("  sites with the owner known: {known}\n");
        for (k, n) in &self.known {
            out += &format!("    {k}: {n}\n");
        }
        out += &format!("  sites through the helpers (owner unknown): {unknown}\n");
        for (k, n) in &self.unknown {
            out += &format!("    {k}: {n}\n");
        }
        out
    }
}

/// What the pass hands the linker's tree-shaking.
#[derive(Default)]
pub struct Live {
    /// Kept by name where their class is: chisel's accessors of owned fields and `toJSON` (what the
    /// program, a host or JSON reads by name, a computed key DCE cannot see).
    pub live: HashSet<Atom>,
    /// The names a string literal in reachable code makes present (the keys and properties chisel's
    /// helpers are given).
    pub strings: HashSet<Atom>,
    /// The names a dynamic call (`o[k](…)`, which keeps every method) does not keep: a native
    /// owner's component accessors, chisel's own names, which no source writes.
    pub exempt: HashSet<Atom>,
}

#[derive(Default)]
pub struct Outcome {
    pub live: Live,
    pub stats: Stats,
}

// ---- building the model ----------------------------------------------------------------------------

fn build_model(graph: &mut ModuleGraph, vocab: &CompWrite, ships: &dyn Fn(&Key) -> bool, diagnostics: &mut Vec<String>, errors: &mut Vec<String>) -> Model {
    let mut classes = HashMap::new();
    let mut class_by_key = HashMap::new();
    for (mid, m) in graph.modules.iter().enumerate() {
        let mut s = Scan { module: mid, vocab, out: &mut classes, by_key: &mut class_by_key };
        m.module.visit_with(&mut s);
    }
    let declared = graph.declared.clone();
    let structs = graph.types.structs.clone();

    // The value types: a fixpoint over the struct classes.
    let field_kind = |pos: BytePos, name: &str, t: &Option<NumType>| -> Option<VKind> {
        if let Some(n) = t {
            return Some(VKind::Num(*n));
        }
        if name.starts_with('_') || declared.optional_fields.get(&pos).is_some_and(|s| s.contains(name)) || declared.shared_fields.get(&pos).is_some_and(|s| s.contains(name)) {
            return None;
        }
        let w = declared.fields.get(&pos).and_then(|f| f.get(name))?;
        structs.contains_key(w).then_some(VKind::Owned(*w))
    };
    let mut cand: HashMap<BytePos, Vec<(Atom, VKind)>> = HashMap::new();
    for (pos, fields) in &structs {
        let Some(a) = classes.get(pos) else { continue };
        if a.key.is_none() || a.has_private || a.base.is_some() || fields.is_empty() {
            continue;
        }
        let kinds: Option<Vec<(Atom, VKind)>> = fields.iter().map(|(n, t)| Some((Atom::from(n.as_str()), field_kind(*pos, n, t)?))).collect();
        if let Some(k) = kinds {
            cand.insert(*pos, k);
        }
    }
    loop {
        let gone: Vec<BytePos> = cand
            .iter()
            .filter(|(_, fs)| fs.iter().any(|(_, k)| matches!(k, VKind::Owned(w) if !cand.contains_key(w))))
            .map(|(p, _)| *p)
            .collect();
        if gone.is_empty() {
            break;
        }
        for p in gone {
            cand.remove(&p);
        }
    }
    // The leaves, depth first; a cycle is no value type.
    fn leaves_of(p: BytePos, cand: &HashMap<BytePos, Vec<(Atom, VKind)>>, depth: usize) -> Option<Vec<Leaf>> {
        if depth > 8 {
            return None;
        }
        let mut out = Vec::new();
        for (n, k) in cand.get(&p)? {
            match k {
                VKind::Num(t) => out.push(Leaf { suffix: n.to_string(), path: vec![n.clone()], num: *t }),
                VKind::Owned(w) => {
                    for l in leaves_of(*w, cand, depth + 1)? {
                        let mut path = vec![n.clone()];
                        path.extend(l.path);
                        out.push(Leaf { suffix: flat(n, &l.suffix), path, num: l.num });
                    }
                }
            }
        }
        Some(out)
    }
    let rebuild = crate::inline::rebuildable(graph);
    let mut vtypes: HashMap<BytePos, VType> = HashMap::new();
    let mut vt_by_key = HashMap::new();
    let positions: Vec<BytePos> = cand.keys().copied().collect();
    for pos in positions {
        let Some(leaves) = leaves_of(pos, &cand, 0) else { continue };
        let a = &classes[&pos];
        let k = a.key.clone().unwrap();
        let fields = cand[&pos].clone();
        let leaf_only = fields.iter().all(|(_, k)| matches!(k, VKind::Num(_)));
        let make = match rebuild.get(&k) {
            Some((_, order)) if leaf_only && order.len() == leaves.len() => match order.iter().map(|n| leaves.iter().position(|l| l.suffix == n.as_str())).collect::<Option<Vec<usize>>>() {
                Some(idx) => Make::Rebuild(idx),
                None => Make::Create,
            },
            _ => {
                let canonical = a.ctor_params.len() == fields.len()
                    && a.ctor_stores.as_ref().is_some_and(|st| {
                        st.len() == fields.len()
                            && st.iter().zip(&fields).zip(&a.ctor_params).all(|(((f, e), (fname, kind)), p)| {
                                let Some((pk, _)) = p else { return false };
                                f == fname
                                    && match (unparen(e), kind) {
                                        (Expr::Ident(i), _) => key(i) == *pk,
                                        (Expr::New(n), VKind::Owned(w)) => {
                                            matches!(unparen(&n.callee), Expr::Ident(c) if classes.get(w).and_then(|wa| wa.key.as_ref()) == Some(&key(c)))
                                                && matches!(n.args.as_deref(), Some([ExprOrSpread { spread: None, expr }]) if matches!(unparen(expr), Expr::Ident(i) if key(i) == *pk))
                                        }
                                        _ => false,
                                    }
                            })
                    });
                if canonical && !leaf_only {
                    Make::Canonical
                } else {
                    Make::Create
                }
            }
        };
        let no_arg = !a.has_ctor || a.ctor_params.iter().all(|p| matches!(p, Some((_, true))));
        vt_by_key.insert(k.clone(), pos);
        vtypes.insert(
            pos,
            VType {
                pos,
                key: k,
                name: a.name.clone(),
                module: a.module,
                fields,
                leaves,
                make,
                like_ctor: declared.like_ctor.contains(&pos),
                no_arg,
                mutating: HashSet::new(),
                methods: a.methods.keys().cloned().collect(),
            },
        );
    }
    // The methods that write their `this`: a fixpoint over each value type's methods (a call
    // `this.m()` of one that does, `this.f.m()` of an owned field's value type's that does).
    loop {
        let mut changed = false;
        let positions: Vec<BytePos> = vtypes.keys().copied().collect();
        for pos in positions {
            let a = &classes[&pos];
            let mut add = Vec::new();
            for (m, calls) in &a.this_calls {
                if vtypes[&pos].mutating.contains(m) {
                    continue;
                }
                let writes = a.writes.contains(m)
                    || calls.iter().any(|c| {
                        let (callee, chain) = c.split_last().unwrap();
                        let mut at = pos;
                        for f in chain {
                            match vtypes[&at].fields.iter().find(|(n, _)| n == f) {
                                Some((_, VKind::Owned(w))) => at = *w,
                                // A number field's method, or a member that is no field: the
                                // value it reads is no part of `this`.
                                _ => return false,
                            }
                        }
                        let t = &vtypes[&at];
                        t.mutating.contains(callee) || (!t.methods.contains(callee) && chain.is_empty() && !classes[&at].getters.contains_key(callee))
                    });
                if writes {
                    add.push(m.clone());
                }
            }
            if !add.is_empty() {
                changed = true;
                vtypes.get_mut(&pos).unwrap().mutating.extend(add);
            }
        }
        if !changed {
            break;
        }
    }

    // The owners: every class's fields declared with a value type (or built as one, with no
    // annotation), and the native owners' lists.
    let mut owned: HashMap<BytePos, Vec<(Atom, Own)>> = HashMap::new();
    for (pos, a) in &classes {
        let mut list = Vec::new();
        for (f, built) in &a.props {
            if f.starts_with('_') || f.contains('$') {
                continue;
            }
            if declared.optional_fields.get(pos).is_some_and(|s| s.contains(f.as_str())) || declared.shared_fields.get(pos).is_some_and(|s| s.contains(f.as_str())) {
                continue;
            }
            let by_type = declared.fields.get(pos).and_then(|fs| fs.get(f.as_str())).filter(|v| vtypes.contains_key(v)).copied();
            let by_init = || {
                let unannotated = declared.unannotated_fields.get(pos).is_some_and(|s| s.contains(f.as_str()));
                built.as_ref().filter(|_| unannotated).and_then(|k| vt_by_key.get(k)).copied()
            };
            if let Some(v) = by_type.or_else(by_init) {
                list.push((f.clone(), Own::Gen(v)));
            }
        }
        if a.hook {
            match &a.comps {
                Some(props) => {
                    for p in props {
                        let vt = a.getters.get(p).and_then(|g| declared.results.get(g)).filter(|v| vtypes.contains_key(v)).copied();
                        let comps = match vt {
                            Some(v) => vtypes[&v].leaves.iter().map(|l| Atom::from(l.suffix.as_str())).collect(),
                            None => vocab.axes.iter().map(|s| Atom::from(s.as_str())).collect(),
                        };
                        list.push((p.clone(), Own::Native { comps, vt }));
                    }
                }
                None => diagnostics.push(format!(
                    "{}: class {} declares `{}` but no `static {} = [\"prop\", …]` (string literals) — no component is routed to it",
                    graph.modules[a.module].path, a.name, vocab.hook, vocab.list
                )),
            }
        }
        if !list.is_empty() {
            owned.insert(*pos, list);
        }
    }

    let mut model = Model { classes, class_by_key, vtypes, owned, names: HashMap::new(), declared, fns: HashMap::new() };

    // A class that declares a member of a name a base owns, other than the same owned field.
    let positions: Vec<BytePos> = model.classes.keys().copied().collect();
    for pos in positions {
        let a = &model.classes[&pos];
        let Some(b) = model.base(pos) else { continue };
        for name in &a.members {
            if let Some(Own::Gen(v)) = model.own(b, name) {
                let mine = model.owned.get(&pos).and_then(|l| l.iter().find(|(n, _)| n == name)).map(|(_, o)| o);
                if !matches!(mine, Some(Own::Gen(w)) if w == v) {
                    errors.push(format!(
                        "{}: class {} declares `{name}`, which its base owns as a `{}` value (`values.rs`): declare it the same, or give the base's field another name",
                        graph.modules[a.module].path,
                        if a.name.is_empty() { "(anonymous)" } else { &a.name },
                        model.vtypes[v].name
                    ));
                }
            }
        }
    }

    // The names some class owns, of the classes that ship (a top-level class the program reaches;
    // any other is taken as shipping).
    let mut names: HashMap<Atom, NameInfo> = HashMap::new();
    for (pos, list) in &model.owned {
        if model.classes[pos].key.as_ref().is_some_and(|k| model.class_by_key.contains_key(k) && graph.modules.iter().any(|m| m.top_level_ctxt == k.1) && !ships(k)) {
            continue;
        }
        for (n, o) in list {
            let info = names.entry(n.clone()).or_default();
            match o {
                Own::Gen(v) => {
                    let t = &model.vtypes[v];
                    info.generated = true;
                    info.leaves.extend(t.leaves.iter().map(|l| l.path.clone()));
                    let mut stack = vec![(Vec::new(), *v)];
                    while let Some((path, v)) = stack.pop() {
                        info.values.entry(path.clone()).or_default().insert(v);
                        for (f, k) in &model.vtypes[&v].fields {
                            if let VKind::Owned(w) = k {
                                let mut p = path.clone();
                                p.push(f.clone());
                                stack.push((p, *w));
                            }
                        }
                    }
                    info.first.insert(flat(n, &t.leaves[0].suffix));
                }
                Own::Native { comps, vt } => {
                    info.leaves.extend(comps.iter().map(|c| vec![c.clone()]));
                    if let Some(v) = vt {
                        info.values.entry(Vec::new()).or_default().insert(*v);
                    }
                    if let Some(c) = comps.first() {
                        info.first.insert(flat(n, c));
                    }
                    if model.whole_hook(*pos) {
                        info.wholes.insert(comps.clone());
                    }
                }
            }
        }
    }
    model.names = names;
    // The top-level functions, for the declared results of their calls.
    for m in &graph.modules {
        for item in &m.module.body {
            let d = match item {
                ModuleItem::Stmt(Stmt::Decl(d)) => d,
                ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) => &e.decl,
                _ => continue,
            };
            match d {
                Decl::Fn(f) => {
                    model.fns.insert(key(&f.ident), f.function.span.lo);
                }
                Decl::Var(v) => {
                    for d in &v.decls {
                        if let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) {
                            match unparen(init) {
                                Expr::Arrow(a) => _ = model.fns.insert(key(&b.id), a.span.lo),
                                Expr::Fn(f) => _ = model.fns.insert(key(&b.id), f.function.span.lo),
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    model
}

// ---- what an expression is -------------------------------------------------------------------------

/// What is known of the object an expression gives.
#[derive(Clone, Debug)]
enum Cls {
    /// An instance of the class (or of a class that extends it).
    Known(BytePos),
    /// An object literal or an array: no class's instance.
    Plain,
    /// A value declared with a type that names no one class (an interface, an object type, a
    /// union, an array): what it may be is the type's (`structs::Typing`).
    Typed(Ty),
    Unknown,
}

impl Cls {
    fn same(&self, o: &Cls) -> bool {
        matches!((self, o), (Cls::Known(a), Cls::Known(b)) if a == b) || matches!((self, o), (Cls::Plain, Cls::Plain))
    }
}

/// The bindings' declarations and what the pass infers of the locals.
#[derive(Default)]
struct Bindings {
    /// A binding → where its name starts (`Declared::bindings` is by that).
    decl: HashMap<Key, BytePos>,
    /// The bindings assigned anywhere after their declaration.
    assigned: HashSet<Key>,
    /// Locals inferred from what they are initialised with.
    inferred: HashMap<Key, Cls>,
}

struct BindScan<'a>(&'a mut Bindings);
impl Visit for BindScan<'_> {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.0.decl.entry(key(&b.id)).or_insert(b.id.span.lo);
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                self.0.assigned.insert(key(&b.id));
            }
            AssignTarget::Pat(p) => {
                struct Ids<'a>(&'a mut HashSet<Key>);
                impl Visit for Ids<'_> {
                    fn visit_binding_ident(&mut self, b: &BindingIdent) {
                        self.0.insert(key(&b.id));
                    }
                    fn visit_expr(&mut self, e: &Expr) {
                        if let Expr::Ident(i) = e {
                            self.0.insert(key(i));
                        }
                    }
                }
                p.visit_with(&mut Ids(&mut self.0.assigned));
            }
            _ => {}
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Ident(i) = unparen(&u.arg) {
            self.0.assigned.insert(key(i));
        }
        u.visit_children_with(self);
    }
}

/// Where the code being visited is: `this`'s class.
struct Know<'m> {
    m: &'m Model,
    ty: &'m Typing,
    b: Bindings,
    this: Vec<Option<BytePos>>,
}

/// A member chain from its base: the base and each property's name (a plain name or a string).
fn chain_names(e: &Expr) -> Option<(usize, Vec<Atom>)> {
    let mut props = Vec::new();
    let mut at = e;
    loop {
        match unparen(at) {
            Expr::Member(m) => {
                let n = match &m.prop {
                    MemberProp::Ident(n) => n.sym.clone(),
                    MemberProp::Computed(c) => match unparen(&c.expr) {
                        Expr::Lit(Lit::Str(s)) => Atom::from(s.value.as_str()?),
                        _ => break,
                    },
                    MemberProp::PrivateName(_) => break,
                };
                props.push(n);
                at = &m.obj;
            }
            _ => break,
        }
    }
    props.reverse();
    Some((props.len(), props))
}

/// The `n`-th object below a member expression (0: itself).
fn below(e: &Expr, n: usize) -> &Expr {
    let mut at = unparen(e);
    for _ in 0..n {
        match at {
            Expr::Member(m) => at = unparen(&m.obj),
            _ => break,
        }
    }
    at
}

/// A path to an owned value at a member expression: its owner (that many members below it), the
/// fields from the owner's, and what it ends at.
#[derive(Clone, Debug)]
struct PathHit {
    /// How many members below the expression the owner is.
    owner_depth: usize,
    steps: Vec<Atom>,
    /// It ends at a number (a component).
    leaf: bool,
    /// The value type it ends at (a native owner's when its getter declares one).
    value: Option<BytePos>,
    known: bool,
    native: bool,
    /// The members past the path's end, up to the expression (0: it ends at the expression).
    past: usize,
}

impl PathHit {
    fn key(&self) -> String {
        self.steps.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("$")
    }
}

fn prop_name(p: &MemberProp) -> Option<Atom> {
    match p {
        MemberProp::Ident(n) => Some(n.sym.clone()),
        MemberProp::Computed(c) => match unparen(&c.expr) {
            Expr::Lit(Lit::Str(s)) => Some(Atom::from(s.value.as_str()?)),
            _ => None,
        },
        MemberProp::PrivateName(_) => None,
    }
}

impl Know<'_> {
    fn this_class(&self) -> Option<BytePos> {
        self.this.last().copied().flatten()
    }

    fn ident_class(&self, i: &Ident) -> Cls {
        let k = key(i);
        if let Some(c) = self.b.inferred.get(&k) {
            return c.clone();
        }
        // A local another pass made and declared (an aspect loop's element).
        if let Some(c) = self.m.declared.instances.get(&k) {
            return Cls::Known(*c);
        }
        if let Some(at) = self.b.decl.get(&k) {
            if let Some(c) = self.m.declared.bindings.get(at) {
                return Cls::Known(*c);
            }
            if let Some(t) = self.ty.binding(*at) {
                return self.typed(t);
            }
        }
        Cls::Unknown
    }

    /// The binding of a `for…of` head: an element of what the loop goes over, where it is known.
    fn for_of(&mut self, f: &ForOfStmt) {
        let ForHead::VarDecl(v) = &f.left else { return };
        let [VarDeclarator { name: Pat::Ident(b), .. }] = &v.decls[..] else { return };
        let k = key(&b.id);
        if self.b.inferred.contains_key(&k) || self.m.declared.bindings.contains_key(&b.id.span.lo) || self.ty.binding(b.id.span.lo).is_some() {
            return;
        }
        let c = match self.class_of(&f.right) {
            Cls::Typed(t) => self.ty.element(&t).map_or(Cls::Unknown, |e| self.typed(e)),
            _ => Cls::Unknown,
        };
        if !matches!(c, Cls::Unknown) {
            self.b.inferred.insert(k, c);
        }
    }

    /// A declared type: the class it names where it names exactly one, else the type.
    fn typed(&self, t: Ty) -> Cls {
        let m = self.ty.members(&t);
        if m.any {
            return Cls::Unknown;
        }
        if m.classes.len() == 1 && m.objects.is_empty() && m.arrays.is_empty() && !m.prims {
            return Cls::Known(m.classes[0]);
        }
        Cls::Typed(t)
    }

    /// The type the field `f` of instances of `c` is declared with (searching the bases).
    fn field_type(&self, c: BytePos, f: &str) -> Option<Ty> {
        let mut at = Some(c);
        let mut chain = Vec::new();
        for _ in 0..32 {
            let cc = at?;
            chain.push(cc);
            if let Some(t) = self.ty.field(cc, f) {
                // A type parameter of a generic base: the argument the subclasses give it.
                return Some(self.ty.instantiate(&chain, t));
            }
            at = self.m.base(cc);
        }
        None
    }

    /// The type of the property `f` of a value declared `t`, where its object members all declare
    /// it alike (one of them).
    fn prop_type(&self, t: &Ty, f: &str) -> Option<Ty> {
        let m = self.ty.members(t);
        if m.any || !m.classes.is_empty() || m.objects.len() != 1 {
            return None;
        }
        self.ty.prop(&m.objects[0], f)
    }

    /// Whether a value declared `t` may be an object that owns `f`: a type that may be anything, a
    /// class that owns it, or an object type an owner of `f` could be given as: one whose required
    /// properties the owner has, and whose `f` is declared with a type its value is (the value
    /// type, a union with it, anything). A property declared with a number, a string, an array, an
    /// object type or a class that is no value type is taken at its word, as declared types are
    /// everywhere.
    fn may_own(&self, t: &Ty, f: &str) -> bool {
        let m = self.ty.members(t);
        if m.any || m.classes.iter().any(|c| self.m.own(*c, f).is_some()) {
            return true;
        }
        let owners: Vec<(BytePos, Option<BytePos>)> = self
            .m
            .owned
            .iter()
            .filter_map(|(c, list)| {
                list.iter().find(|(n, _)| n.as_str() == f).map(|(_, o)| {
                    (
                        *c,
                        match o {
                            Own::Gen(v) => Some(*v),
                            Own::Native { vt, .. } => *vt,
                        },
                    )
                })
            })
            .collect();
        m.objects.iter().any(|o| {
            let required = self.ty.required(o);
            let admits = |v: Option<BytePos>| match self.ty.prop(o, f) {
                None => true,
                Some(p) => {
                    let pm = self.ty.members(&p);
                    pm.any || v.is_none_or(|v| pm.classes.contains(&v))
                }
            };
            owners.iter().any(|(c, v)| admits(*v) && required.as_ref().is_none_or(|r| r.iter().all(|n| self.m.has_member(*c, n))))
        })
    }

    /// What `e` gives (see [`Cls`]).
    fn class_of(&self, e: &Expr) -> Cls {
        match unparen(e) {
            Expr::This(_) => self.this_class().map_or(Cls::Unknown, Cls::Known),
            Expr::New(n) => match unparen(&n.callee) {
                Expr::Ident(c) => self.m.class_by_key.get(&key(c)).map_or(Cls::Unknown, |p| Cls::Known(*p)),
                _ => Cls::Unknown,
            },
            Expr::Ident(i) => self.ident_class(i),
            Expr::Object(_) | Expr::Array(_) => Cls::Plain,
            Expr::Member(m) => {
                if let MemberProp::Computed(c) = &m.prop {
                    if !matches!(unparen(&c.expr), Expr::Lit(Lit::Str(_))) {
                        if let Expr::Ident(arr) = unparen(&m.obj) {
                            if let Some(c) = self.b.decl.get(&key(arr)).and_then(|at| self.m.declared.elements.get(at)) {
                                return Cls::Known(*c);
                            }
                        }
                        return match self.class_of(&m.obj) {
                            Cls::Typed(t) => self.ty.element(&t).map_or(Cls::Unknown, |e| self.typed(e)),
                            _ => Cls::Unknown,
                        };
                    }
                }
                let Some(name) = prop_name(&m.prop) else { return Cls::Unknown };
                // A static getter of a class.
                if let Expr::Ident(cid) = unparen(&m.obj) {
                    if let Some(cp) = self.m.class_by_key.get(&key(cid)) {
                        let pos = self.m.classes[cp].statics.get(&name);
                        return match pos.and_then(|p| self.m.declared.results.get(p)) {
                            Some(r) => Cls::Known(*r),
                            None => pos.and_then(|p| self.ty.result(*p)).map_or(Cls::Unknown, |t| self.typed(t)),
                        };
                    }
                }
                match self.class_of(&m.obj) {
                    Cls::Known(c) => {
                        match self.m.own(c, &name) {
                            Some(Own::Native { vt: Some(v), .. }) | Some(Own::Gen(v)) => return Cls::Known(*v),
                            _ => {}
                        }
                        if let Some(f) = self.m.field_class(c, &name) {
                            return Cls::Known(f);
                        }
                        if let Some(t) = self.field_type(c, &name) {
                            return self.typed(t);
                        }
                        let g = self.m.method_pos(c, &name, true);
                        match g.and_then(|g| self.m.declared.results.get(&g)) {
                            Some(r) => Cls::Known(*r),
                            None => g.and_then(|g| self.ty.result(g)).map_or(Cls::Unknown, |t| self.typed(t)),
                        }
                    }
                    Cls::Typed(t) => self.prop_type(&t, &name).map_or(Cls::Unknown, |p| self.typed(p)),
                    _ => Cls::Unknown,
                }
            }
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return Cls::Unknown };
                match unparen(callee) {
                    Expr::Ident(f) => {
                        let pos = self.m.fns.get(&key(f));
                        match pos.and_then(|p| self.m.declared.results.get(p)) {
                            Some(r) => Cls::Known(*r),
                            None => pos.and_then(|p| self.ty.result(*p)).map_or(Cls::Unknown, |t| self.typed(t)),
                        }
                    }
                    Expr::Member(m) => {
                        let MemberProp::Ident(n) = &m.prop else { return Cls::Unknown };
                        if let Expr::Ident(cid) = unparen(&m.obj) {
                            if let Some(cp) = self.m.class_by_key.get(&key(cid)) {
                                let pos = self.m.classes[cp].statics.get(&n.sym);
                                return match pos.and_then(|p| self.m.declared.results.get(p)) {
                                    Some(r) => Cls::Known(*r),
                                    None => pos.and_then(|p| self.ty.result(*p)).map_or(Cls::Unknown, |t| self.typed(t)),
                                };
                            }
                        }
                        match self.class_of(&m.obj) {
                            Cls::Known(c) => {
                                let pos = self.m.method_pos(c, &n.sym, false);
                                match pos.and_then(|p| self.m.declared.results.get(&p)) {
                                    Some(r) => Cls::Known(*r),
                                    None => pos.and_then(|p| self.ty.result(p)).map_or(Cls::Unknown, |t| self.typed(t)),
                                }
                            }
                            _ => Cls::Unknown,
                        }
                    }
                    _ => Cls::Unknown,
                }
            }
            Expr::Seq(s) => s.exprs.last().map_or(Cls::Unknown, |e| self.class_of(e)),
            Expr::Assign(a) if a.op == AssignOp::Assign => self.class_of(&a.right),
            Expr::Cond(c) => {
                let (a, b) = (self.class_of(&c.cons), self.class_of(&c.alt));
                if a.same(&b) {
                    a
                } else {
                    Cls::Unknown
                }
            }
            _ => Cls::Unknown,
        }
    }

    /// The value type of the instance `e` gives, where it is known to give one.
    fn vt_of(&self, e: &Expr) -> Option<BytePos> {
        match self.class_of(e) {
            Cls::Known(c) if self.m.vtypes.contains_key(&c) => Some(c),
            _ => None,
        }
    }

    /// The path to an owned value that the member expression `m` is part of (see [`PathHit`]).
    fn path(&self, m: &MemberExpr) -> Option<PathHit> {
        let top = prop_name(&m.prop)?;
        let (_, mut props) = chain_names(&m.obj)?;
        props.push(top);
        let n = props.len();
        // The owner of `props[i]`: the object `i` members up from the base.
        let owner = |i: usize| below(&m.obj, n - 1 - i);
        let mut by_name: Option<usize> = None;
        for i in 0..n {
            match self.class_of(owner(i)) {
                Cls::Known(c) => {
                    if let Some(own) = self.m.own(c, &props[i]) {
                        return Some(self.extend(own, i, &props, n, true));
                    }
                }
                Cls::Plain => {}
                // A declared type that cannot be an owner of the name: as written.
                Cls::Typed(t) => {
                    if by_name.is_none() && self.m.names.contains_key(&props[i]) && self.may_own(&t, &props[i]) {
                        by_name = Some(i);
                    }
                }
                Cls::Unknown => {
                    if by_name.is_none() && self.m.names.contains_key(&props[i]) {
                        by_name = Some(i);
                    }
                }
            }
        }
        // By name: a component's path that some class owns, else the value (a method's receiver).
        let i = by_name?;
        let info = &self.m.names[&props[i]];
        for len in (1..n - i).rev() {
            let rest = &props[i + 1..i + 1 + len];
            if info.leaves.contains(rest) {
                let mut steps = vec![props[i].clone()];
                steps.extend(rest.iter().cloned());
                let past = n - i - steps.len();
                return Some(PathHit { owner_depth: n - i, steps, leaf: true, value: None, known: false, native: !info.generated, past });
            }
        }
        let mut steps = vec![props[i].clone()];
        while i + steps.len() < n && info.values.contains_key(&props[i + 1..i + steps.len() + 1]) {
            steps.push(props[i + steps.len()].clone());
        }
        let past = n - i - steps.len();
        let value = info.values.get(&steps[1..]).filter(|v| v.len() == 1).and_then(|v| v.iter().next().copied());
        Some(PathHit { owner_depth: n - i, steps, leaf: false, value, known: false, native: !info.generated, past })
    }

    fn extend(&self, own: &Own, i: usize, props: &[Atom], n: usize, known: bool) -> PathHit {
        let mut steps = vec![props[i].clone()];
        match own {
            Own::Native { comps, vt } => {
                if i + 1 < n && comps.contains(&props[i + 1]) {
                    steps.push(props[i + 1].clone());
                    return PathHit { owner_depth: n - i, past: n - i - 2, steps, leaf: true, value: None, known, native: true };
                }
                PathHit { owner_depth: n - i, past: n - i - 1, steps, leaf: false, value: *vt, known, native: true }
            }
            Own::Gen(v) => {
                let mut v = *v;
                let mut j = i + 1;
                while j < n {
                    let t = &self.m.vtypes[&v];
                    match t.fields.iter().find(|(f, _)| *f == props[j]) {
                        Some((_, VKind::Owned(w))) => {
                            steps.push(props[j].clone());
                            v = *w;
                            j += 1;
                        }
                        Some((_, VKind::Num(_))) => {
                            steps.push(props[j].clone());
                            let len = steps.len();
                            return PathHit { owner_depth: n - i, past: n - i - len, steps, leaf: true, value: None, known, native: false };
                        }
                        None => break,
                    }
                }
                let len = steps.len();
                PathHit { owner_depth: n - i, past: n - i - len, steps, leaf: false, value: Some(v), known, native: false }
            }
        }
    }

    /// Whether `e` is read without effect, so that it may be read more than once: `this`, a
    /// binding, a data field of one.
    fn inert(&self, e: &Expr) -> bool {
        match unparen(e) {
            Expr::This(_) | Expr::Ident(_) => true,
            Expr::Member(m) => {
                let MemberProp::Ident(n) = &m.prop else { return false };
                self.inert(&m.obj) && matches!(self.class_of(&m.obj), Cls::Known(c) if self.m.data_field(c, &n.sym))
            }
            _ => false,
        }
    }
}

/// Whether evaluating `e` makes a function or a class (which a copy of it would make at a second
/// place).
fn makes_function(e: &Expr) -> bool {
    struct F(bool);
    impl Visit for F {
        fn visit_function(&mut self, _: &Function) {
            self.0 = true;
        }
        fn visit_arrow_expr(&mut self, _: &ArrowExpr) {
            self.0 = true;
        }
        fn visit_class(&mut self, _: &Class) {
            self.0 = true;
        }
    }
    let mut f = F(false);
    e.visit_with(&mut f);
    f.0
}

/// The expressions of a whole value written as a literal, in the source's order: an array's
/// elements, an object literal's values, `new V(…)`'s arguments ([`Rw::whole_shape`]).
fn rhs_parts(e: &Expr) -> Vec<Expr> {
    match unparen(e) {
        Expr::Array(a) => a.elems.iter().flatten().map(|el| (*el.expr).clone()).collect(),
        Expr::Object(o) => o
            .props
            .iter()
            .filter_map(|p| match p {
                PropOrSpread::Prop(p) => match &**p {
                    Prop::KeyValue(kv) => Some((*kv.value).clone()),
                    Prop::Shorthand(i) => Some(Expr::Ident(i.clone())),
                    _ => None,
                },
                PropOrSpread::Spread(_) => None,
            })
            .collect(),
        Expr::New(n) => n.args.iter().flatten().map(|a| (*a.expr).clone()).collect(),
        _ => Vec::new(),
    }
}

/// An expression that runs no code of the program's and writes nothing (a literal, a binding, a
/// member read, arithmetic): the arguments that may run after a copy is taken.
fn quiet(e: &Expr) -> bool {
    match e {
        Expr::Lit(_) | Expr::Ident(_) | Expr::This(_) => true,
        Expr::Paren(p) => quiet(&p.expr),
        Expr::Unary(u) => u.op != UnaryOp::Delete && quiet(&u.arg),
        Expr::Bin(b) => quiet(&b.left) && quiet(&b.right),
        Expr::Cond(c) => quiet(&c.test) && quiet(&c.cons) && quiet(&c.alt),
        Expr::Member(m) => {
            quiet(&m.obj)
                && match &m.prop {
                    MemberProp::Computed(c) => quiet(&c.expr),
                    _ => true,
                }
        }
        Expr::Tpl(t) => t.exprs.iter().all(|e| quiet(e)),
        Expr::Array(a) => a.elems.iter().all(|e| e.as_ref().is_none_or(|e| e.spread.is_none() && quiet(&e.expr))),
        _ => false,
    }
}

// ---- generated code ------------------------------------------------------------------------------

/// The code the pass emits besides its sites: chisel's helpers (in the entry module), each value
/// type's functions (in its module), and module-level data and temps (first in their module).
struct Gen<'g> {
    entry: usize,
    cm: &'g Lrc<SourceMap>,
    tops: Vec<SyntaxContext>,
    frees: Vec<SyntaxContext>,
    /// The names each module's top level declares (a generated name must not meet one).
    taken: Vec<HashSet<Atom>>,
    helpers: HashSet<&'static str>,
    from: Vec<BytePos>,
    make: Vec<BytePos>,
    /// Module-level declarations to put first in a module: data (`const`) and temps (`let`).
    consts: HashMap<usize, Vec<(Ident, Expr)>>,
    lets: HashMap<usize, Vec<Ident>>,
    /// A module's temp for the fields' initialisers.
    field_temp: HashMap<usize, Ident>,
    /// The placeholders the snippets name the value types' classes and functions by.
    refs: HashMap<String, Ident>,
    /// The calls of a native owner's whole-value hook this pass wrote, each at the place of the
    /// property the source wrote (`o.position = …`: where `position` starts), with the hook's
    /// function: the targets of those sites for a back end (`Types::targets`), which the pass
    /// that names targets could not see (it reads the tree before this one writes the call).
    whole_targets: Vec<(BytePos, BytePos)>,
    /// The flat keys the helpers are given as strings (a native owner's accessor read by one stays).
    keys: HashSet<Atom>,
}

const HELPERS: &[(&str, &str, &[&str])] = &[
    ("__chisel_vr", "function __chisel_vr(o, k, p, c) { return k in o ? o[k] : o[p][c]; }", &[]),
    ("__chisel_vw", "function __chisel_vw(o, k, p, c, v) { if (k in o) o[k] = v; else o[p][c] = v; return v; }", &[]),
    ("__chisel_vrp", "function __chisel_vrp(o, k, P) { if (k in o) return o[k]; for (let i = 0; i < P.length; i++) o = o[P[i]]; return o; }", &[]),
    (
        "__chisel_vwp",
        "function __chisel_vwp(o, k, P, v) { if (k in o) o[k] = v; else { const n = P.length - 1; for (let i = 0; i < n; i++) o = o[P[i]]; o[P[n]] = v; } return v; }",
        &[],
    ),
    ("__chisel_vref", "function __chisel_vref(o, k, P) { return { set v(x) { __chisel_vwp(o, k, P, x); } }; }", &["__chisel_vwp"]),
    (
        "__chisel_vjson",
        "function __chisel_vjson(o, T) { const r = {}; for (const k of Object.keys(o)) { const f = T[k]; if (f === undefined) r[k] = o[k]; else if (f !== 0) r[f] = o[f]; } return r; }",
        &[],
    ),
];

impl<'g> Gen<'g> {
    fn new(graph: &ModuleGraph, entry: usize, cm: &'g Lrc<SourceMap>, model: &Model) -> Gen<'g> {
        let taken = graph
            .modules
            .iter()
            .map(|m| {
                let mut names = HashSet::new();
                struct Names<'a>(&'a mut HashSet<Atom>);
                impl Visit for Names<'_> {
                    fn visit_ident(&mut self, i: &Ident) {
                        self.0.insert(i.sym.clone());
                    }
                }
                m.module.visit_with(&mut Names(&mut names));
                names
            })
            .collect();
        let mut g = Gen {
            entry,
            cm,
            tops: graph.modules.iter().map(|m| m.top_level_ctxt).collect(),
            frees: graph.modules.iter().map(|m| m.unresolved_ctxt).collect(),
            taken,
            helpers: HashSet::new(),
            from: Vec::new(),
            make: Vec::new(),
            consts: HashMap::new(),
            lets: HashMap::new(),
            field_temp: HashMap::new(),
            refs: HashMap::new(),
            whole_targets: Vec::new(),
            keys: HashSet::new(),
        };
        let mut vts: Vec<&VType> = model.vtypes.values().collect();
        vts.sort_by_key(|v| v.pos);
        for v in vts {
            g.refs.insert(format!("__V{}", v.pos.0), Ident::new(v.key.0.clone(), DUMMY_SP, v.key.1));
            let (from, make) = (g.name(v.module, &format!("__chisel_from_{}", v.name)), g.name(v.module, &format!("__chisel_make_{}", v.name)));
            g.refs.insert(format!("__F{}", v.pos.0), from);
            g.refs.insert(format!("__M{}", v.pos.0), make);
        }
        for (name, _, _) in HELPERS {
            g.refs.insert(name.to_string(), ident(name, g.tops[entry]));
        }
        g
    }

    /// A name of the module's top level no binding there has.
    fn name(&mut self, module: usize, base: &str) -> Ident {
        let mut n = base.to_string();
        let mut i = 0;
        while self.taken[module].contains(&Atom::from(n.as_str())) {
            i += 1;
            n = format!("{base}{i}");
        }
        self.taken[module].insert(Atom::from(n.as_str()));
        ident(&n, self.tops[module])
    }

    fn helper(&mut self, name: &'static str) -> Expr {
        for (n, _, deps) in HELPERS {
            if *n == name {
                self.helpers.insert(n);
                for d in *deps {
                    self.helpers.insert(d);
                }
            }
        }
        Expr::Ident(self.refs[name].clone())
    }

    /// `from_V`: the instance whose numbers a value `v` assigned to an owned `V` gives.
    fn from(&mut self, model: &Model, v: BytePos) -> Ident {
        if !self.from.contains(&v) {
            self.from.push(v);
            let t = &model.vtypes[&v];
            if !t.like_ctor {
                for (_, k) in &t.fields {
                    if let VKind::Owned(w) = k {
                        self.from(model, *w);
                    }
                }
                self.make_deps(model, v);
            }
        }
        self.refs[&format!("__F{}", v.0)].clone()
    }

    fn make_deps(&mut self, model: &Model, v: BytePos) {
        let t = &model.vtypes[&v];
        match t.make {
            Make::Create => {
                if !self.make.contains(&v) {
                    self.make.push(v);
                }
            }
            Make::Canonical => {
                for (_, k) in &t.fields {
                    if let VKind::Owned(w) = k {
                        self.make_deps(model, *w);
                    }
                }
            }
            Make::Rebuild(_) => {}
        }
    }

    /// An instance of the value type `v` made from its numbers, in its leaves' order.
    fn make_expr(&mut self, model: &Model, v: BytePos, vals: Vec<Expr>) -> Expr {
        let t = &model.vtypes[&v];
        let class = Expr::Ident(self.refs[&format!("__V{}", v.0)].clone());
        match &t.make {
            Make::Rebuild(order) => new_expr(class, order.iter().map(|i| vals[*i].clone()).collect()),
            Make::Canonical => {
                let mut args = Vec::new();
                let mut at = 0;
                for (_, k) in &t.fields {
                    match k {
                        VKind::Num(_) => {
                            args.push(vals[at].clone());
                            at += 1;
                        }
                        VKind::Owned(w) => {
                            let n = model.vtypes[w].leaves.len();
                            args.push(self.make_expr(model, *w, vals[at..at + n].to_vec()));
                            at += n;
                        }
                    }
                }
                new_expr(class, args)
            }
            Make::Create => {
                self.make_deps(model, v);
                call(Expr::Ident(self.refs[&format!("__M{}", v.0)].clone()), vals, DUMMY_SP)
            }
        }
    }

    /// The same, as the text of a snippet (`vals` are expressions' texts).
    fn make_text(&mut self, model: &Model, v: BytePos, vals: &[String]) -> String {
        let t = &model.vtypes[&v];
        match &t.make {
            Make::Rebuild(order) => format!("new __V{}({})", v.0, order.iter().map(|i| vals[*i].as_str()).collect::<Vec<_>>().join(", ")),
            Make::Canonical => {
                let mut args = Vec::new();
                let mut at = 0;
                for (_, k) in &t.fields {
                    match k {
                        VKind::Num(_) => {
                            args.push(vals[at].clone());
                            at += 1;
                        }
                        VKind::Owned(w) => {
                            let n = model.vtypes[w].leaves.len();
                            args.push(self.make_text(model, *w, &vals[at..at + n]));
                            at += n;
                        }
                    }
                }
                format!("new __V{}({})", v.0, args.join(", "))
            }
            Make::Create => {
                self.make_deps(model, v);
                format!("__M{}({})", v.0, vals.join(", "))
            }
        }
    }

    /// A module-level temp.
    fn module_let(&mut self, module: usize) -> Ident {
        let id = self.name(module, "__chisel_v");
        self.lets.entry(module).or_default().push(id.clone());
        id
    }

    fn module_const(&mut self, module: usize, base: &str, value: Expr) -> Ident {
        let id = self.name(module, base);
        self.consts.entry(module).or_default().push((id.clone(), value));
        id
    }

    fn field_temp(&mut self, module: usize) -> Ident {
        if let Some(t) = self.field_temp.get(&module) {
            return t.clone();
        }
        let t = self.module_let(module);
        self.field_temp.insert(module, t.clone());
        t
    }

    /// The items of a snippet of JS written for `module`: its free names are the module's globals,
    /// but for the placeholders (`refs`), and its top-level declarations the module's.
    fn snippet(&self, module: usize, text: &str) -> Vec<ModuleItem> {
        let mut m = crate::parse::parse_module(self.cm, "<chisel:values>", text).expect("a snippet of the values pass parses");
        let (unresolved, top) = (Mark::new(), Mark::new());
        m.visit_mut_with(&mut swc_core::ecma::transforms::base::resolver(unresolved, top, false));
        struct Remap<'a> {
            free: SyntaxContext,
            top: SyntaxContext,
            to_free: SyntaxContext,
            to_top: SyntaxContext,
            refs: &'a HashMap<String, Ident>,
        }
        impl VisitMut for Remap<'_> {
            fn visit_mut_ident(&mut self, i: &mut Ident) {
                if i.ctxt == self.free || i.ctxt == self.top {
                    if let Some(r) = self.refs.get(i.sym.as_str()) {
                        i.sym = r.sym.clone();
                        i.ctxt = r.ctxt;
                    } else {
                        i.ctxt = if i.ctxt == self.free { self.to_free } else { self.to_top };
                    }
                }
                i.span = DUMMY_SP;
            }
            fn visit_mut_span(&mut self, s: &mut Span) {
                *s = DUMMY_SP;
            }
        }
        let free = SyntaxContext::empty().apply_mark(unresolved);
        let topc = SyntaxContext::empty().apply_mark(top);
        m.visit_mut_with(&mut Remap { free, top: topc, to_free: self.frees[module], to_top: self.tops[module], refs: &self.refs });
        m.body
    }

    /// The members of a snippet `class { … }`.
    fn members(&self, module: usize, body: &str) -> Vec<ClassMember> {
        let items = self.snippet(module, &format!("(class {{ {body} }});"));
        let Some(ModuleItem::Stmt(Stmt::Expr(es))) = items.into_iter().next() else { unreachable!() };
        let mut e = *es.expr;
        while let Expr::Paren(p) = e {
            e = *p.expr;
        }
        let Expr::Class(c) = e else { unreachable!() };
        c.class.body
    }

    /// Everything generated, into the modules.
    fn finish(mut self, graph: &mut ModuleGraph, model: &Model) {
        // The value types' functions, in their modules.
        let mut i = 0;
        while i < self.from.len() {
            let v = self.from[i];
            let t = &model.vtypes[&v];
            let text = if t.like_ctor {
                format!("function __F{p}(v) {{ return v instanceof __V{p} ? v : new __V{p}(v); }}", p = v.0)
            } else {
                let mut stmts = String::new();
                let mut vals = Vec::new();
                for (j, (f, k)) in t.fields.iter().enumerate() {
                    match k {
                        VKind::Num(_) => vals.push(format!("v.{f}")),
                        VKind::Owned(w) => {
                            stmts += &format!("const w{j} = __F{}(v.{f}); ", w.0);
                            for l in &model.vtypes[w].leaves {
                                vals.push(format!("w{j}.{}", l.suffix));
                            }
                        }
                    }
                }
                let make = self.make_text(model, v, &vals);
                format!("function __F{p}(v) {{ if (v instanceof __V{p}) return v; {stmts}return {make}; }}", p = v.0)
            };
            let items = self.snippet(t.module, &text);
            graph.modules[t.module].module.body.extend(items);
            i += 1;
        }
        let mut j = 0;
        while j < self.make.len() {
            let v = self.make[j];
            let t = &model.vtypes[&v];
            let params: Vec<String> = (0..t.leaves.len()).map(|i| format!("a{i}")).collect();
            let stores: String = t.leaves.iter().enumerate().map(|(i, l)| format!("o.{} = a{i}; ", l.suffix)).collect();
            let text = format!("function __M{p}({}) {{ const o = Object.create(__V{p}.prototype); {stores}return o; }}", params.join(", "), p = v.0);
            let items = self.snippet(t.module, &text);
            graph.modules[t.module].module.body.extend(items);
            j += 1;
        }
        // chisel's helpers, in the entry module.
        let text: String = HELPERS.iter().filter(|(n, _, _)| self.helpers.contains(n)).map(|(_, t, _)| format!("{t}\n")).collect();
        if !text.is_empty() {
            let items = self.snippet(self.entry, &text);
            graph.modules[self.entry].module.body.extend(items);
        }
        // Data and temps, first in their modules.
        for (mid, m) in graph.modules.iter_mut().enumerate() {
            let mut first = Vec::new();
            if let Some(lets) = self.lets.remove(&mid) {
                first.push(ModuleItem::Stmt(var_decl(VarDeclKind::Let, lets.into_iter().map(|i| (i, None)).collect())));
            }
            if let Some(consts) = self.consts.remove(&mid) {
                for (id, v) in consts {
                    first.push(ModuleItem::Stmt(var_decl(VarDeclKind::Const, vec![(id, Some(v))])));
                }
            }
            if !first.is_empty() {
                m.module.body.splice(0..0, first);
            }
        }
    }
}

// ---- the sites -----------------------------------------------------------------------------------

/// Takes the object `d` members below the member expression `e` (`d` ≥ 1).
fn take_below(e: &mut Expr, d: usize) -> Expr {
    match e {
        Expr::Paren(p) => take_below(&mut p.expr, d),
        Expr::Member(m) => take_below_m(m, d),
        _ => unreachable!("a member chain"),
    }
}

fn take_below_m(m: &mut MemberExpr, d: usize) -> Expr {
    if d == 1 {
        return *m.obj.take();
    }
    take_below(&mut m.obj, d - 1)
}

fn below_m(m: &MemberExpr, d: usize) -> &Expr {
    below(&m.obj, d - 1)
}

struct Rw<'a, 'm, 'g> {
    k: Know<'m>,
    m: &'m Model,
    gen: &'a mut Gen<'g>,
    module: usize,
    path: String,
    /// The temps of each function being visited (the first: the module's).
    frames: Vec<Vec<Ident>>,
    pending_this: Option<Option<BytePos>>,
    stats: &'a mut Stats,
    errors: &'a mut Vec<String>,
    vocab: &'a CompWrite,
}

impl Rw<'_, '_, '_> {
    fn temp(&mut self) -> Ident {
        if self.frames.len() <= 1 {
            return self.gen.module_let(self.module);
        }
        let t = fresh("v");
        self.frames.last_mut().unwrap().push(t.clone());
        t
    }

    fn at(&self, pos: BytePos) -> String {
        if pos.is_dummy() {
            return self.path.clone();
        }
        let loc = self.gen.cm.lookup_char_pos(pos);
        format!("{}:{}:{}", self.path, loc.line, loc.col.0 + 1)
    }

    fn known(&mut self, what: &'static str) {
        *self.stats.known.entry(what).or_default() += 1;
    }

    fn unknown(&mut self, what: &'static str) {
        *self.stats.unknown.entry(what).or_default() += 1;
    }

    /// The owner as an expression that may be read again: itself when inert, else a temp it is
    /// assigned to (the assignment first in `pre`).
    fn hold(&mut self, owner: Expr, inert: bool, pre: &mut Vec<Expr>) -> Expr {
        if inert {
            return owner;
        }
        let t = self.temp();
        pre.push(set_ident(&t, owner));
        Expr::Ident(t)
    }

    /// The path's array of names (`["ray", "origin", "x"]`), a constant of the module.
    fn path_array(&mut self, steps: &[Atom]) -> Expr {
        let arr = Expr::Array(ArrayLit { span: DUMMY_SP, elems: steps.iter().map(|s| Some(ExprOrSpread { spread: None, expr: Box::new(str_lit(s)) })).collect() });
        Expr::Ident(self.gen.module_const(self.module, "__chisel_p", arr))
    }

    /// `__chisel_vr(o, k, p, c)` / `__chisel_vrp(o, k, P)`.
    fn helper_read(&mut self, o: Expr, hit: &PathHit) -> Expr {
        self.gen.keys.insert(Atom::from(hit.key()));
        let k = str_lit(&hit.key());
        if hit.steps.len() == 2 {
            let h = self.gen.helper("__chisel_vr");
            call(h, vec![o, k, str_lit(&hit.steps[0]), str_lit(&hit.steps[1])], DUMMY_SP)
        } else {
            let p = self.path_array(&hit.steps);
            let h = self.gen.helper("__chisel_vrp");
            call(h, vec![o, k, p], DUMMY_SP)
        }
    }

    fn helper_write(&mut self, o: Expr, hit: &PathHit, v: Expr) -> Expr {
        self.gen.keys.insert(Atom::from(hit.key()));
        let k = str_lit(&hit.key());
        if hit.steps.len() == 2 {
            let h = self.gen.helper("__chisel_vw");
            call(h, vec![o, k, str_lit(&hit.steps[0]), str_lit(&hit.steps[1]), v], DUMMY_SP)
        } else {
            let p = self.path_array(&hit.steps);
            let h = self.gen.helper("__chisel_vwp");
            call(h, vec![o, k, p, v], DUMMY_SP)
        }
    }

    /// The copy of the value at the end of a known path, made in place from the owner's numbers.
    fn copy_of(&mut self, owner: &Expr, hit: &PathHit) -> Expr {
        let v = hit.value.unwrap();
        let prefix = hit.key();
        let vals: Vec<Expr> = self.m.vtypes[&v].leaves.iter().map(|l| member(owner.clone(), &flat(&prefix, &l.suffix), DUMMY_SP)).collect();
        self.gen.make_expr(self.m, v, vals)
    }

    /// The stores of a value type's instance `t` into the owner's flat fields at the path.
    fn stores(&self, owner: &Expr, hit: &PathHit, t: &Ident) -> Vec<Expr> {
        let v = hit.value.unwrap();
        let prefix = hit.key();
        self.m.vtypes[&v].leaves.iter().map(|l| set_member(owner.clone(), &flat(&prefix, &l.suffix), member(Expr::Ident(t.clone()), &l.suffix, DUMMY_SP))).collect()
    }

    fn on_read(&mut self, e: &mut Expr) -> bool {
        let Expr::Member(m) = &*e else { return false };
        let Some(hit) = self.k.path(m) else { return false };
        if hit.past != 0 {
            return false;
        }
        let span = m.span;
        let inert = self.k.inert(below_m(m, hit.owner_depth));
        if hit.leaf {
            let mut owner = take_below(e, hit.owner_depth);
            self.visit_mut_expr(&mut owner);
            if hit.known {
                *e = member(owner, &hit.key(), span);
                if hit.native {
                    self.gen.keys.insert(Atom::from(hit.key()));
                }
                self.known(if hit.native { "native component read" } else { "component read" });
            } else {
                *e = self.by_name_read(owner, inert, &hit);
                self.unknown("component read");
            }
            return true;
        }
        if hit.known && !hit.native && hit.value.is_some() && self.k.inert(below_m(m, hit.owner_depth)) {
            let mut owner = take_below(e, hit.owner_depth);
            self.visit_mut_expr(&mut owner);
            *e = self.copy_of(&owner, &hit);
            self.known("value read, copied in place");
            return true;
        }
        if hit.known && !hit.native {
            self.known("value read through the getter");
        }
        false
    }

    fn on_assign(&mut self, e: &mut Expr) -> bool {
        let Expr::Assign(a) = &*e else { return false };
        let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left else { return false };
        let Some(hit) = self.k.path(m) else { return false };
        if hit.past != 0 {
            return false;
        }
        let op = a.op;
        let inert = self.k.inert(below_m(m, hit.owner_depth));
        let rhs_vt = self.k.vt_of(&a.right);
        let Expr::Assign(a) = e else { unreachable!() };
        let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &mut a.left else { unreachable!() };
        if hit.leaf {
            let span = m.span;
            let mut owner = take_below_m(m, hit.owner_depth);
            self.visit_mut_expr(&mut owner);
            a.right.visit_mut_with(self);
            if hit.known {
                let Expr::Member(flat_m) = member(owner, &hit.key(), span) else { unreachable!() };
                a.left = AssignTarget::Simple(SimpleAssignTarget::Member(flat_m));
                if hit.native {
                    self.gen.keys.insert(Atom::from(hit.key()));
                }
                self.known(if hit.native { "native component write" } else { "component write" });
                return true;
            }
            let rhs = *a.right.take();
            *e = self.unknown_assign(owner, inert, &hit, op, rhs);
            self.unknown("component write");
            return true;
        }
        // A value written: a nested one (`seg.ray.origin = v`) stores its numbers; the field
        // itself goes through its setter.
        if hit.known && !hit.native && op == AssignOp::Assign && hit.steps.len() > 1 {
            let v = hit.value.unwrap();
            let mut owner = take_below_m(m, hit.owner_depth);
            self.visit_mut_expr(&mut owner);
            a.right.visit_mut_with(self);
            let rhs = *a.right.take();
            let mut parts = Vec::new();
            let o = self.hold(owner, inert, &mut parts);
            let t = self.temp();
            parts.push(set_ident(&t, rhs));
            let s = if rhs_vt == Some(v) {
                t.clone()
            } else {
                let s = self.temp();
                let from = self.gen.from(self.m, v);
                parts.push(set_ident(&s, call(Expr::Ident(from), vec![Expr::Ident(t.clone())], DUMMY_SP)));
                s
            };
            parts.extend(self.stores(&o, &hit, &s));
            parts.push(Expr::Ident(t));
            *e = seq(parts);
            self.known("nested value write");
            return true;
        }
        false
    }

    /// A whole value written to a native owner's prop as a literal, the value of the write not used
    /// (the caller's: [`Rw::discarded`]): `o.p = [a, b, c]` → `o._writeVec("p", a, b, c)` where the
    /// owner's class is known and has the hook, `"p$xyz" in o ? o.p$xyz(a, b, c) : o.p = [a, b, c]`
    /// where it is seen by name (`p$xyz`: the method each owner of `p` with the hook and those
    /// components gets). Anything else is left to the other rules (false).
    fn on_whole(&mut self, e: &mut Expr) -> bool {
        if self.vocab.whole.is_empty() {
            return false;
        }
        let Expr::Assign(a) = &*e else { return false };
        if a.op != AssignOp::Assign {
            return false;
        }
        let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left else { return false };
        let Some(hit) = self.k.path(m) else { return false };
        if hit.past != 0 || hit.leaf || hit.steps.len() != 1 || hit.owner_depth != 1 {
            return false;
        }
        let prop = hit.steps[0].clone();
        let owner_e = below_m(m, 1);
        // Where the source names the property: the place of the call written for it.
        let named = match &m.prop {
            MemberProp::Ident(i) => i.span,
            _ => DUMMY_SP,
        };
        let mut hook = None;
        // The property's own whole-value method, where the owner's class declares one.
        let mut own: Option<(String, BytePos)> = None;
        // The owner's components and where each comes from in the literal.
        let (comps, idx) = if hit.known {
            if !hit.native {
                return false;
            }
            let Cls::Known(c) = self.k.class_of(owner_e) else { return false };
            let Some(Own::Native { comps, .. }) = self.m.own(c, &prop) else { return false };
            if !self.m.whole_hook(c) {
                return false;
            }
            let Some(idx) = self.whole_shape(&a.right, comps) else { return false };
            hook = self.m.whole_fn(c, &self.vocab.whole);
            let k = flat(&prop, &joined(comps));
            own = self.m.method_fn(c, &k).map(|f| (k, f));
            (comps.clone(), idx)
        } else {
            // By name: the one set of components among the owners with the hook that the literal
            // gives (two that it could give would be two tests), and no component of an owner of
            // the name spelled like the method (`p$xy` an accessor elsewhere).
            if makes_function(&a.right) {
                return false;
            }
            let info = &self.m.names[&prop];
            let mut found = None;
            for comps in &info.wholes {
                if let Some(idx) = self.whole_shape(&a.right, comps) {
                    if found.is_some() {
                        return false;
                    }
                    found = Some((comps.clone(), idx));
                }
            }
            let Some(found) = found else { return false };
            if info.leaves.contains(&vec![Atom::from(joined(&found.0).as_str())]) {
                return false;
            }
            found
        };
        let inert = self.k.inert(owner_e);
        let span = a.span;
        let Expr::Assign(a) = e else { unreachable!() };
        let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &mut a.left else { unreachable!() };
        let mut owner = take_below_m(m, 1);
        self.visit_mut_expr(&mut owner);
        a.right.visit_mut_with(self);
        let rhs = *a.right.take();
        let parts = rhs_parts(&rhs);
        let vals: Vec<Expr> = idx.iter().map(|j| parts[*j].clone()).collect();
        if let (true, Some((k, f))) = (hit.known, &own) {
            // The class's own method of this property: the numbers and nothing else (no name
            // passed, no choice made at run time), at the property's place, its target named.
            let callee = Expr::Member(MemberExpr { span: DUMMY_SP, obj: paren(owner), prop: MemberProp::Ident(IdentName::new(Atom::from(k.as_str()), named)) });
            if !named.lo.is_dummy() {
                self.gen.whole_targets.push((named.lo, *f));
            }
            *e = call(callee, vals, span);
            self.known("native whole-value write");
            return true;
        }
        if hit.known {
            let mut args = vec![str_lit(&prop)];
            args.extend(vals);
            // The hook's name stands where the property's did: a site with a place, so the hook's
            // function can be named its target (a back end may write a short hook into the caller).
            let callee = Expr::Member(MemberExpr { span: DUMMY_SP, obj: paren(owner), prop: MemberProp::Ident(IdentName::new(Atom::from(self.vocab.whole.as_str()), named)) });
            if let Some(f) = hook.filter(|_| !named.lo.is_dummy()) {
                self.gen.whole_targets.push((named.lo, f));
            }
            *e = call(callee, args, span);
            self.known("native whole-value write");
            return true;
        }
        let k = flat(&prop, &joined(&comps));
        self.gen.keys.insert(Atom::from(k.as_str()));
        let mut seq_parts = Vec::new();
        let o = self.hold(owner, inert, &mut seq_parts);
        let test = bin(str_lit(&k), BinaryOp::In, o.clone());
        let cons = call(member(o.clone(), &k, DUMMY_SP), vals, span);
        let alt = set_member(o, &prop, rhs);
        seq_parts.push(Expr::Cond(CondExpr { span: DUMMY_SP, test: paren(test), cons: Box::new(cons), alt: paren(alt) }));
        *e = seq(seq_parts);
        self.unknown("whole-value write");
        true
    }

    /// Where each of `comps` comes from in a whole value written as a literal: the index of its
    /// expression among the literal's own in the source's order ([`rhs_parts`]). A 3- (2-, …)
    /// element array with no spread and no hole; an object literal with exactly the components as
    /// plain properties; `new V(…)` of a value type `V` the constructor of which stores its numbers
    /// (`Make::Rebuild`), its leaves the components, each argument a number ([`Rw::numeric`]: other
    /// values take another path through its constructor). Components passed in another order than
    /// the source's must be quiet.
    fn whole_shape(&self, rhs: &Expr, comps: &[Atom]) -> Option<Vec<usize>> {
        let n = comps.len();
        let idx: Vec<usize> = match unparen(rhs) {
            Expr::Array(arr) => {
                if arr.elems.len() != n || !arr.elems.iter().all(|e| matches!(e, Some(ExprOrSpread { spread: None, .. }))) {
                    return None;
                }
                (0..n).collect()
            }
            Expr::Object(o) => {
                if o.props.len() != n {
                    return None;
                }
                let mut idx = vec![usize::MAX; n];
                for (j, p) in o.props.iter().enumerate() {
                    let PropOrSpread::Prop(p) = p else { return None };
                    let name = match &**p {
                        Prop::Shorthand(i) => i.sym.clone(),
                        Prop::KeyValue(kv) => match &kv.key {
                            PropName::Ident(i) => i.sym.clone(),
                            PropName::Str(s) => Atom::from(s.value.as_str()?),
                            _ => return None,
                        },
                        _ => return None,
                    };
                    let i = comps.iter().position(|c| *c == name)?;
                    if idx[i] != usize::MAX {
                        return None;
                    }
                    idx[i] = j;
                }
                idx
            }
            Expr::New(nw) => {
                let Expr::Ident(c) = unparen(&nw.callee) else { return None };
                let t = self.m.vtypes.get(self.m.class_by_key.get(&key(c))?)?;
                let Make::Rebuild(order) = &t.make else { return None };
                let args = nw.args.as_deref().unwrap_or(&[]);
                if args.len() != n || order.len() != n || !args.iter().all(|a| a.spread.is_none() && self.numeric(&a.expr)) {
                    return None;
                }
                let mut idx = vec![usize::MAX; n];
                for (j, leaf) in order.iter().enumerate() {
                    let i = comps.iter().position(|c| c.as_str() == t.leaves[*leaf].suffix)?;
                    idx[i] = j;
                }
                if idx.contains(&usize::MAX) {
                    return None;
                }
                idx
            }
            _ => return None,
        };
        if !idx.windows(2).all(|w| w[0] < w[1]) && !rhs_parts(rhs).iter().all(quiet) {
            return None;
        }
        Some(idx)
    }

    /// Whether `e` gives a number (or throws), by its form or its declared type: a number literal,
    /// arithmetic whose operands make it a number, a binding, a field or a getter declared a number,
    /// a call of a `Math` function (the global).
    fn numeric(&self, e: &Expr) -> bool {
        let number = |t: Option<Ty>| {
            t.is_some_and(|t| {
                let v = self.k.ty.view(&t);
                v.num && !v.any && !v.str && !v.nil && !v.other && !v.map && v.classes.is_empty() && v.objects.is_empty() && v.arrays.is_empty() && v.typed.is_empty()
            })
        };
        match unparen(e) {
            Expr::Lit(Lit::Num(_)) => true,
            Expr::Unary(u) => match u.op {
                UnaryOp::Plus => true,
                UnaryOp::Minus | UnaryOp::Tilde => self.numeric(&u.arg),
                _ => false,
            },
            Expr::Bin(b) => match b.op {
                BinaryOp::Add => self.numeric(&b.left) && self.numeric(&b.right),
                BinaryOp::ZeroFillRShift => true,
                BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::Exp | BinaryOp::BitOr | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::LShift | BinaryOp::RShift => {
                    self.numeric(&b.left) || self.numeric(&b.right)
                }
                _ => false,
            },
            Expr::Cond(c) => self.numeric(&c.cons) && self.numeric(&c.alt),
            Expr::Ident(i) => number(self.k.b.decl.get(&key(i)).and_then(|at| self.k.ty.binding(*at))),
            Expr::Member(m) => {
                let MemberProp::Ident(name) = &m.prop else { return false };
                let Cls::Known(c) = self.k.class_of(&m.obj) else { return false };
                number(self.k.field_type(c, &name.sym).or_else(|| self.m.method_pos(c, &name.sym, true).and_then(|g| self.k.ty.result(g))))
            }
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return false };
                let Expr::Member(m) = unparen(callee) else { return false };
                matches!(unparen(&m.obj), Expr::Ident(g) if g.sym == "Math" && g.ctxt == self.gen.frees[self.module]) && matches!(m.prop, MemberProp::Ident(_))
            }
            _ => false,
        }
    }

    /// An expression whose value is discarded (an expression statement, a comma operand but the
    /// last, a `for` head's initialiser or update): a whole-value write there may be a call.
    fn discarded(&mut self, e: &mut Expr) {
        match e {
            Expr::Paren(p) => self.discarded(&mut p.expr),
            Expr::Seq(s) => {
                for x in s.exprs.iter_mut() {
                    self.discarded(x);
                }
            }
            _ => {
                if !self.on_whole(e) {
                    self.visit_mut_expr(e);
                }
            }
        }
    }

    /// The test of an owner seen by name: `"pos$x" in o` (a native owner's accessor, chisel's own
    /// field).
    fn has_key(&mut self, o: &Expr, hit: &PathHit) -> Expr {
        self.gen.keys.insert(Atom::from(hit.key()));
        bin(str_lit(&hit.key()), BinaryOp::In, o.clone())
    }

    /// The owner's flat field `o.pos$x`, and `o.pos.x` as the source writes it.
    fn by_name_targets(&self, o: &Expr, hit: &PathHit) -> (MemberExpr, MemberExpr) {
        let Expr::Member(src) = self.chain(o.clone(), &hit.steps) else { unreachable!() };
        let Expr::Member(flat) = member(o.clone(), &hit.key(), DUMMY_SP) else { unreachable!() };
        (flat, src)
    }

    /// A component read, the owner unknown: `"pos$x" in o ? o.pos$x : o.pos.x`.
    fn by_name_read(&mut self, owner: Expr, inert: bool, hit: &PathHit) -> Expr {
        let mut parts = Vec::new();
        let o = self.hold(owner, inert, &mut parts);
        let test = self.has_key(&o, hit);
        let (flat, src) = self.by_name_targets(&o, hit);
        parts.push(Expr::Cond(CondExpr { span: DUMMY_SP, test: paren(test), cons: Box::new(Expr::Member(flat)), alt: Box::new(Expr::Member(src)) }));
        seq(parts)
    }

    /// `E.f.c op= v` with the owner unknown.
    fn unknown_assign(&mut self, owner: Expr, inert: bool, hit: &PathHit, op: AssignOp, rhs: Expr) -> Expr {
        // `"pos$x" in o ? o.pos$x op= v : o.pos.x op= v`: each branch is the source's own order (the
        // value is written in both, one of which runs), but for a value that makes a function (two
        // of one would be two places): the helpers then.
        if !makes_function(&rhs) {
            let mut parts = Vec::new();
            let o = self.hold(owner, inert, &mut parts);
            let test = self.has_key(&o, hit);
            let (flat, src) = self.by_name_targets(&o, hit);
            let w = |t: MemberExpr, v: Expr| Expr::Assign(AssignExpr { span: DUMMY_SP, op, left: AssignTarget::Simple(SimpleAssignTarget::Member(t)), right: Box::new(v) });
            parts.push(Expr::Cond(CondExpr { span: DUMMY_SP, test: paren(test), cons: paren(w(flat, rhs.clone())), alt: paren(w(src, rhs)) }));
            return seq(parts);
        }
        if op == AssignOp::Assign {
            return self.helper_write(owner, hit, rhs);
        }
        let mut parts = Vec::new();
        let o = self.hold(owner, inert, &mut parts);
        let read = self.helper_read(o.clone(), hit);
        let value = match op {
            AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => {
                let w = self.helper_write(o, hit, rhs);
                let lop = match op {
                    AssignOp::AndAssign => BinaryOp::LogicalAnd,
                    AssignOp::OrAssign => BinaryOp::LogicalOr,
                    _ => BinaryOp::NullishCoalescing,
                };
                parts.push(bin(read, lop, w));
                return seq(parts);
            }
            op => bin(read, op.to_update().expect("an arithmetic assignment"), rhs),
        };
        parts.push(self.helper_write(o, hit, value));
        seq(parts)
    }

    fn on_update(&mut self, e: &mut Expr) -> bool {
        let Expr::Update(u) = &*e else { return false };
        let Expr::Member(m) = unparen(&u.arg) else { return false };
        let Some(hit) = self.k.path(m) else { return false };
        if hit.past != 0 || !hit.leaf {
            return false;
        }
        let inert = self.k.inert(below_m(m, hit.owner_depth));
        let span = m.span;
        let Expr::Update(u) = e else { unreachable!() };
        let mut owner = take_below(&mut u.arg, hit.owner_depth);
        self.visit_mut_expr(&mut owner);
        if hit.known {
            *u.arg = member(owner, &hit.key(), span);
            if hit.native {
                self.gen.keys.insert(Atom::from(hit.key()));
            }
            self.known(if hit.native { "native component write" } else { "component write" });
            return true;
        }
        // `"pos$x" in o ? o.pos$x++ : o.pos.x++`.
        let (op, prefix) = (u.op, u.prefix);
        let mut parts = Vec::new();
        let o = self.hold(owner, inert, &mut parts);
        let test = self.has_key(&o, &hit);
        let (flat, src) = self.by_name_targets(&o, &hit);
        let up = |t: MemberExpr| Expr::Update(UpdateExpr { span: DUMMY_SP, op, prefix, arg: Box::new(Expr::Member(t)) });
        parts.push(Expr::Cond(CondExpr { span: DUMMY_SP, test: paren(test), cons: Box::new(up(flat)), alt: Box::new(up(src)) }));
        *e = seq(parts);
        self.unknown("component write");
        true
    }

    /// A method that writes its `this` called on an owned value: on a copy, stored back.
    fn on_call(&mut self, e: &mut Expr) -> bool {
        let Expr::Call(c) = &*e else { return false };
        let Callee::Expr(callee) = &c.callee else { return false };
        let Expr::Member(cm) = unparen(callee) else { return false };
        let MemberProp::Ident(mname) = &cm.prop else { return false };
        let Some(hit) = self.k.path(cm) else { return false };
        if hit.past != 1 || hit.leaf {
            return false;
        }
        let method = mname.sym.clone();
        let mutating = match (hit.known, hit.value) {
            (true, Some(v)) => self.m.vtypes[&v].mutating.contains(&method),
            (true, None) => false,
            (false, Some(v)) => self.m.names[&hit.steps[0]].first.len() == 1 && self.m.vtypes[&v].mutating.contains(&method),
            // The name owned with values of more than one type: on the name's own value (stored
            // back through its setter), a method that writes any of them.
            (false, None) => {
                let info = &self.m.names[&hit.steps[0]];
                hit.steps.len() == 1 && info.first.len() == 1 && info.values.get(&[][..]).is_some_and(|vs| vs.iter().any(|v| self.m.vtypes[v].mutating.contains(&method)))
            }
        };
        if !mutating {
            return false;
        }
        let inert = self.k.inert(below_m(cm, hit.owner_depth));
        let quiet_args = c.args.iter().all(|a| a.spread.is_none() && quiet(&a.expr));
        let Expr::Call(c) = e else { unreachable!() };
        let span = c.span;
        let Callee::Expr(callee) = &mut c.callee else { unreachable!() };
        let mut owner = take_below(callee, hit.owner_depth);
        self.visit_mut_expr(&mut owner);
        let mut args = std::mem::take(&mut c.args);
        for a in args.iter_mut() {
            a.visit_mut_with(self);
        }
        let mut parts = Vec::new();
        let o = self.hold(owner, inert, &mut parts);
        let t = self.temp();
        let r = self.temp();
        let f = hit.steps[0].clone();
        if hit.known && !hit.native {
            // The arguments first (a copy taken after them sees what they wrote).
            if !quiet_args {
                for a in args.iter_mut() {
                    let at = self.temp();
                    parts.push(set_ident(&at, *a.expr.take()));
                    a.expr = Box::new(Expr::Ident(at));
                }
            }
            let copy = self.copy_of(&o, &hit);
            parts.push(set_ident(&t, copy));
            parts.push(set_ident(&r, Expr::Call(CallExpr { span, ctxt: SyntaxContext::empty(), callee: Callee::Expr(Box::new(member(Expr::Ident(t.clone()), &method, DUMMY_SP))), args, type_args: None })));
            parts.extend(self.stores(&o, &hit, &t));
            self.known("method that writes its value, on a copy stored back");
        } else {
            // As the source reads it (on an owner, the getters give a copy), then stored back where
            // the object is an owner (a nested value by its flat fields).
            parts.push(set_ident(&t, self.chain(o.clone(), &hit.steps)));
            parts.push(set_ident(&r, Expr::Call(CallExpr { span, ctxt: SyntaxContext::empty(), callee: Callee::Expr(Box::new(member(Expr::Ident(t.clone()), &method, DUMMY_SP))), args, type_args: None })));
            if hit.known {
                parts.push(set_member(o.clone(), &f, Expr::Ident(t.clone())));
                self.known("method that writes its value, on a copy stored back");
            } else {
                let store = if hit.steps.len() == 1 { set_member(o.clone(), &f, Expr::Ident(t.clone())) } else { seq(self.stores(&o, &hit, &t)) };
                let first = self.m.names[&f].first.iter().next().unwrap().clone();
                self.gen.keys.insert(Atom::from(first.as_str()));
                parts.push(bin(bin(str_lit(&first), BinaryOp::In, o), BinaryOp::LogicalAnd, store));
                self.unknown("method that writes its value");
            }
        }
        parts.push(Expr::Ident(r));
        *e = seq(parts);
        true
    }

    /// `o.a.b…` as the source reads it.
    fn chain(&self, o: Expr, steps: &[Atom]) -> Expr {
        steps.iter().fold(o, |e, s| member(e, s, DUMMY_SP))
    }

    fn on_delete(&mut self, e: &mut Expr) -> bool {
        let Expr::Unary(u) = &*e else { return false };
        let Expr::Member(m) = unparen(&u.arg) else { return false };
        if let Some(hit) = self.k.path(m) {
            if hit.known && hit.past == 0 {
                let at = self.at(m.span.lo);
                self.errors.push(format!("{at}: an owned value's part cannot be deleted (`values.rs`)"));
                return true;
            }
        }
        false
    }

    /// A statement that writes an owned value or calls a method that writes it, inside a function
    /// and on an owner read without effect: statements of its own (a temp the struct inliner can
    /// dissolve).
    fn expand(&mut self, s: &mut Stmt) -> Option<Vec<Stmt>> {
        if self.frames.len() <= 1 {
            return None;
        }
        let Stmt::Expr(es) = s else { return None };
        match unparen(&es.expr) {
            Expr::Assign(a) if a.op == AssignOp::Assign => {
                let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left else { return None };
                let hit = self.k.path(m)?;
                if hit.past != 0 || hit.leaf || !hit.known || hit.native || !self.k.inert(below_m(m, hit.owner_depth)) {
                    return None;
                }
                let v = hit.value?;
                let direct = self.k.vt_of(&a.right) == Some(v);
                let owner = below_m(m, hit.owner_depth).clone();
                let mut rhs = (*a.right).clone();
                rhs.visit_mut_with(self);
                let t = fresh("v");
                let init = if direct {
                    rhs
                } else {
                    let from = self.gen.from(self.m, v);
                    call(Expr::Ident(from), vec![rhs], DUMMY_SP)
                };
                let mut out = vec![var_decl(VarDeclKind::Const, vec![(t.clone(), Some(init))])];
                out.extend(self.stores(&owner, &hit, &t).into_iter().map(expr_stmt));
                self.known("value write, stored in place");
                Some(out)
            }
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else { return None };
                let Expr::Member(cm) = unparen(callee) else { return None };
                let MemberProp::Ident(mname) = &cm.prop else { return None };
                let hit = self.k.path(cm)?;
                if hit.past != 1 || hit.leaf || !hit.known || hit.native {
                    return None;
                }
                let v = hit.value?;
                let owner_e = below_m(cm, hit.owner_depth);
                if !self.m.vtypes[&v].mutating.contains(&mname.sym) || !self.k.inert(owner_e) || !c.args.iter().all(|a| a.spread.is_none() && quiet(&a.expr)) {
                    return None;
                }
                let owner = owner_e.clone();
                let mut args = c.args.clone();
                for a in args.iter_mut() {
                    a.visit_mut_with(self);
                }
                let t = fresh("v");
                let copy = self.copy_of(&owner, &hit);
                let mut out = vec![var_decl(VarDeclKind::Const, vec![(t.clone(), Some(copy))])];
                out.push(expr_stmt(Expr::Call(CallExpr { span: c.span, ctxt: SyntaxContext::empty(), callee: Callee::Expr(Box::new(member(Expr::Ident(t.clone()), &mname.sym, DUMMY_SP))), args, type_args: None })));
                out.extend(self.stores(&owner, &hit, &t).into_iter().map(expr_stmt));
                self.known("method that writes its value, on a copy stored back");
                Some(out)
            }
            _ => None,
        }
    }

    /// Puts a frame's temps first in a body.
    fn declare(stmts: &mut Vec<Stmt>, temps: Vec<Ident>) {
        if temps.is_empty() {
            return;
        }
        let at = stmts.iter().take_while(|s| matches!(s, Stmt::Expr(ExprStmt { expr, .. }) if matches!(&**expr, Expr::Lit(Lit::Str(_))))).count();
        stmts.insert(at, var_decl(VarDeclKind::Let, temps.into_iter().map(|t| (t, None)).collect()));
    }

    // ---- the classes ----

    fn xform(&mut self, c: &mut Class) {
        let pos = c.span.lo;
        let Some(ast) = self.m.classes.get(&pos) else { return };
        if ast.hook {
            let list = self.vocab.list.as_str();
            c.body.retain(|mem| !matches!(mem, ClassMember::ClassProp(p) if p.is_static && matches!(&p.key, PropName::Ident(n) if n.sym == list)));
        }
        let Some(list) = self.m.owned.get(&pos) else { return };
        let module = self.module;
        let mut body = Vec::with_capacity(c.body.len() + list.len() * 4);
        let mut accessors = String::new();
        let mut own_gen = false;
        for mem in std::mem::take(&mut c.body) {
            let ClassMember::ClassProp(p) = &mem else {
                body.push(mem);
                continue;
            };
            let (false, PropName::Ident(n)) = (p.is_static, &p.key) else {
                body.push(mem);
                continue;
            };
            let Some((_, Own::Gen(v))) = list.iter().find(|(f, _)| *f == n.sym) else {
                body.push(mem);
                continue;
            };
            own_gen = true;
            let (f, v, span) = (n.sym.clone(), *v, p.span);
            let t = &self.m.vtypes[&v];
            let keys: Vec<String> = t.leaves.iter().map(|l| flat(&f, &l.suffix)).collect();
            self.stats.owned_fields += 1;
            self.stats.flat_fields += keys.len();
            let init: Option<Expr> = match p.value.as_deref() {
                Some(e) => Some(e.clone()),
                None if ast.ctor_assigns.contains(&f) => None,
                None if t.no_arg => Some(new_expr(Expr::Ident(self.gen.refs[&format!("__V{}", v.0)].clone()), vec![])),
                None => {
                    let at = self.at(span.lo);
                    self.errors.push(format!(
                        "{at}: `{f}` is a `{name}` its object owns (`values.rs`), with no initialiser, which the constructor does not assign, and `new {name}()` takes arguments: give it an initialiser",
                        name = t.name
                    ));
                    None
                }
            };
            match init {
                // Assigned by the constructor: a number from the start (an engine that tracks a
                // field's representation keeps a double one a double, `undefined` first would make
                // it a reference to a boxed number on every write); the source read `undefined.x`,
                // which threw, before the assignment.
                None => {
                    for k in &keys {
                        body.push(class_prop(k, Some(num(0.0)), span));
                    }
                }
                Some(init) => match self.literal_leaves(v, &init) {
                    Some(vals) => {
                        for (k, val) in keys.iter().zip(vals) {
                            body.push(class_prop(k, Some(num(val)), span));
                        }
                    }
                    None => {
                        let x = if self.k.vt_of(&init) == Some(v) {
                            init
                        } else {
                            let from = self.gen.from(self.m, v);
                            call(Expr::Ident(from), vec![init], DUMMY_SP)
                        };
                        let tmp = self.gen.field_temp(module);
                        for (i, (k, l)) in keys.iter().zip(&t.leaves).enumerate() {
                            let val = if i == 0 { member(set_ident(&tmp, x.clone()), &l.suffix, DUMMY_SP) } else { member(Expr::Ident(tmp.clone()), &l.suffix, DUMMY_SP) };
                            body.push(class_prop(k, Some(val), span));
                        }
                    }
                },
            }
            // The accessors.
            let getter_vals: Vec<String> = keys.iter().map(|k| format!("this.{k}")).collect();
            let make = self.gen.make_text(self.m, v, &getter_vals);
            self.gen.from(self.m, v);
            let stores: String = keys.iter().zip(&t.leaves).map(|(k, l)| format!("this.{k} = t.{}; ", l.suffix)).collect();
            accessors += &format!("get {f}() {{ return {make}; }} set {f}(v) {{ const t = __F{}(v); {stores}}} ", v.0);
        }
        // The native owners' components.
        for (p, o) in list {
            if let Own::Native { comps, .. } = o {
                let read = self.read_hook(pos);
                // Only the components the bundle names (a site, a helper's key): the rest would be
                // methods nothing calls.
                for cpt in comps.iter().filter(|c| self.gen.keys.contains(&Atom::from(flat(p, c).as_str()))) {
                    let get = if read { format!("return this.{}({:?}, {:?});", self.vocab.read, p.as_str(), cpt.as_str()) } else { format!("return this.{p}.{cpt};") };
                    accessors += &format!("get {p}${cpt}() {{ {get} }} set {p}${cpt}(v) {{ this.{}({:?}, {:?}, v); }} ", self.vocab.hook, p.as_str(), cpt.as_str());
                }
                // The whole value by name (`p$xyz(a0, a1, a2)`), where a site names it.
                let whole = flat(p, &joined(comps));
                // (Not where the class declares that method itself: it is the write already.)
                if self.m.whole_hook(pos) && self.gen.keys.contains(&Atom::from(whole.as_str())) && self.m.method_fn(pos, &whole).is_none() {
                    let params = (0..comps.len()).map(|i| format!("a{i}")).collect::<Vec<_>>().join(", ");
                    accessors += &format!("{whole}({params}) {{ this.{}({:?}, {params}); }} ", self.vocab.whole, p.as_str());
                }
                self.stats.native += 1;
            }
        }
        if own_gen && !self.m.has_tojson(pos) {
            let mut table = vec![PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
                key: PropName::Ident(IdentName::new(Atom::from("__proto__"), DUMMY_SP)),
                value: Box::new(Expr::Lit(Lit::Null(Null { span: DUMMY_SP }))),
            })))];
            for (f, v) in self.m.all_owned(pos) {
                for (i, l) in self.m.vtypes[&v].leaves.iter().enumerate() {
                    let value = if i == 0 { str_lit(&f) } else { num(0.0) };
                    let key = PropName::Str(Str { span: DUMMY_SP, value: Wtf8Atom::from(flat(&f, &l.suffix).as_str()), raw: None });
                    table.push(PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp { key, value: Box::new(value) }))));
                }
            }
            let tid = self.gen.module_const(module, "__chisel_json", Expr::Object(ObjectLit { span: DUMMY_SP, props: table }));
            self.gen.helper("__chisel_vjson");
            self.gen.refs.insert("__TABLE".into(), tid);
            accessors += "toJSON() { return __chisel_vjson(this, __TABLE); } ";
        }
        if !accessors.is_empty() {
            body.extend(self.gen.members(module, &accessors));
        }
        if own_gen {
            self.stats.owners.push(if ast.name.is_empty() { format!("(anonymous) {}", self.path) } else { ast.name.clone() });
        }
        c.body = body;
    }

    fn read_hook(&self, pos: BytePos) -> bool {
        let mut at = Some(pos);
        for _ in 0..32 {
            let Some(c) = at else { return false };
            if self.m.classes.get(&c).is_some_and(|a| a.read_hook) {
                return true;
            }
            at = self.m.base(c);
        }
        false
    }

    /// The numbers `init` stores, where it is `new V(…)` of number literals (the constructor's
    /// defaults for the rest) and `new V(numbers)` stores exactly them.
    fn literal_leaves(&self, v: BytePos, init: &Expr) -> Option<Vec<f64>> {
        let t = &self.m.vtypes[&v];
        let Make::Rebuild(order) = &t.make else { return None };
        let Expr::New(n) = unparen(init) else { return None };
        if !matches!(unparen(&n.callee), Expr::Ident(c) if key(c) == t.key) {
            return None;
        }
        let args = n.args.as_deref().unwrap_or(&[]);
        let defaults = &self.m.classes[&v].ctor_defaults;
        if args.len() > order.len() || defaults.len() < order.len() {
            return None;
        }
        let mut vals = vec![0.0; t.leaves.len()];
        for (j, leaf) in order.iter().enumerate() {
            let val = match args.get(j) {
                Some(a) if a.spread.is_none() => num_lit(&a.expr)?,
                Some(_) => return None,
                None => defaults[j]?,
            };
            vals[*leaf] = val;
        }
        Some(vals)
    }
}

impl VisitMut for Rw<'_, '_, '_> {
    fn visit_mut_module_items(&mut self, items: &mut Vec<ModuleItem>) {
        for item in items.iter_mut() {
            match item {
                ModuleItem::Stmt(s) => s.visit_mut_children_with(self),
                other => other.visit_mut_with(self),
            }
        }
    }

    fn visit_mut_stmts(&mut self, stmts: &mut Vec<Stmt>) {
        let old = std::mem::take(stmts);
        for mut s in old {
            match self.expand(&mut s) {
                Some(more) => stmts.extend(more),
                None => {
                    s.visit_mut_children_with(self);
                    stmts.push(s);
                }
            }
        }
    }

    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        if let Some(more) = self.expand(s) {
            *s = Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts: more });
            return;
        }
        s.visit_mut_children_with(self);
    }

    fn visit_mut_expr_stmt(&mut self, s: &mut ExprStmt) {
        self.discarded(&mut s.expr);
    }

    fn visit_mut_for_stmt(&mut self, f: &mut ForStmt) {
        match &mut f.init {
            Some(VarDeclOrExpr::Expr(e)) => self.discarded(e),
            other => other.visit_mut_with(self),
        }
        f.test.visit_mut_with(self);
        if let Some(u) = &mut f.update {
            self.discarded(u);
        }
        f.body.visit_mut_with(self);
    }

    fn visit_mut_expr(&mut self, e: &mut Expr) {
        let done = match e {
            // The operands but the last: their values are discarded.
            Expr::Seq(s) => {
                let last = s.exprs.len().saturating_sub(1);
                for (i, x) in s.exprs.iter_mut().enumerate() {
                    if i < last {
                        self.discarded(x);
                    } else {
                        self.visit_mut_expr(x);
                    }
                }
                true
            }
            Expr::Assign(_) => self.on_assign(e),
            Expr::Update(_) => self.on_update(e),
            Expr::Call(_) => self.on_call(e),
            Expr::Member(_) => self.on_read(e),
            Expr::Unary(u) if u.op == UnaryOp::Delete => self.on_delete(e),
            _ => false,
        };
        if !done {
            e.visit_mut_children_with(self);
        }
    }

    /// A member in a destructuring pattern or a `for` head is a write.
    fn visit_mut_pat(&mut self, p: &mut Pat) {
        if let Pat::Expr(e) = p {
            let hit = match unparen(e) {
                Expr::Member(m) => self.k.path(m).filter(|h| h.past == 0 && h.leaf),
                _ => None,
            };
            if let Some(hit) = hit {
                let span = e.span();
                let mut owner = take_below(e, hit.owner_depth);
                self.visit_mut_expr(&mut owner);
                **e = if hit.known {
                    if hit.native {
                        self.gen.keys.insert(Atom::from(hit.key()));
                    }
                    self.known("component write");
                    member(owner, &hit.key(), span)
                } else {
                    self.unknown("component write");
                    let p = self.path_array(&hit.steps);
                    self.gen.keys.insert(Atom::from(hit.key()));
                    let h = self.gen.helper("__chisel_vref");
                    member(call(h, vec![owner, str_lit(&hit.key()), p], DUMMY_SP), "v", span)
                };
                return;
            }
            // Any other member target: its object is read.
            if let Expr::Member(m) = &mut **e {
                m.obj.visit_mut_with(self);
                if let MemberProp::Computed(c) = &mut m.prop {
                    c.visit_mut_with(self);
                }
                return;
            }
        }
        p.visit_mut_children_with(self);
    }

    /// `for (const f of xs)`: `f` an element of what `xs` is declared.
    fn visit_mut_for_of_stmt(&mut self, f: &mut ForOfStmt) {
        self.k.for_of(f);
        f.visit_mut_children_with(self);
    }

    fn visit_mut_var_declarator(&mut self, d: &mut VarDeclarator) {
        if let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) {
            let k = key(&b.id);
            if !self.k.b.assigned.contains(&k) && !self.k.b.inferred.contains_key(&k) && !self.k.m.declared.bindings.contains_key(&b.id.span.lo) {
                let c = self.k.class_of(init);
                if !matches!(c, Cls::Unknown) {
                    self.k.b.inferred.insert(k, c);
                }
            }
        }
        d.visit_mut_children_with(self);
    }

    fn visit_mut_function(&mut self, f: &mut Function) {
        let this = self.pending_this.take().unwrap_or(None);
        self.k.this.push(this);
        self.frames.push(Vec::new());
        f.visit_mut_children_with(self);
        let temps = self.frames.pop().unwrap();
        self.k.this.pop();
        if let Some(b) = &mut f.body {
            Self::declare(&mut b.stmts, temps);
        }
    }

    fn visit_mut_constructor(&mut self, k: &mut Constructor) {
        self.frames.push(Vec::new());
        k.visit_mut_children_with(self);
        let temps = self.frames.pop().unwrap();
        if let Some(b) = &mut k.body {
            Self::declare(&mut b.stmts, temps);
        }
    }

    fn visit_mut_arrow_expr(&mut self, a: &mut ArrowExpr) {
        self.frames.push(Vec::new());
        a.visit_mut_children_with(self);
        let temps = self.frames.pop().unwrap();
        if temps.is_empty() {
            return;
        }
        let body = std::mem::replace(&mut *a.body, ArrowFunctionBody::Expr(Box::new(Expr::Invalid(Invalid { span: DUMMY_SP }))));
        let mut stmts = match body {
            ArrowFunctionBody::FunctionBody(b) => b.stmts,
            ArrowFunctionBody::Expr(e) => vec![Stmt::Return(ReturnStmt { span: DUMMY_SP, arg: Some(e) })],
        };
        Self::declare(&mut stmts, temps);
        *a.body = ArrowFunctionBody::FunctionBody(FunctionBody { span: DUMMY_SP, stmts });
    }

    fn visit_mut_static_block(&mut self, b: &mut StaticBlock) {
        self.k.this.push(None);
        self.frames.push(Vec::new());
        b.body.visit_mut_with(self);
        let temps = self.frames.pop().unwrap();
        self.k.this.pop();
        Self::declare(&mut b.body.stmts, temps);
    }

    fn visit_mut_class(&mut self, c: &mut Class) {
        let pos = c.span.lo;
        c.super_class.visit_mut_with(self);
        for mem in c.body.iter_mut() {
            match mem {
                ClassMember::Constructor(k) => {
                    self.k.this.push(Some(pos));
                    k.visit_mut_with(self);
                    self.k.this.pop();
                }
                ClassMember::Method(mm) => {
                    if let PropName::Computed(k) = &mut mm.key {
                        k.visit_mut_with(self);
                    }
                    self.pending_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_mut_with(self);
                }
                ClassMember::PrivateMethod(pm) => {
                    self.pending_this = Some((!pm.is_static).then_some(pos));
                    pm.function.visit_mut_with(self);
                }
                ClassMember::ClassProp(p) => {
                    if let PropName::Computed(k) = &mut p.key {
                        k.visit_mut_with(self);
                    }
                    self.k.this.push((!p.is_static).then_some(pos));
                    p.value.visit_mut_with(self);
                    self.k.this.pop();
                }
                ClassMember::PrivateProp(p) => {
                    self.k.this.push((!p.is_static).then_some(pos));
                    p.value.visit_mut_with(self);
                    self.k.this.pop();
                }
                other => other.visit_mut_with(self),
            }
        }
    }
}

/// The second pass: each class made what it owns (after every site of every module is rewritten,
/// so a native owner's accessors are the ones the bundle names).
struct Xf<'r, 'a, 'm, 'g>(&'r mut Rw<'a, 'm, 'g>);

impl VisitMut for Xf<'_, '_, '_, '_> {
    fn visit_mut_class(&mut self, c: &mut Class) {
        c.visit_mut_children_with(self);
        self.0.k.this.push(Some(c.span.lo));
        self.0.xform(c);
        self.0.k.this.pop();
    }
}

// ---- the pass ------------------------------------------------------------------------------------

/// Runs the pass over every module of `graph` (after the linker's identities are unified, before
/// `comptime`, the struct inliner and tree-shaking): `entry` is the entry module (where chisel's
/// helpers go). An error of the build (an owned field that cannot be initialised, a subclass that
/// redeclares an owned field otherwise) is `Err`.
pub fn run(graph: &mut ModuleGraph, entry: usize, vocab: &CompWrite, cm: &Lrc<SourceMap>, ships: &dyn Fn(&Key) -> bool, diagnostics: &mut Vec<String>) -> anyhow::Result<Outcome> {
    let mut errors = Vec::new();
    let model = build_model(graph, vocab, ships, diagnostics, &mut errors);
    let mut out = Outcome::default();
    let any_hook = model.classes.values().any(|a| a.hook);
    if model.owned.is_empty() && !any_hook {
        return Ok(out);
    }
    let mut b = Bindings::default();
    for m in &graph.modules {
        m.module.visit_with(&mut BindScan(&mut b));
    }
    let typing = graph.typing.take().unwrap_or_default();
    out.stats.value_types = {
        let mut v: Vec<String> = model.vtypes.values().map(|t| t.name.clone()).collect();
        v.sort();
        v
    };
    if let Some(file) = std::env::var_os("CHISEL_VALUES_REPORT") {
        let know = Know { m: &model, ty: &typing, b: Bindings { decl: b.decl.clone(), assigned: b.assigned.clone(), inferred: HashMap::new() }, this: Vec::new() };
        let text = report(graph, cm, know);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
            let _ = std::io::Write::write_all(&mut f, text.as_bytes());
        }
    }
    let mut gen = Gen::new(graph, entry, cm, &model);
    let mut know = Some(Know { m: &model, ty: &typing, b, this: Vec::new() });
    for mid in 0..graph.modules.len() {
        let path = graph.modules[mid].path.clone();
        let mut module = std::mem::take(&mut graph.modules[mid].module);
        let mut rw = Rw { k: know.take().unwrap(), m: &model, gen: &mut gen, module: mid, path, frames: vec![Vec::new()], pending_this: None, stats: &mut out.stats, errors: &mut errors, vocab };
        module.visit_mut_with(&mut rw);
        know = Some(rw.k);
        graph.modules[mid].module = module;
    }
    for mid in 0..graph.modules.len() {
        let path = graph.modules[mid].path.clone();
        let mut module = std::mem::take(&mut graph.modules[mid].module);
        let mut rw = Rw { k: know.take().unwrap(), m: &model, gen: &mut gen, module: mid, path, frames: vec![Vec::new()], pending_this: None, stats: &mut out.stats, errors: &mut errors, vocab };
        module.visit_mut_with(&mut Xf(&mut rw));
        know = Some(rw.k);
        graph.modules[mid].module = module;
    }
    // The declared types go back to the graph: the inference after the linker reads them too
    // (`infer.rs`).
    drop(know);
    graph.typing = Some(typing);
    if !errors.is_empty() {
        anyhow::bail!("{}", errors.join("\n"));
    }
    // Each whole-value call this pass wrote reaches its owner's hook: a target by the owner's
    // class, which a subclass that declares the hook again would miss the guard of.
    for (site, func) in std::mem::take(&mut gen.whole_targets) {
        graph.types.targets.insert(site, crate::types::Target { func, kind: crate::types::TargetKind::Method, source: crate::types::TargetSource::Class, overridden: false });
        graph.types.member_sites.insert(site, (true, None));
    }
    gen.finish(graph, &model);
    // The engine's table: a value type that owns values is its flat fields, each a typed field
    // (`Types::field_types`: the owner defines each with an initialiser); an owned field is no
    // field the engine predicts (its accessor answers).
    for t in model.vtypes.values() {
        if t.fields.iter().any(|(_, k)| matches!(k, VKind::Owned(_))) {
            graph.types.field_types.insert(t.pos, t.leaves.iter().map(|l| (l.suffix.clone(), l.num)).collect());
            // The inliner's typed class too (`Types::typed`): its fields are the flat ones.
            graph.types.typed.insert(t.pos, t.leaves.iter().map(|l| (l.suffix.clone(), Some(l.num))).collect());
        }
    }
    // So is the flat field of any other owner (`class Ship { pos: Vec3 }`): a typed field of the
    // class that declares the owned one, beside the number fields it has.
    for (pos, list) in &model.owned {
        if model.vtypes.contains_key(pos) {
            continue;
        }
        for (f, o) in list {
            let Own::Gen(v) = o else { continue };
            let types = graph.types.field_types.entry(*pos).or_default();
            types.extend(model.vtypes[v].leaves.iter().map(|l| (flat(f, &l.suffix), l.num)));
        }
    }
    // The inliner's: the flat fields are numbers (a struct's fields are, by its declarations), of
    // every class that has them, its own or a base's.
    for pos in model.classes.keys() {
        let owned = model.all_owned(*pos);
        if !owned.is_empty() {
            let set = graph.declared.number_fields.entry(*pos).or_default();
            for (f, v) in owned {
                for l in &model.vtypes[&v].leaves {
                    set.insert(flat(&f, &l.suffix));
                }
            }
        }
    }
    for (pos, list) in &model.owned {
        if let Some(fields) = graph.types.fields.get_mut(pos) {
            fields.retain(|(n, _)| !list.iter().any(|(f, o)| matches!(o, Own::Gen(_)) && f.as_str() == n));
            if fields.is_empty() {
                graph.types.fields.remove(pos);
            }
        }
        for (f, o) in list {
            match o {
                // chisel's accessors and `toJSON`: what the program, a host or JSON reads by name.
                Own::Gen(_) => {
                    out.live.live.insert(f.clone());
                    out.live.live.insert(Atom::from("toJSON"));
                    out.live.strings.insert(f.clone());
                }
                // A native owner's accessors are new names: kept where the bundle names them (a
                // site, by member presence) or hands one to the helpers.
                Own::Native { comps, .. } => {
                    out.live.strings.insert(f.clone());
                    for k in comps.iter().map(|c| flat(f, c)).chain([flat(f, &joined(comps))]) {
                        let k = Atom::from(k.as_str());
                        out.live.strings.insert(k.clone());
                        out.live.exempt.insert(k);
                    }
                }
            }
        }
    }
    if let Some(log) = std::env::var_os("CHISEL_VALUES_LOG") {
        let text = out.stats.text();
        if log == "1" {
            eprint!("{text}");
        } else if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = std::io::Write::write_all(&mut f, text.as_bytes());
        }
    }
    Ok(out)
}

// ---- the migration report ------------------------------------------------------------------------

/// The kinds of sites where the rule changes what existing code does (`CHISEL_VALUES_REPORT`).
const KINDS: &[(&str, &str)] = &[
    ("alias-mutated", "a copy read from an owned field is mutated through another name (it changed the owner before)"),
    ("alias-tracks", "a copy read from an owned field is read after the owner's field was written (it tracked the owner before)"),
    ("passed-to-writer", "an owned field's value passed to a function that writes its parameter (it changed the owner before)"),
    ("identity", "an owned field's value compared by identity (a fresh copy each read: never the same object)"),
    ("stored", "an owned field's value stored elsewhere (a snapshot now; it tracked the owner before)"),
    ("returned", "an owned field's value returned (the caller gets a copy; it got the owner's object before)"),
    ("expando", "a property that is no field written on an owned value (written on a copy, lost)"),
    ("assigned-then-mutated", "a value assigned to an owned field is mutated afterwards (the owner holds a copy now)"),
    ("plain-object", "an object literal where an owner class is declared (its fields are read as the owner's flat fields)"),
];

/// A site of the report.
struct Site {
    kind: &'static str,
    at: BytePos,
    module: usize,
    what: String,
    /// The owner's class is known (else the owned field is matched by its name).
    known: bool,
}

/// A local that holds a copy (an alias, before the rule).
struct Alias {
    at: BytePos,
    module: usize,
    path: String,
    known: bool,
}

/// What a function does with its parameters: whether it writes each.
fn param_writes(params: &[&Pat], body: &[Stmt], mutating: &HashSet<Atom>) -> Vec<bool> {
    params
        .iter()
        .map(|p| {
            let Pat::Ident(b) = p else { return false };
            let k = key(&b.id);
            struct W<'a> {
                k: &'a Key,
                mutating: &'a HashSet<Atom>,
                found: bool,
            }
            fn rooted(e: &Expr, k: &Key) -> bool {
                match unparen(e) {
                    Expr::Ident(i) => key(i) == *k,
                    Expr::Member(m) => rooted(&m.obj, k),
                    _ => false,
                }
            }
            impl Visit for W<'_> {
                fn visit_assign_expr(&mut self, a: &AssignExpr) {
                    if let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left {
                        if rooted(&m.obj, self.k) {
                            self.found = true;
                        }
                    }
                    a.visit_children_with(self);
                }
                fn visit_update_expr(&mut self, u: &UpdateExpr) {
                    if let Expr::Member(m) = unparen(&u.arg) {
                        if rooted(&m.obj, self.k) {
                            self.found = true;
                        }
                    }
                    u.visit_children_with(self);
                }
                fn visit_call_expr(&mut self, c: &CallExpr) {
                    if let Callee::Expr(callee) = &c.callee {
                        if let Expr::Member(m) = unparen(callee) {
                            if let MemberProp::Ident(n) = &m.prop {
                                if rooted(&m.obj, self.k) && self.mutating.contains(&n.sym) {
                                    self.found = true;
                                }
                            }
                        }
                    }
                    c.visit_children_with(self);
                }
            }
            let mut w = W { k: &k, mutating, found: false };
            for s in body {
                s.visit_with(&mut w);
            }
            w.found
        })
        .collect()
}

struct Reporter<'a, 'm> {
    k: Know<'m>,
    module: usize,
    pending_this: Option<Option<BytePos>>,
    /// Which parameters each function writes, by where its node starts.
    writers: &'a HashMap<BytePos, Vec<bool>>,
    mutating: &'a HashSet<Atom>,
    sites: Vec<Site>,
    aliases: HashMap<Key, Alias>,
    /// What happens to the bindings: mutations (where, what), reads (where).
    mutated: HashMap<Key, Vec<(BytePos, String)>>,
    reads: HashMap<Key, Vec<BytePos>>,
    /// Writes of an owner's path, by its text.
    path_writes: HashMap<String, Vec<BytePos>>,
    /// Bindings assigned to an owned field (the field's path, where).
    assigned_to: Vec<(Key, String, BytePos, usize, bool)>,
}

/// The text of a member chain of names over `this` or a binding (`this.ship.pos`).
fn path_text(e: &Expr) -> Option<String> {
    match unparen(e) {
        Expr::This(_) => Some("this".into()),
        Expr::Ident(i) => Some(format!("{}#{}", i.sym, i.ctxt.as_u32())),
        Expr::Member(m) => Some(format!("{}.{}", path_text(&m.obj)?, prop_name(&m.prop)?)),
        _ => None,
    }
}

fn shown(e: &Expr) -> String {
    match unparen(e) {
        Expr::This(_) => "this".into(),
        Expr::Ident(i) => i.sym.to_string(),
        Expr::Member(m) => match prop_name(&m.prop) {
            Some(p) => format!("{}.{p}", shown(&m.obj)),
            None => format!("{}[…]", shown(&m.obj)),
        },
        Expr::Call(c) => match &c.callee {
            Callee::Expr(f) => format!("{}(…)", shown(f)),
            _ => "…(…)".into(),
        },
        _ => "…".into(),
    }
}

impl Reporter<'_, '_> {
    /// `e` reads an owned value (chisel's flat fields: a native owner's getter gave a copy before
    /// the rule too) as a whole: its path and whether the owner is known.
    fn owned_read(&self, e: &Expr) -> Option<(String, bool, Option<BytePos>)> {
        let Expr::Member(m) = unparen(e) else { return None };
        let hit = self.k.path(m)?;
        if hit.past != 0 || hit.leaf || hit.native {
            return None;
        }
        if !hit.known && !self.k.m.names.get(&hit.steps[0]).is_some_and(|i| i.generated) {
            return None;
        }
        Some((shown(e), hit.known, hit.value))
    }

    fn site(&mut self, kind: &'static str, at: BytePos, what: String, known: bool) {
        self.sites.push(Site { kind, at, module: self.module, what, known });
    }

    /// The function a call reaches, where it is known: its node's start.
    fn callee(&self, c: &CallExpr) -> Option<BytePos> {
        let Callee::Expr(callee) = &c.callee else { return None };
        match unparen(callee) {
            Expr::Ident(f) => self.k.m.fns.get(&key(f)).copied(),
            Expr::Member(m) => {
                let MemberProp::Ident(n) = &m.prop else { return None };
                if let Expr::Ident(cid) = unparen(&m.obj) {
                    if let Some(cp) = self.k.m.class_by_key.get(&key(cid)) {
                        return self.k.m.classes[cp].statics.get(&n.sym).copied();
                    }
                }
                match self.k.class_of(&m.obj) {
                    Cls::Known(c) => self.k.m.method_pos(c, &n.sym, false),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn binding(&self, e: &Expr) -> Option<Key> {
        match unparen(e) {
            Expr::Ident(i) if self.aliases.contains_key(&key(i)) || self.k.b.decl.contains_key(&key(i)) => Some(key(i)),
            _ => None,
        }
    }

    /// A member chain's root binding (`p.a.b` → `p`).
    fn root(e: &Expr) -> Option<Key> {
        match unparen(e) {
            Expr::Ident(i) => Some(key(i)),
            Expr::Member(m) => Self::root(&m.obj),
            _ => None,
        }
    }

    fn mutation(&mut self, target: &Expr, at: BytePos, what: String) {
        if let Some(k) = Self::root(target) {
            self.mutated.entry(k).or_default().push((at, what));
        }
    }
}

impl Visit for Reporter<'_, '_> {
    fn visit_for_of_stmt(&mut self, f: &ForOfStmt) {
        self.k.for_of(f);
        f.visit_children_with(self);
    }

    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        if let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) {
            if let Some((path, known, _)) = self.owned_read(init) {
                self.aliases.insert(key(&b.id), Alias { at: b.id.span.lo, module: self.module, path, known });
            }
            // An object literal where an owner class is declared.
            if let (Some(c), Expr::Object(_)) = (self.k.m.declared.bindings.get(&b.id.span.lo), unparen(init)) {
                if !self.k.m.all_owned(*c).is_empty() {
                    let name = self.k.m.classes.get(c).map(|a| a.name.clone()).unwrap_or_default();
                    self.site("plain-object", b.id.span.lo, format!("`{}` declared `{name}`, initialised with an object literal", b.id.sym), true);
                }
            }
            let k = key(&b.id);
            if !self.k.b.assigned.contains(&k) && !self.k.b.inferred.contains_key(&k) && !self.k.m.declared.bindings.contains_key(&b.id.span.lo) {
                let c = self.k.class_of(init);
                if !matches!(c, Cls::Unknown) {
                    self.k.b.inferred.insert(k, c);
                }
            }
        }
        d.visit_children_with(self);
    }

    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(b)) => {
                if let Some((path, known, _)) = self.owned_read(&a.right) {
                    self.aliases.insert(key(&b.id), Alias { at: a.span.lo, module: self.module, path, known });
                }
            }
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) => {
                let hit = self.k.path(m);
                if let Some(t) = path_text(&Expr::Member(m.clone())) {
                    // A write of an owner's path, or of a part of one.
                    let mut at = Some(&Expr::Member(m.clone()) as &Expr).map(|e| e.clone());
                    while let Some(Expr::Member(mm)) = at {
                        if let Some(p) = path_text(&Expr::Member(mm.clone())) {
                            self.path_writes.entry(p).or_default().push(a.span.lo);
                        }
                        at = Some(*mm.obj);
                    }
                    let _ = t;
                }
                match &hit {
                    // `O.f = p`: the owner held `p` itself before.
                    Some(h) if h.past == 0 && !h.leaf && !h.native => {
                        if let (Some(k), Some(p)) = (self.binding(&a.right), path_text(&Expr::Member(m.clone()))) {
                            self.assigned_to.push((k, p, a.span.lo, self.module, h.known));
                        }
                    }
                    // `O.f.foo = …`: a property that is no field, on a copy.
                    Some(h) if h.past == 1 && !h.leaf && !h.native && h.value.is_some() => {
                        if let Some(n) = prop_name(&m.prop) {
                            self.site("expando", m.span.lo, format!("`{}` written on `{}`", n, shown(&m.obj)), h.known);
                        }
                    }
                    _ => {}
                }
                // A member written on a binding: a mutation of what it holds.
                if hit.as_ref().is_none_or(|h| !h.known) {
                    self.mutation(&m.obj, a.span.lo, format!("`{}` written", shown(&Expr::Member(m.clone()))));
                }
                // An owned value stored into a member that is no owned path.
                if hit.as_ref().is_none_or(|h| h.past != 0 || h.leaf) {
                    if let Some((path, known, _)) = self.owned_read(&a.right) {
                        self.site("stored", a.span.lo, format!("`{path}` stored into `{}`", shown(&Expr::Member(m.clone()))), known);
                    }
                }
            }
            _ => {}
        }
        a.visit_children_with(self);
    }

    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Member(m) = unparen(&u.arg) {
            if self.k.path(m).is_none_or(|h| !h.known) {
                self.mutation(&m.obj, u.span.lo, format!("`{}` updated", shown(&u.arg)));
            }
            let mut at = Some((*u.arg).clone());
            while let Some(Expr::Member(mm)) = at {
                if let Some(p) = path_text(&Expr::Member(mm.clone())) {
                    self.path_writes.entry(p).or_default().push(u.span.lo);
                }
                at = Some(*mm.obj);
            }
        }
        u.visit_children_with(self);
    }

    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if let Expr::Member(m) = unparen(callee) {
                if let MemberProp::Ident(n) = &m.prop {
                    // A method that writes its value, called on a binding.
                    if self.mutating.contains(&n.sym) {
                        self.mutation(&m.obj, c.span.lo, format!("`{}.{}(…)` called", shown(&m.obj), n.sym));
                        if let Some(p) = path_text(&m.obj) {
                            self.path_writes.entry(p).or_default().push(c.span.lo);
                        }
                    }
                    // A container that keeps what it is given.
                    if matches!(n.sym.as_str(), "push" | "unshift" | "set" | "add" | "splice" | "fill" | "concat") {
                        for a in &c.args {
                            if let Some((path, known, _)) = self.owned_read(&a.expr) {
                                self.site("stored", a.expr.span().lo, format!("`{path}` given to `{}.{}(…)`", shown(&m.obj), n.sym), known);
                            }
                        }
                    }
                }
            }
        }
        // Passed to a function that writes its parameter.
        if let Some(writes) = self.callee(c).and_then(|f| self.writers.get(&f)) {
            for (i, a) in c.args.iter().enumerate() {
                if !writes.get(i).copied().unwrap_or(false) {
                    continue;
                }
                if let Some((path, known, _)) = self.owned_read(&a.expr) {
                    self.site("passed-to-writer", a.expr.span().lo, format!("`{path}` passed to `{}`, which writes its parameter {}", shown(&Expr::Call(c.clone())), i + 1), known);
                } else if let Some(k) = self.binding(&a.expr) {
                    self.mutated.entry(k).or_default().push((a.expr.span().lo, format!("passed to `{}`, which writes its parameter {}", shown(&Expr::Call(c.clone())), i + 1)));
                }
            }
        }
        c.visit_children_with(self);
    }

    fn visit_bin_expr(&mut self, b: &BinExpr) {
        let nullish = |e: &Expr| matches!(unparen(e), Expr::Lit(Lit::Null(_))) || matches!(unparen(e), Expr::Ident(i) if i.sym == "undefined") || matches!(unparen(e), Expr::Unary(u) if u.op == UnaryOp::Void);
        // A copy is never null or undefined, as the owned object was not: such a test answers the same.
        if matches!(b.op, BinaryOp::EqEqEq | BinaryOp::NotEqEq | BinaryOp::EqEq | BinaryOp::NotEq) && !nullish(&b.left) && !nullish(&b.right) {
            for side in [&b.left, &b.right] {
                if let Some((path, known, _)) = self.owned_read(side) {
                    self.site("identity", b.span.lo, format!("`{path}` compared with `{}`", b.op.as_str()), known);
                }
            }
        }
        b.visit_children_with(self);
    }

    fn visit_array_lit(&mut self, a: &ArrayLit) {
        for e in a.elems.iter().flatten() {
            if let Some((path, known, _)) = self.owned_read(&e.expr) {
                self.site("stored", e.expr.span().lo, format!("`{path}` put in an array"), known);
            }
        }
        a.visit_children_with(self);
    }

    fn visit_key_value_prop(&mut self, p: &KeyValueProp) {
        if let Some((path, known, _)) = self.owned_read(&p.value) {
            self.site("stored", p.value.span().lo, format!("`{path}` put in an object"), known);
        }
        p.visit_children_with(self);
    }

    fn visit_return_stmt(&mut self, r: &ReturnStmt) {
        if let Some(a) = &r.arg {
            if let Some((path, known, _)) = self.owned_read(a) {
                self.site("returned", r.span.lo, format!("`{path}` returned"), known);
            }
        }
        r.visit_children_with(self);
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        if let ArrowFunctionBody::Expr(e) = &*a.body {
            if let Some((path, known, _)) = self.owned_read(e) {
                self.site("returned", a.span.lo, format!("`{path}` returned"), known);
            }
        }
        a.visit_children_with(self);
    }

    fn visit_ident(&mut self, i: &Ident) {
        self.reads.entry(key(i)).or_default().push(i.span.lo);
    }

    fn visit_function(&mut self, f: &Function) {
        let this = self.pending_this.take().unwrap_or(None);
        self.k.this.push(this);
        f.visit_children_with(self);
        self.k.this.pop();
    }

    fn visit_class(&mut self, c: &Class) {
        let pos = c.span.lo;
        c.super_class.visit_with(self);
        for mem in &c.body {
            match mem {
                ClassMember::Constructor(k) => {
                    self.k.this.push(Some(pos));
                    k.visit_with(self);
                    self.k.this.pop();
                }
                ClassMember::Method(mm) => {
                    self.pending_this = Some((!mm.is_static).then_some(pos));
                    mm.function.visit_with(self);
                }
                ClassMember::PrivateMethod(pm) => {
                    self.pending_this = Some((!pm.is_static).then_some(pos));
                    pm.function.visit_with(self);
                }
                ClassMember::ClassProp(p) => {
                    self.k.this.push((!p.is_static).then_some(pos));
                    p.value.visit_with(self);
                    self.k.this.pop();
                }
                other => other.visit_with(self),
            }
        }
    }
}

fn report(graph: &ModuleGraph, cm: &Lrc<SourceMap>, know: Know) -> String {
    let mutating: HashSet<Atom> = know.m.vtypes.values().flat_map(|v| v.mutating.iter().cloned()).collect();
    // Which parameters each function writes.
    let mut writers: HashMap<BytePos, Vec<bool>> = HashMap::new();
    struct Fns<'a>(&'a mut HashMap<BytePos, Vec<bool>>, &'a HashSet<Atom>);
    impl Visit for Fns<'_> {
        fn visit_function(&mut self, f: &Function) {
            if let Some(b) = &f.body {
                let params: Vec<&Pat> = f.params.iter().map(|p| &p.pat).collect();
                let w = param_writes(&params, &b.stmts, self.1);
                if w.iter().any(|x| *x) {
                    self.0.insert(f.span.lo, w);
                }
            }
            f.visit_children_with(self);
        }
        fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
            let params: Vec<&Pat> = a.params.iter().collect();
            let body = match &*a.body {
                ArrowFunctionBody::FunctionBody(b) => b.stmts.clone(),
                ArrowFunctionBody::Expr(e) => vec![Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: e.clone() })],
            };
            let w = param_writes(&params, &body, self.1);
            if w.iter().any(|x| *x) {
                self.0.insert(a.span.lo, w);
            }
            a.visit_children_with(self);
        }
    }
    for m in &graph.modules {
        m.module.visit_with(&mut Fns(&mut writers, &mutating));
    }
    let mut r = Reporter {
        k: know,
        module: 0,
        pending_this: None,
        writers: &writers,
        mutating: &mutating,
        sites: Vec::new(),
        aliases: HashMap::new(),
        mutated: HashMap::new(),
        reads: HashMap::new(),
        path_writes: HashMap::new(),
        assigned_to: Vec::new(),
    };
    for (mid, m) in graph.modules.iter().enumerate() {
        r.module = mid;
        m.module.visit_with(&mut r);
    }
    // The aliases: mutated, or read after their owner's field was written.
    let aliases = std::mem::take(&mut r.aliases);
    for (k, a) in &aliases {
        if let Some(muts) = r.mutated.get(k) {
            let what: Vec<&str> = muts.iter().map(|(_, w)| w.as_str()).collect();
            r.sites.push(Site { kind: "alias-mutated", at: a.at, module: a.module, what: format!("`{}` holds `{}`; {}", k.0, a.path, what.join(", ")), known: a.known });
            continue;
        }
        // Writes of the path (or of a part of it) after the alias was taken, then a read of it.
        let path = a.path.clone();
        let written = r.path_writes.iter().filter(|(p, _)| **p == path || p.starts_with(&format!("{path}."))).flat_map(|(_, ws)| ws.iter().copied()).filter(|w| *w > a.at).min();
        if let Some(w) = written {
            if r.reads.get(k).is_some_and(|rs| rs.iter().any(|x| *x > w)) {
                r.sites.push(Site { kind: "alias-tracks", at: a.at, module: a.module, what: format!("`{}` holds `{}`, read after it is written", k.0, a.path), known: a.known });
            }
        }
    }
    for (k, p, at, module, known) in std::mem::take(&mut r.assigned_to) {
        if let Some(muts) = r.mutated.get(&k).filter(|ms| ms.iter().any(|(w, _)| *w > at)) {
            let what: Vec<&str> = muts.iter().filter(|(w, _)| *w > at).map(|(_, w)| w.as_str()).collect();
            let field = p.rsplit('.').next().unwrap_or(&p).to_string();
            r.sites.push(Site { kind: "assigned-then-mutated", at, module, what: format!("`{}` assigned to `{field}`; then {}", k.0, what.join(", ")), known });
        }
    }
    // The text: a line per site, by kind, then the counts.
    let mut sites = r.sites;
    sites.sort_by(|a, b| (a.kind, a.module, a.at).cmp(&(b.kind, b.module, b.at)));
    sites.dedup_by(|a, b| a.kind == b.kind && a.at == b.at && a.module == b.module);
    let mut out = String::from("# owned values: the sites where the rule changes what the code does\n");
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for s in &sites {
        let loc = if s.at.is_dummy() { graph.modules[s.module].path.clone() } else {
            let l = cm.lookup_char_pos(s.at);
            format!("{}:{}:{}", graph.modules[s.module].path, l.line, l.col.0 + 1)
        };
        out += &format!("{}\t{}\t{}\t{}\n", s.kind, if s.known { "known" } else { "by-name" }, loc, s.what);
        let c = counts.entry(s.kind).or_default();
        if s.known {
            c.0 += 1;
        } else {
            c.1 += 1;
        }
    }
    out += "# counts (owner known / matched by name):\n";
    for (k, d) in KINDS {
        let (a, b) = counts.get(k).copied().unwrap_or_default();
        out += &format!("#   {k}: {a} / {b} — {d}\n");
    }
    out
}
