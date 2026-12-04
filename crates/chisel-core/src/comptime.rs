//! Compile-time evaluation: `comptime`.
//!
//! The SDK exports one function, `comptime`, which is the identity at run time (`comptime(f)` is
//! `f`). chisel finds it through the vocabulary (`vocab::Comptime`) and evaluates at build what
//! the author marked, never anything else: there is no folding of pure calls and no purity
//! analysis, the author vouches. Two forms:
//!
//! - **A declaration**, `const g = comptime(f)` (a module's binding or a local one, or a property
//!   of a module-level object literal, `const X = { p: comptime(f) }`): a call `g(…)` whose every
//!   argument is constant is evaluated at build and the call becomes its value; a call with an
//!   argument that is not constant is an ordinary call at run time, and nothing is said.
//! - **Immediate**, `comptime(f)()`: `f` is evaluated at build; failing to is an error of the build.
//!
//! **Constant arguments** are literals (numbers, strings, booleans, `null`, `undefined`, `NaN`,
//! `Infinity`; no bigint, no regular expression), template literals of constants, array and
//! object literals of constants, `const` bindings (of a module or local) initialised with a
//! constant or with a call this pass evaluates, a TypeScript enum's member, `Math.PI` and the
//! other constants of `Math` and `Number`, and operators over constants (`-1`, `2 * Math.PI`,
//! `a ? b : c`). A chain on such a call (`curve(0.3).fade(0.15)`, `parse("…").r`) is one
//! evaluation when every link's arguments are constant too, and stays at run time whole when one
//! is not: a part of a chain is never folded, a method of the value would be gone from the data.
//!
//! **What a result may be**: numbers (NaN, -0 and the infinities exactly), strings, booleans,
//! `null`, `undefined`, arrays, plain objects, typed arrays and ArrayBuffers, an instance of a
//! struct class that `new C(f0, f1, …)` builds again from its fields (`inline::rebuildable`), and
//! an instance of any other class only when that class has a method keyed by `comptime.emit`,
//! which returns what to write in its place (plain data, lowered again). A function, a symbol, a
//! cyclic structure, an instance of a class without the method, a host's object: an error of the
//! build that says which, and where in the value. A primitive is written in place; any other value
//! is held by one module-level `const` (`__chisel_ct<n>`), one per distinct value of a module,
//! which the program must not change (the author's promise: a call that made a fresh object each
//! time now gives the same one). A value much larger than the call it replaces (more than
//! `Options::small` bytes and more than `Options::growth` times the call's text) is refused for a
//! declaration, with a diagnostic, and the call stays; the immediate form is allowed up to the hard
//! cap `Options::max_bytes`. An emitted value bound to a variable whose methods the program calls
//! (`const c = curve(1)` … `c.to(0)`) or whose members it reads beyond those the data has, and any
//! value bound to one it writes a member of, stays a call too: the chain continues through the
//! binding. A value is data: an array's holes are `undefined`, a value two places held is two
//! values, a string's lone surrogate is U+FFFD. A call in code that does not ship (the linker's
//! tree-shaking of the bundle as it stands says so) is not evaluated, its errors not reported.
//!
//! **Errors**: what the evaluated code throws is an error of the build at the call site, with the
//! exception's message and where it was thrown (`path:line:col` in the function's module), so a
//! builder that validates its input reports at build. At build there is no world: no host (its
//! globals do not exist: a module that touches one when it loads fails the evaluation with its
//! name), no clock, no randomness, no time zone (`Math.random`, `Date.now`, `new Date()` without
//! arguments or of local time, `performance.now`, the local-time methods of `Date` throw when
//! reached), and limits: wall time and memory per evaluation (`Options`).
//!
//! **How it runs.** This pass finds the calls and writes the values back; the evaluation is a hook
//! (`Hooks::comptime`, [`Evaluate`]) a back end with an engine supplies (crates/chisel-tsundere).
//! The pass builds the program the hook runs ([`Sandbox`]): the prelude (the world a build does
//! not have), the smallest program that defines what the expressions need (the linker's own
//! tree-shaking from the expressions as roots, every module taken as free of side effects: what a
//! module's top level does beyond the declarations the expressions need does not run), then the
//! runtime that evaluates the `i`-th expression and lowers its value to data (`[comptime.emit]`
//! called there). Its loops and functions count their steps, so the hook's `__chisel_tick` can
//! stop one that runs too long or takes too much. Identical expressions are evaluated once a
//! build. Without the hook nothing is evaluated and the program is the same, computed at run
//! time: everywhere, the wrapper is removed (`comptime(f)` is `f`; a class's `[comptime.emit]`
//! method goes), so a function all of whose calls were folded is dead code the linker drops.
//!
//! It runs after the linker unifies identities (so an expression's references are the bindings'
//! own, wherever the module) and before the struct inlining and tree-shaking (a folded struct
//! instance can dissolve, a folded function's code goes). `CHISEL_COMPTIME_LOG` (`1`: on stderr,
//! else a file to append to) reports each call: folded, kept and why, and the evaluations' time.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::Deserialize;
use swc_core::atoms::Atom;
use swc_core::common::sync::Lrc;
use swc_core::common::{BytePos, Mark, SourceMap, SourceMapper, Span, Spanned, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::codegen::text_writer::JsWriter;
use swc_core::ecma::codegen::{Config, Emitter};
use swc_core::ecma::transforms::base::hygiene::hygiene;
use swc_core::ecma::transforms::base::resolver;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::graph::ModuleGraph;
use crate::inline::Site;
use crate::types::TypedArray;

type Key = (Atom, SyntaxContext);

/// The global function the hook calls with an expression's index: its value, lowered to data.
pub const RUN: &str = "__chisel_comptime";
/// The global function the hook defines: called by the program every 4096 steps (a function
/// entered, a loop's iteration) with the counter object, it throws when the evaluation is past
/// its limits, and sets the counter's `n` to 4095 first, so the next step throws too.
pub const TICK: &str = "__chisel_tick";
/// The file the program's own code (the prelude, the runtime) is attributed to.
pub const OWN_FILE: &str = "<comptime>";

/// The evaluation's limits and switches (`Input.comptime`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Options {
    /// Evaluate at all (when an evaluator is hooked in). Off, no call is evaluated and every
    /// wrapper is still removed: the program a build without the engine makes.
    pub evaluate: bool,
    /// Wall time of one evaluation (the program's load, the call, the lowering), in ms.
    pub time_ms: u64,
    /// Memory one evaluation may take beyond what the engine held when it began, in MB.
    pub memory_mb: u64,
    /// A declaration's value is refused when it is longer, as text, than `growth` times the call
    /// it replaces and than `small` bytes.
    pub growth: usize,
    pub small: usize,
    /// The hard cap of a value's text, for both forms.
    pub max_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options { evaluate: true, time_ms: 2000, memory_mb: 512, growth: 8, small: 1024, max_bytes: 1 << 20 }
    }
}

/// A value an evaluation gave, as data: what chisel writes back as an expression.
#[derive(Debug, Clone)]
pub enum Data {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Data>),
    /// A plain object's own enumerable members, in order.
    Object(Vec<(String, Data)>),
    /// A typed array's elements (its kind) or an ArrayBuffer's bytes (`None`), in the machine's
    /// byte order.
    Bytes(Option<TypedArray>, Vec<u8>),
    /// An instance of the program's struct class `.0` (an index of the runtime's list of the
    /// rebuildable classes the program defines), by its own fields.
    Instance(usize, Vec<(String, Data)>),
    /// What a class's `[comptime.emit]()` returned for one of its instances.
    Emitted(Box<Data>),
}

impl Data {
    /// The same value, bit for bit (a NaN is the same as a NaN, -0 is not 0).
    pub fn same(&self, other: &Data) -> bool {
        use Data::*;
        match (self, other) {
            (Undefined, Undefined) | (Null, Null) => true,
            (Bool(a), Bool(b)) => a == b,
            (Number(a), Number(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
            (String(a), String(b)) => a == b,
            (Array(a), Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same(y)),
            (Object(a), Object(b)) => a.len() == b.len() && a.iter().zip(b).all(|((k, x), (l, y))| k == l && x.same(y)),
            (Bytes(k, a), Bytes(l, b)) => k == l && a == b,
            (Instance(c, a), Instance(d, b)) => c == d && a.len() == b.len() && a.iter().zip(b).all(|((k, x), (l, y))| k == l && x.same(y)),
            (Emitted(a), Emitted(b)) => a.same(b),
            _ => false,
        }
    }

    fn primitive(&self) -> bool {
        matches!(self, Data::Undefined | Data::Null | Data::Bool(_) | Data::Number(_) | Data::String(_))
    }

    /// Whether it holds what a class's `[comptime.emit]()` returned (data in place of an object
    /// whose methods are gone).
    fn emitted(&self) -> bool {
        match self {
            Data::Emitted(_) => true,
            Data::Array(a) => a.iter().any(Data::emitted),
            Data::Object(o) | Data::Instance(_, o) => o.iter().any(|(_, d)| d.emitted()),
            _ => false,
        }
    }
}

/// Why an evaluation gave no value: the message (what was thrown and where, the kind of value
/// refused, the limit passed), and whether the program failed as it loaded, before the call.
#[derive(Debug, Clone)]
pub struct Failure {
    pub message: String,
    pub load: bool,
}

/// What the evaluator is given: one program and how many expressions it evaluates.
///
/// Run in a fresh context of the engine, the program defines the global [`RUN`]: `RUN(i)` for
/// `i < count` evaluates the `i`-th expression and returns its value lowered to data (an object
/// `{ "\0chisel": c, value }` is an instance of the struct class `c`, its fields in `value`, or with
/// `c` -1 what `[comptime.emit]()` returned; anything else is the value itself), or throws (an
/// error named `ComptimeRefused` for a value that cannot be written). The program calls the
/// global [`TICK`], which the evaluator defines, to be stopped. Each expression is evaluated in a
/// context of its own, the program run in it first.
pub struct Sandbox<'a> {
    pub module: &'a Module,
    pub cm: &'a Lrc<SourceMap>,
    /// The functions' real names, by where their nodes start (a stack's).
    pub names: &'a HashMap<BytePos, String>,
    pub count: usize,
    pub options: &'a Options,
}

/// The evaluator (`Hooks::comptime`): each expression's data or failure, in order, or why it cannot
/// evaluate at all (then nothing is folded, as without it).
pub type Evaluate<'a> = &'a dyn Fn(&Sandbox) -> Result<Vec<Result<Data, Failure>>, String>;

/// What the linker gives the pass: its tree-shaking, both ways.
pub trait Shaker {
    /// Whether code at this place ships in the bundle as it stands.
    fn ships(&self, graph: &ModuleGraph, site: &Site) -> bool;
    /// The program `roots` need: every module free of side effects, in dependency order.
    fn program(&self, graph: &ModuleGraph, roots: Vec<&ModuleItem>) -> Vec<ModuleItem>;
}

/// The pass's inputs beside the graph.
pub struct Ctx<'a> {
    /// The SDK's `comptime` binding.
    pub comptime: Key,
    /// The vocabulary's name of the emit symbol (`comptime.emit`).
    pub emit: &'a str,
    pub evaluate: Option<Evaluate<'a>>,
    pub options: &'a Options,
    pub cm: &'a Lrc<SourceMap>,
    /// Schema 1's Vec3 class (`inline::rebuildable`).
    pub legacy: Option<Key>,
}

// ---- the scan -----------------------------------------------------------------------------------

/// What the pass knows of the bindings.
#[derive(Default)]
struct Scan {
    /// `const X = comptime(E)`: by `X`, `E`.
    decls: HashMap<Key, Expr>,
    /// `const X = { p: comptime(E) }` at a module's top level: by `(X, p)`, `E`.
    members: HashMap<(Key, Atom), Expr>,
    /// Every `const X = E` with a plain name, at any depth.
    consts: HashMap<Key, Expr>,
    /// TypeScript enums as the strip leaves them: by binding, member → its literal value.
    enums: HashMap<Key, HashMap<Atom, Expr>>,
    top: HashSet<SyntaxContext>,
    unresolved: HashSet<SyntaxContext>,
}

struct Collect<'a> {
    scan: &'a mut Scan,
    comptime: &'a Key,
    depth: usize,
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        other => other,
    }
}

fn key(id: &Ident) -> Key {
    (id.sym.clone(), id.ctxt)
}

/// `comptime(E)`: `E`.
fn wrapped<'e>(e: &'e Expr, comptime: &Key) -> Option<&'e Expr> {
    let Expr::Call(c) = unparen(e) else { return None };
    let Callee::Expr(callee) = &c.callee else { return None };
    let Expr::Ident(id) = unparen(callee) else { return None };
    if key(id) != *comptime || c.args.len() != 1 || c.args[0].spread.is_some() {
        return None;
    }
    Some(&c.args[0].expr)
}

impl Visit for Collect<'_> {
    fn visit_var_decl(&mut self, v: &VarDecl) {
        for d in &v.decls {
            let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) else { continue };
            let k = key(&b.id);
            if v.kind == VarDeclKind::Const {
                if let Some(f) = wrapped(init, self.comptime) {
                    self.scan.decls.insert(k.clone(), f.clone());
                }
                if self.depth == 0 {
                    if let Expr::Object(o) = unparen(init) {
                        for p in &o.props {
                            let PropOrSpread::Prop(p) = p else { continue };
                            let Prop::KeyValue(kv) = &**p else { continue };
                            let name = match &kv.key {
                                PropName::Ident(i) => i.sym.clone(),
                                PropName::Str(s) => Atom::from(s.value.as_str().unwrap_or("")),
                                _ => continue,
                            };
                            if let Some(f) = wrapped(&kv.value, self.comptime) {
                                self.scan.members.insert((k.clone(), name), f.clone());
                            }
                        }
                    }
                }
                // A function, a class, a `new` is never a constant (and is most of a program's
                // text): only what can be one is kept.
                if !matches!(unparen(init), Expr::Arrow(_) | Expr::Fn(_) | Expr::Class(_) | Expr::New(_) | Expr::Await(_) | Expr::Yield(_) | Expr::This(_)) {
                    self.scan.consts.insert(k.clone(), (**init).clone());
                }
            } else if v.kind == VarDeclKind::Var && self.depth == 0 {
                if let Some(members) = enum_members(&b.id, init) {
                    self.scan.enums.insert(k, members);
                }
            }
        }
        v.visit_children_with(self);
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

    fn visit_class(&mut self, c: &Class) {
        self.depth += 1;
        c.visit_children_with(self);
        self.depth -= 1;
    }
}

/// `var E = function (E) { E[E["A"] = 0] = "A"; E["B"] = "b"; return E; }({})`: the members.
fn enum_members(name: &Ident, init: &Expr) -> Option<HashMap<Atom, Expr>> {
    let Expr::Call(c) = unparen(init) else { return None };
    let Callee::Expr(callee) = &c.callee else { return None };
    let Expr::Fn(f) = unparen(callee) else { return None };
    let body = f.function.body.as_ref()?;
    let [param] = f.function.params.as_slice() else { return None };
    let Pat::Ident(p) = &param.pat else { return None };
    if p.id.sym != name.sym {
        return None;
    }
    let mut out = HashMap::new();
    for s in &body.stmts {
        match s {
            Stmt::Return(_) => break,
            Stmt::Expr(e) => {
                let Expr::Assign(a) = &*e.expr else { return None };
                let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left else { return None };
                let MemberProp::Computed(k) = &m.prop else { return None };
                match unparen(&k.expr) {
                    // `E[E["A"] = 0] = "A"`: a numeric member.
                    Expr::Assign(inner) => {
                        let AssignTarget::Simple(SimpleAssignTarget::Member(im)) = &inner.left else { return None };
                        let MemberProp::Computed(ik) = &im.prop else { return None };
                        let Expr::Lit(Lit::Str(n)) = unparen(&ik.expr) else { return None };
                        if !matches!(unparen(&inner.right), Expr::Lit(Lit::Num(_))) && !matches!(unparen(&inner.right), Expr::Unary(u) if u.op == UnaryOp::Minus && matches!(&*u.arg, Expr::Lit(Lit::Num(_)))) {
                            return None;
                        }
                        out.insert(Atom::from(n.value.as_str()?), (*inner.right).clone());
                    }
                    // `E["B"] = "b"`: a string member.
                    Expr::Lit(Lit::Str(n)) => {
                        if !matches!(unparen(&a.right), Expr::Lit(Lit::Str(_))) {
                            return None;
                        }
                        out.insert(Atom::from(n.value.as_str()?), (*a.right).clone());
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

// ---- constants and sites --------------------------------------------------------------------------

/// A call this pass evaluates: its root.
#[derive(Clone)]
enum Root<'e> {
    /// `g(…)` of a declaration `g`.
    Decl(&'e Ident, &'e [ExprOrSpread]),
    /// `X.p(…)` of a declared member.
    Member(&'e Ident, &'e Atom, &'e [ExprOrSpread]),
    /// `comptime(f)(…)`.
    Immediate(&'e Expr, &'e [ExprOrSpread]),
}

/// A link of a chain on a root: a member, or a call of what it has so far.
enum Link<'e> {
    Prop(&'e MemberProp),
    Call(&'e [ExprOrSpread]),
}

/// How a site is evaluated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Form {
    Declaration,
    Immediate,
}

const MATH: &[&str] = &["PI", "E", "LN2", "LN10", "LOG2E", "LOG10E", "SQRT1_2", "SQRT2"];
const NUMBER: &[&str] = &["MAX_SAFE_INTEGER", "MIN_SAFE_INTEGER", "MAX_VALUE", "MIN_VALUE", "EPSILON", "POSITIVE_INFINITY", "NEGATIVE_INFINITY", "NaN"];

struct Env<'a> {
    scan: &'a Scan,
    comptime: &'a Key,
}

/// Why an immediate form cannot be evaluated (a local it refers to that is no constant, `this`).
type NotClosed = String;

impl Env<'_> {
    fn is_top(&self, id: &Ident) -> bool {
        self.scan.top.contains(&id.ctxt)
    }

    fn is_global(&self, id: &Ident) -> bool {
        self.scan.unresolved.contains(&id.ctxt)
    }

    fn root<'e>(&self, c: &'e CallExpr) -> Option<Root<'e>> {
        let Callee::Expr(callee) = &c.callee else { return None };
        match unparen(callee) {
            Expr::Ident(id) if self.scan.decls.contains_key(&key(id)) => Some(Root::Decl(id, &c.args)),
            Expr::Member(MemberExpr { obj, prop: MemberProp::Ident(p), .. }) => match unparen(obj) {
                Expr::Ident(x) if self.scan.members.contains_key(&(key(x), p.sym.clone())) => Some(Root::Member(x, &p.sym, &c.args)),
                _ => None,
            },
            e => wrapped(e, self.comptime).map(|f| Root::Immediate(f, &c.args)),
        }
    }

    /// `e` as a root and its links, outermost last.
    fn chain<'e>(&self, e: &'e Expr) -> Option<(Root<'e>, Vec<Link<'e>>)> {
        match unparen(e) {
            Expr::Call(c) => {
                if let Some(r) = self.root(c) {
                    return Some((r, Vec::new()));
                }
                let Callee::Expr(callee) = &c.callee else { return None };
                let (r, mut links) = self.chain(callee)?;
                links.push(Link::Call(&c.args));
                Some((r, links))
            }
            Expr::Member(m) => {
                let (r, mut links) = self.chain(&m.obj)?;
                links.push(Link::Prop(&m.prop));
                Some((r, links))
            }
            _ => None,
        }
    }

    /// The root call of a chain (`comptime(f)()` of `comptime(f)().m(x)`).
    fn root_expr<'e>(&self, e: &'e Expr) -> &'e Expr {
        match unparen(e) {
            Expr::Call(c) => {
                if self.root(c).is_some() {
                    return unparen(e);
                }
                match &c.callee {
                    Callee::Expr(callee) => self.root_expr(callee),
                    _ => e,
                }
            }
            Expr::Member(m) => self.root_expr(&m.obj),
            _ => e,
        }
    }

    fn args(&self, args: &[ExprOrSpread], seen: &mut Vec<Key>) -> Option<Vec<ExprOrSpread>> {
        args.iter().map(|a| if a.spread.is_some() { None } else { Some(ExprOrSpread { spread: None, expr: Box::new(self.constant(&a.expr, seen)?) }) }).collect()
    }

    /// The chain as the program evaluates it (its constants written in), or `None` where an
    /// argument is not constant (or a local declaration's function closes over one that is not).
    /// `Err` for an immediate form that cannot be closed.
    fn evaluable(&self, root: &Root, links: &[Link], seen: &mut Vec<Key>) -> Result<Option<Expr>, NotClosed> {
        let (callee, args) = match root {
            Root::Decl(id, args) => {
                let callee = if self.is_top(id) {
                    Expr::Ident((*id).clone())
                } else {
                    match self.close(&self.scan.decls[&key(id)], seen) {
                        Ok(f) => paren(f),
                        Err(_) => return Ok(None),
                    }
                };
                (callee, args)
            }
            Root::Member(x, p, args) => (member(Expr::Ident((*x).clone()), p), args),
            Root::Immediate(f, args) => (paren(self.close(f, seen)?), args),
        };
        let Some(args) = self.args(args, seen) else {
            return match root {
                Root::Immediate(..) => Err("an argument of the call is not constant".into()),
                _ => Ok(None),
            };
        };
        let mut e = call(callee, args);
        for l in links {
            match l {
                Link::Prop(MemberProp::Ident(n)) => e = member(e, &n.sym),
                Link::Prop(MemberProp::Computed(c)) => {
                    let Some(k) = self.constant(&c.expr, seen) else { return Ok(None) };
                    e = Expr::Member(MemberExpr { span: DUMMY_SP, obj: Box::new(e), prop: MemberProp::Computed(ComputedPropName { span: DUMMY_SP, expr: Box::new(k) }) });
                }
                Link::Prop(MemberProp::PrivateName(_)) => return Ok(None),
                Link::Call(args) => {
                    let Some(args) = self.args(args, seen) else { return Ok(None) };
                    e = call(e, args);
                }
            }
        }
        Ok(Some(e))
    }

    /// A constant expression as the program evaluates it: its bindings' values written in.
    fn constant(&self, e: &Expr, seen: &mut Vec<Key>) -> Option<Expr> {
        Some(match e {
            Expr::Lit(Lit::Num(_) | Lit::Str(_) | Lit::Bool(_) | Lit::Null(_)) => e.clone(),
            Expr::Paren(p) => paren(self.constant(&p.expr, seen)?),
            Expr::Tpl(t) => Expr::Tpl(Tpl { span: t.span, exprs: t.exprs.iter().map(|x| self.constant(x, seen).map(Box::new)).collect::<Option<_>>()?, quasis: t.quasis.clone() }),
            Expr::Ident(id) => {
                if self.is_global(id) {
                    return matches!(&*id.sym, "undefined" | "NaN" | "Infinity").then(|| e.clone());
                }
                let k = key(id);
                if seen.contains(&k) || self.scan.decls.contains_key(&k) {
                    return None;
                }
                let init = self.scan.consts.get(&k)?;
                seen.push(k);
                let v = self.constant(init, seen);
                seen.pop();
                paren(v?)
            }
            Expr::Member(m) => {
                if let (Expr::Ident(x), MemberProp::Ident(p)) = (unparen(&m.obj), &m.prop) {
                    if self.is_global(x) && ((&*x.sym == "Math" && MATH.contains(&&*p.sym)) || (&*x.sym == "Number" && NUMBER.contains(&&*p.sym))) {
                        return Some(e.clone());
                    }
                    if let Some(v) = self.scan.enums.get(&key(x)).and_then(|m| m.get(&p.sym)) {
                        return Some(v.clone());
                    }
                }
                return self.site_expr(e, seen);
            }
            Expr::Call(_) => return self.site_expr(e, seen),
            Expr::Unary(u) => match u.op {
                UnaryOp::Delete => return None,
                _ => Expr::Unary(UnaryExpr { span: u.span, op: u.op, arg: Box::new(paren(self.constant(&u.arg, seen)?)) }),
            },
            Expr::Bin(b) => match b.op {
                BinaryOp::In | BinaryOp::InstanceOf => return None,
                _ => Expr::Bin(BinExpr { span: b.span, op: b.op, left: Box::new(paren(self.constant(&b.left, seen)?)), right: Box::new(paren(self.constant(&b.right, seen)?)) }),
            },
            Expr::Cond(c) => Expr::Cond(CondExpr {
                span: c.span,
                test: Box::new(paren(self.constant(&c.test, seen)?)),
                cons: Box::new(paren(self.constant(&c.cons, seen)?)),
                alt: Box::new(paren(self.constant(&c.alt, seen)?)),
            }),
            Expr::Array(a) => Expr::Array(ArrayLit {
                span: a.span,
                elems: a
                    .elems
                    .iter()
                    .map(|el| match el {
                        None => Some(None),
                        Some(x) if x.spread.is_none() => Some(Some(ExprOrSpread { spread: None, expr: Box::new(self.constant(&x.expr, seen)?) })),
                        Some(_) => None,
                    })
                    .collect::<Option<_>>()?,
            }),
            Expr::Object(o) => {
                let mut props = Vec::new();
                for p in &o.props {
                    let PropOrSpread::Prop(p) = p else { return None };
                    let (k, v) = match &**p {
                        Prop::KeyValue(kv) => {
                            let k = match &kv.key {
                                PropName::Computed(c) => PropName::Computed(ComputedPropName { span: c.span, expr: Box::new(self.constant(&c.expr, seen)?) }),
                                other => other.clone(),
                            };
                            (k, self.constant(&kv.value, seen)?)
                        }
                        Prop::Shorthand(id) => (PropName::Ident(IdentName::new(id.sym.clone(), id.span)), self.constant(&Expr::Ident(id.clone()), seen)?),
                        _ => return None,
                    };
                    props.push(PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp { key: k, value: Box::new(v) }))));
                }
                Expr::Object(ObjectLit { span: o.span, props })
            }
            _ => return None,
        })
    }

    /// A call this pass evaluates, as an argument of another: evaluated within it.
    fn site_expr(&self, e: &Expr, seen: &mut Vec<Key>) -> Option<Expr> {
        let (root, links) = self.chain(e)?;
        self.evaluable(&root, &links, seen).ok().flatten()
    }

    /// A function a call evaluates, standing alone at the program's top level: each local of an
    /// enclosing scope it refers to replaced by its constant value. `Err` names one that is not
    /// constant (or `this`, `arguments` of the scope around an arrow).
    fn close(&self, f: &Expr, seen: &mut Vec<Key>) -> Result<Expr, NotClosed> {
        let mut own = Bound::default();
        f.visit_with(&mut own);
        let mut free = Free { env: self, own: &own.0, seen, err: None, function_depth: 0 };
        let mut out = f.clone();
        out.visit_mut_with(&mut free);
        match free.err {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }
}

/// The bindings an expression declares, at any depth.
#[derive(Default)]
struct Bound(HashSet<Key>);

impl Visit for Bound {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.0.insert(key(&b.id));
    }
    fn visit_fn_decl(&mut self, f: &FnDecl) {
        self.0.insert(key(&f.ident));
        f.visit_children_with(self);
    }
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.0.insert(key(&c.ident));
        c.visit_children_with(self);
    }
    fn visit_fn_expr(&mut self, f: &FnExpr) {
        if let Some(i) = &f.ident {
            self.0.insert(key(i));
        }
        f.visit_children_with(self);
    }
    fn visit_class_expr(&mut self, c: &ClassExpr) {
        if let Some(i) = &c.ident {
            self.0.insert(key(i));
        }
        c.visit_children_with(self);
    }
}

/// Writes in the constant values of the locals of enclosing scopes a function refers to.
struct Free<'a, 'b> {
    env: &'a Env<'a>,
    own: &'a HashSet<Key>,
    seen: &'b mut Vec<Key>,
    err: Option<NotClosed>,
    /// Inside a `function` (its own `this`): 0 is the arrow's own scope.
    function_depth: usize,
}

impl VisitMut for Free<'_, '_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Ident(id) if !self.own.contains(&key(id)) && !self.env.is_top(id) && !self.env.is_global(id) => {
                match self.env.constant(&Expr::Ident(id.clone()), self.seen) {
                    Some(v) => *e = paren(v),
                    None => {
                        self.err.get_or_insert_with(|| format!("it refers to `{}`, a local of the code around it that is not a constant", id.sym));
                    }
                }
            }
            Expr::This(_) if self.function_depth == 0 => {
                self.err.get_or_insert_with(|| "it refers to `this` of the code around it".into());
            }
            _ => e.visit_mut_children_with(self),
        }
    }

    fn visit_mut_function(&mut self, f: &mut Function) {
        self.function_depth += 1;
        f.visit_mut_children_with(self);
        self.function_depth -= 1;
    }

    fn visit_mut_class(&mut self, c: &mut Class) {
        self.function_depth += 1;
        c.visit_mut_children_with(self);
        self.function_depth -= 1;
    }

    /// `{ x }`: the value is `x`.
    fn visit_mut_prop(&mut self, p: &mut Prop) {
        if let Prop::Shorthand(id) = p {
            if !self.own.contains(&key(id)) && !self.env.is_top(id) && !self.env.is_global(id) {
                let mut v = Expr::Ident(id.clone());
                self.visit_mut_expr(&mut v);
                *p = Prop::KeyValue(KeyValueProp { key: PropName::Ident(IdentName::new(id.sym.clone(), id.span)), value: Box::new(v) });
                return;
            }
        }
        p.visit_mut_children_with(self);
    }
}

// ---- AST helpers ---------------------------------------------------------------------------------

fn paren(e: Expr) -> Expr {
    match e {
        Expr::Lit(_) | Expr::Ident(_) | Expr::Paren(_) | Expr::Array(_) | Expr::Object(_) | Expr::Call(_) | Expr::Member(_) | Expr::Tpl(_) | Expr::New(_) => e,
        other => Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(other) }),
    }
}

fn member(obj: Expr, name: &Atom) -> Expr {
    Expr::Member(MemberExpr { span: DUMMY_SP, obj: Box::new(obj), prop: MemberProp::Ident(IdentName::new(name.clone(), DUMMY_SP)) })
}

fn call(callee: Expr, args: Vec<ExprOrSpread>) -> Expr {
    Expr::Call(CallExpr { span: DUMMY_SP, ctxt: SyntaxContext::empty(), callee: Callee::Expr(Box::new(callee)), args, type_args: None })
}

fn num(v: f64) -> Expr {
    Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: v, raw: None }))
}

fn str_lit(s: &str) -> Expr {
    Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: s.into(), raw: None }))
}

/// A number as an expression: NaN, -0 and the infinities exactly.
fn number(v: f64) -> Expr {
    let neg = |e: Expr| Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Minus, arg: Box::new(e) });
    let div = |a: f64, b: f64| Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(Expr::Bin(BinExpr { span: DUMMY_SP, op: BinaryOp::Div, left: Box::new(num(a)), right: Box::new(num(b)) })) });
    if v.is_nan() {
        div(0.0, 0.0)
    } else if v.is_infinite() {
        div(if v > 0.0 { 1.0 } else { -1.0 }, 0.0)
    } else if v == 0.0 && v.is_sign_negative() {
        neg(num(0.0))
    } else if v < 0.0 {
        neg(num(-v))
    } else {
        num(v)
    }
}

/// The elements of a typed array's bytes, each as the shortest number that converts to it.
fn elements(kind: TypedArray, bytes: &[u8]) -> Vec<Expr> {
    macro_rules! each {
        ($t:ty, $f:expr) => {{
            let n = std::mem::size_of::<$t>();
            bytes.chunks_exact(n).map(|c| <$t>::from_ne_bytes(c.try_into().unwrap())).map($f).collect()
        }};
    }
    match kind {
        TypedArray::Int8 => each!(i8, |x| number(x as f64)),
        TypedArray::Uint8 | TypedArray::Uint8Clamped => each!(u8, |x| number(x as f64)),
        TypedArray::Int16 => each!(i16, |x| number(x as f64)),
        TypedArray::Uint16 => each!(u16, |x| number(x as f64)),
        TypedArray::Int32 => each!(i32, |x| number(x as f64)),
        TypedArray::Uint32 => each!(u32, |x| number(x as f64)),
        // The shortest decimal that rounds to the same float32 (`0.3`, not 0.30000001192092896).
        TypedArray::Float32 => each!(f32, |x: f32| if x.is_finite() && x != 0.0 { number(format!("{x}").parse::<f64>().unwrap_or(x as f64)) } else { number(x as f64) }),
        TypedArray::Float64 => each!(f64, number),
    }
}

fn typed_name(kind: TypedArray) -> &'static str {
    match kind {
        TypedArray::Int8 => "Int8Array",
        TypedArray::Uint8 => "Uint8Array",
        TypedArray::Uint8Clamped => "Uint8ClampedArray",
        TypedArray::Int16 => "Int16Array",
        TypedArray::Uint16 => "Uint16Array",
        TypedArray::Int32 => "Int32Array",
        TypedArray::Uint32 => "Uint32Array",
        TypedArray::Float32 => "Float32Array",
        TypedArray::Float64 => "Float64Array",
    }
}

fn is_ident_name(s: &str) -> bool {
    let mut cs = s.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$') && cs.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn global(name: &str, ctxt: SyntaxContext) -> Expr {
    Expr::Ident(Ident::new(Atom::from(name), DUMMY_SP, ctxt))
}

/// The value as an expression of the module whose free globals have `globals` for context.
/// `classes` are the program's struct classes in the runtime's order: their bindings and, for one
/// `new C(f0, f1, …)` builds again, its fields in the constructor's order.
fn write(d: &Data, globals: SyntaxContext, classes: &[(Key, Option<Vec<Atom>>)]) -> Result<Expr, String> {
    Ok(match d {
        Data::Undefined => Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Void, arg: Box::new(num(0.0)) }),
        Data::Null => Expr::Lit(Lit::Null(Null { span: DUMMY_SP })),
        Data::Bool(b) => Expr::Lit(Lit::Bool(Bool { span: DUMMY_SP, value: *b })),
        Data::Number(v) => number(*v),
        Data::String(s) => str_lit(s),
        Data::Array(a) => Expr::Array(ArrayLit { span: DUMMY_SP, elems: a.iter().map(|x| Ok(Some(ExprOrSpread { spread: None, expr: Box::new(write(x, globals, classes)?) }))).collect::<Result<_, String>>()? }),
        Data::Object(o) => Expr::Object(ObjectLit {
            span: DUMMY_SP,
            props: o
                .iter()
                .map(|(k, v)| {
                    // `__proto__` written as a key would set the prototype: a computed key is a member.
                    let key = if k == "__proto__" {
                        PropName::Computed(ComputedPropName { span: DUMMY_SP, expr: Box::new(str_lit(k)) })
                    } else if is_ident_name(k) {
                        PropName::Ident(IdentName::new(Atom::from(k.as_str()), DUMMY_SP))
                    } else {
                        PropName::Str(Str { span: DUMMY_SP, value: k.as_str().into(), raw: None })
                    };
                    Ok(PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp { key, value: Box::new(write(v, globals, classes)?) }))))
                })
                .collect::<Result<_, String>>()?,
        }),
        Data::Bytes(kind, bytes) => {
            let (ctor, elems) = match kind {
                Some(k) => (typed_name(*k), elements(*k, bytes)),
                None => ("Uint8Array", elements(TypedArray::Uint8, bytes)),
            };
            let arr = Expr::Array(ArrayLit { span: DUMMY_SP, elems: elems.into_iter().map(|e| Some(ExprOrSpread { spread: None, expr: Box::new(e) })).collect() });
            let made = Expr::New(NewExpr { span: DUMMY_SP, ctxt: SyntaxContext::empty(), callee: Box::new(global(ctor, globals)), args: Some(vec![ExprOrSpread { spread: None, expr: Box::new(arr) }]), type_args: None });
            match kind {
                Some(_) => made,
                None => member(made, &Atom::from("buffer")),
            }
        }
        Data::Instance(c, fields) => {
            let (class, order) = classes.get(*c).ok_or("an instance of a class the program does not list")?;
            let Some(order) = order else {
                return Err(format!("an instance of `{}`, a struct class whose constructor does not store exactly its arguments in its fields, and without a [comptime.emit]() method", class.0));
            };
            if fields.len() != order.len() || !order.iter().all(|f| fields.iter().any(|(k, _)| k == &**f)) {
                let names: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
                return Err(format!("an instance of `{}` whose own properties ({}) are not the fields its constructor sets ({})", class.0, names.join(", "), order.iter().map(|a| &**a).collect::<Vec<_>>().join(", ")));
            }
            let args = order
                .iter()
                .map(|f| match &fields.iter().find(|(k, _)| k == &**f).unwrap().1 {
                    Data::Number(v) => Ok(ExprOrSpread { spread: None, expr: Box::new(number(*v)) }),
                    _ => Err(format!("an instance of `{}` whose field `{f}` is not a number", class.0)),
                })
                .collect::<Result<_, String>>()?;
            Expr::New(NewExpr { span: DUMMY_SP, ctxt: SyntaxContext::empty(), callee: Box::new(Expr::Ident(Ident::new(class.0.clone(), DUMMY_SP, class.1))), args: Some(args), type_args: None })
        }
        Data::Emitted(inner) => write(inner, globals, classes)?,
    })
}

/// The classes an instance in the value is of.
fn classes_in(d: &Data, out: &mut Vec<usize>) {
    match d {
        Data::Array(a) => a.iter().for_each(|x| classes_in(x, out)),
        Data::Object(o) => o.iter().for_each(|(_, x)| classes_in(x, out)),
        Data::Instance(c, o) => {
            out.push(*c);
            o.iter().for_each(|(_, x)| classes_in(x, out));
        }
        Data::Emitted(x) => classes_in(x, out),
        _ => {}
    }
}

/// An expression's text, minified: what it costs a bundle.
fn text_len(e: &Expr) -> usize {
    let cm: Lrc<SourceMap> = Default::default();
    let mut buf = Vec::new();
    {
        let writer = JsWriter::new(cm.clone(), "\n", &mut buf, None);
        let mut emitter = Emitter { cfg: Config::default().with_minify(true), cm, comments: None, wr: writer };
        let m = Module { span: DUMMY_SP, body: vec![ModuleItem::Stmt(Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(e.clone()) }))], shebang: None };
        let _ = emitter.emit_module(&m);
    }
    buf.len()
}

/// An expression's text with each binding's identity, to tell two expressions apart by what they
/// evaluate (the evaluation cache).
fn identity_text(e: &Expr) -> String {
    struct Mark;
    impl VisitMut for Mark {
        fn visit_mut_ident(&mut self, id: &mut Ident) {
            id.sym = Atom::from(format!("{}${}", id.sym, id.ctxt.as_u32()));
        }
    }
    let mut e = e.clone();
    e.visit_mut_with(&mut Mark);
    let cm: Lrc<SourceMap> = Default::default();
    let mut buf = Vec::new();
    {
        let writer = JsWriter::new(cm.clone(), "\n", &mut buf, None);
        let mut emitter = Emitter { cfg: Config::default().with_minify(true), cm, comments: None, wr: writer };
        let m = Module { span: DUMMY_SP, body: vec![ModuleItem::Stmt(Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(e) }))], shebang: None };
        let _ = emitter.emit_module(&m);
    }
    String::from_utf8(buf).unwrap_or_default()
}

// ---- the sites ----------------------------------------------------------------------------------

/// A call the pass evaluates.
struct SiteRec {
    module: usize,
    span: Span,
    /// Where it is, for the linker's tree-shaking (does it ship?).
    place: Site,
    form: Form,
    /// The function's name, for the report (`hexColor`, `Color.toRgba01`, `comptime(…)()`).
    name: String,
    /// What the program evaluates.
    thunk: Expr,
    /// The binding whose initialiser it is.
    binding: Option<Key>,
    /// That binding is a module's `const`: the value is written there, one module-level binding
    /// already.
    top_const: bool,
}

/// A failure found while the sites are collected: an immediate form that cannot be evaluated.
struct Refused {
    span: Span,
    place: Site,
    why: String,
}

struct Sites<'a> {
    env: &'a Env<'a>,
    module: usize,
    place: Site,
    out: Vec<SiteRec>,
    refused: Vec<Refused>,
    /// The binding a declarator initialises (set while its `init` is visited), and whether it is
    /// a module's `const`.
    binding: Option<(Key, bool)>,
}

impl Sites<'_> {
    fn name(&self, root: &Root) -> String {
        match root {
            Root::Decl(id, _) => id.sym.to_string(),
            Root::Member(x, p, _) => format!("{}.{}", x.sym, p),
            Root::Immediate(..) => "comptime(…)()".into(),
        }
    }

    fn record(&mut self, e: &Expr, root: &Root, thunk: Expr) {
        let form = if matches!(root, Root::Immediate(..)) { Form::Immediate } else { Form::Declaration };
        let span = e.span();
        if span.is_dummy() {
            return;
        }
        let (binding, top_const) = match self.binding.take() {
            Some((k, top)) => (Some(k), top),
            None => (None, false),
        };
        self.out.push(SiteRec { module: self.module, span, place: self.place.clone(), form, name: self.name(root), thunk, binding, top_const });
    }

    fn visit_args(&mut self, args: &[ExprOrSpread]) {
        for a in args {
            a.expr.visit_with(self);
        }
    }

    fn visit_links(&mut self, links: &[Link]) {
        for l in links {
            match l {
                Link::Call(args) => self.visit_args(args),
                Link::Prop(MemberProp::Computed(c)) => c.expr.visit_with(self),
                Link::Prop(_) => {}
            }
        }
    }
}

impl Visit for Sites<'_> {
    fn visit_expr(&mut self, e: &Expr) {
        let binding = self.binding.take();
        let Some((root, links)) = self.env.chain(e) else {
            e.visit_children_with(self);
            return;
        };
        let mut seen = Vec::new();
        match self.env.evaluable(&root, &links, &mut seen) {
            Ok(Some(thunk)) => {
                self.binding = binding;
                self.record(e, &root, thunk);
                return;
            }
            // A link's argument (or a declaration's) is not constant: the chain runs at run time,
            // but the immediate form at its root is still evaluated, its links run on its value.
            Ok(None) => {
                if matches!(root, Root::Immediate(..)) && !links.is_empty() {
                    let r = self.env.root_expr(e);
                    let mut seen = Vec::new();
                    if let Ok(Some(thunk)) = self.env.evaluable(&root, &[], &mut seen) {
                        self.record(r, &root, thunk);
                    }
                    self.visit_links(&links);
                    return;
                }
            }
            Err(why) => {
                let span = self.env.root_expr(e).span();
                self.refused.push(Refused { span, place: self.place.clone(), why });
            }
        }
        // Not evaluated: the arguments are visited for calls of their own, never the chain's
        // spine (`curve(0.3).via` of `curve(0.3).via(t, 1)` is no call to evaluate).
        match &root {
            Root::Decl(_, a) | Root::Member(_, _, a) => self.visit_args(a),
            Root::Immediate(f, a) => {
                f.visit_with(self);
                self.visit_args(a);
            }
        }
        self.visit_links(&links);
    }

    fn visit_var_decl(&mut self, v: &VarDecl) {
        for d in &v.decls {
            d.name.visit_with(self);
            if let Some(init) = &d.init {
                if let Pat::Ident(b) = &d.name {
                    let top = v.kind == VarDeclKind::Const && self.env.is_top(&b.id);
                    self.binding = Some((key(&b.id), top));
                }
                init.visit_with(self);
                self.binding = None;
            }
        }
    }

    fn visit_class_member(&mut self, m: &ClassMember) {
        let saved = self.place.member.clone();
        self.place.member = crate::link::member_name_of(m);
        m.visit_children_with(self);
        self.place.member = saved;
    }
}

// ---- the program the evaluator runs ---------------------------------------------------------------

/// The world a build does not have, and the step counter. Runs first.
const PRELUDE: &str = r#"
const __chisel_count = { n: 0 };
function __chisel_probe() { (++__chisel_count.n & 4095) || __chisel_tick(__chisel_count); }
const __chisel_world = (what) => function () {
  throw new Error("comptime: " + what + " is not there at build: a build has no clock, no randomness and no time zone, and its value would change from one build to the next");
};
Math.random = __chisel_world("Math.random()");
if (typeof performance === "object" && performance !== null) performance.now = __chisel_world("performance.now()");
if (typeof crypto === "object" && crypto !== null) crypto.getRandomValues = __chisel_world("crypto.getRandomValues()");
for (const m of ["getFullYear", "getMonth", "getDate", "getDay", "getHours", "getMinutes", "getSeconds", "getMilliseconds", "getTimezoneOffset", "getYear", "setFullYear", "setMonth", "setDate", "setHours", "setMinutes", "setSeconds", "setMilliseconds", "setYear", "toString", "toDateString", "toTimeString", "toLocaleString", "toLocaleDateString", "toLocaleTimeString"]) {
  if (typeof Date.prototype[m] === "function") Date.prototype[m] = __chisel_world("Date.prototype." + m + "(), of the local time zone,");
}
const __chisel_date = (() => {
  const RealDate = Date;
  const iso = /^\d{4}-\d{2}-\d{2}$|(Z|[+-]\d{2}:\d{2})$/;
  const BuildDate = function (...args) {
    if (new.target === undefined) __chisel_world("Date()")();
    if (args.length === 0) __chisel_world("new Date()")();
    if (args.length > 1) __chisel_world("new Date(year, month, …), of the local time zone,")();
    if (typeof args[0] === "string" && !iso.test(args[0])) __chisel_world("new Date(\"" + args[0] + "\"), of the local time zone,")();
    return Reflect.construct(RealDate, args, new.target);
  };
  BuildDate.prototype = RealDate.prototype;
  BuildDate.UTC = RealDate.UTC;
  BuildDate.now = __chisel_world("Date.now()");
  BuildDate.parse = __chisel_world("Date.parse()");
  return BuildDate;
})();
"#;

/// What evaluates the expressions and lowers their values. Runs last; its first three bindings'
/// values are written in by the pass.
const RUNTIME: &str = r#"
const __chisel_thunks = [];
const __chisel_protos = [];
const __chisel_emit = void 0;
const __chisel_path = [];
function __chisel_refuse(what, at) {
  const e = new Error(what + ", at " + at);
  e.name = "ComptimeRefused";
  throw e;
}
function __chisel_fields(v, at) {
  const out = {};
  for (const k of Object.keys(v)) {
    Object.defineProperty(out, k, { value: __chisel_lower(v[k], at + "." + k), enumerable: true, writable: true, configurable: true });
  }
  return out;
}
function __chisel_lower(v, at) {
  const t = typeof v;
  if (t === "function") __chisel_refuse("a function", at);
  if (t === "symbol") __chisel_refuse("a symbol", at);
  if (t === "bigint") __chisel_refuse("a bigint", at);
  if (v === null || t !== "object") return v;
  if (__chisel_path.indexOf(v) >= 0) __chisel_refuse("a cyclic structure (a value that contains itself)", at);
  if (v instanceof ArrayBuffer) return v;
  if (ArrayBuffer.isView(v)) {
    if (typeof DataView === "function" && v instanceof DataView) __chisel_refuse("a DataView", at);
    return v;
  }
  __chisel_path.push(v);
  try {
    if (Array.isArray(v)) {
      const out = [];
      for (let i = 0; i < v.length; i++) out.push(__chisel_lower(v[i], at + "[" + i + "]"));
      return out;
    }
    const proto = Object.getPrototypeOf(v);
    if (proto === Object.prototype || proto === null) {
      if (Object.getOwnPropertySymbols(v).length > 0) __chisel_refuse("an object with a property keyed by a symbol", at);
      return __chisel_fields(v, at);
    }
    if (__chisel_emit !== undefined && typeof v[__chisel_emit] === "function") {
      return { "\0chisel": -1, value: __chisel_lower(v[__chisel_emit](), at) };
    }
    const c = __chisel_protos.indexOf(proto);
    if (c >= 0) return { "\0chisel": c, value: __chisel_fields(v, at) };
    const ctor = proto !== null && typeof proto.constructor === "function" ? proto.constructor.name : "";
    __chisel_refuse("an instance of " + (ctor ? "`" + ctor + "`" : "a class") + " that is neither a struct class its fields build again nor one with a [comptime.emit]() method", at);
  } finally {
    __chisel_path.pop();
  }
}
globalThis.__chisel_comptime = (i) => __chisel_lower(__chisel_thunks[i](), "the value");
"#;

/// A snippet of the program's own, parsed with its own scope.
fn snippet(cm: &Lrc<SourceMap>, src: &str) -> Vec<ModuleItem> {
    let mut m = crate::parse::parse_module(cm, OWN_FILE, src).expect("the comptime runtime parses");
    let mut program = Program::Module(std::mem::take(&mut m));
    program.visit_mut_with(&mut resolver(Mark::new(), Mark::new(), false));
    match program {
        Program::Module(m) => m.body,
        Program::Script(_) => unreachable!(),
    }
}

/// The declarator of `name` among top-level items.
fn declarator<'m>(items: &'m mut [ModuleItem], name: &str) -> Option<&'m mut VarDeclarator> {
    items.iter_mut().find_map(|i| match i {
        ModuleItem::Stmt(Stmt::Decl(Decl::Var(v))) => v.decls.iter_mut().find(|d| matches!(&d.name, Pat::Ident(b) if &*b.id.sym == name)),
        _ => None,
    })
}

/// The counter's step at each function's entry and each loop's iteration.
struct Ticks {
    step: Stmt,
}

impl Ticks {
    fn prepend(&self, stmts: &mut Vec<Stmt>) {
        // After a directive prologue (`"use strict"`), which must stay first.
        let at = stmts.iter().take_while(|s| matches!(s, Stmt::Expr(e) if matches!(&*e.expr, Expr::Lit(Lit::Str(_))))).count();
        stmts.insert(at, self.step.clone());
    }

    fn body(&self, s: &mut Box<Stmt>) {
        let inner = std::mem::replace(&mut **s, Stmt::Empty(EmptyStmt { span: DUMMY_SP }));
        **s = Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts: vec![self.step.clone(), inner] });
    }
}

impl VisitMut for Ticks {
    fn visit_mut_function(&mut self, f: &mut Function) {
        f.visit_mut_children_with(self);
        if let Some(b) = &mut f.body {
            self.prepend(&mut b.stmts);
        }
    }

    fn visit_mut_constructor(&mut self, c: &mut Constructor) {
        c.visit_mut_children_with(self);
        if let Some(b) = &mut c.body {
            self.prepend(&mut b.stmts);
        }
    }

    fn visit_mut_arrow_expr(&mut self, a: &mut ArrowExpr) {
        a.visit_mut_children_with(self);
        match &mut *a.body {
            ArrowFunctionBody::FunctionBody(b) => self.prepend(&mut b.stmts),
            ArrowFunctionBody::Expr(e) => {
                let e = std::mem::replace(&mut **e, Expr::Invalid(Invalid { span: DUMMY_SP }));
                // The return at the expression's place: a stack's position is the function's.
                *a.body = ArrowFunctionBody::FunctionBody(FunctionBody { span: DUMMY_SP, stmts: vec![self.step.clone(), Stmt::Return(ReturnStmt { span: e.span(), arg: Some(Box::new(e)) })] });
            }
        }
    }

    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        s.visit_mut_children_with(self);
        match s {
            Stmt::For(f) => self.body(&mut f.body),
            Stmt::ForIn(f) => self.body(&mut f.body),
            Stmt::ForOf(f) => self.body(&mut f.body),
            Stmt::While(w) => self.body(&mut w.body),
            Stmt::DoWhile(w) => self.body(&mut w.body),
            _ => {}
        }
    }
}

/// Every span of a node gone.
struct NoSpans;

impl VisitMut for NoSpans {
    fn visit_mut_span(&mut self, s: &mut Span) {
        *s = DUMMY_SP;
    }
}

/// A global's free references made references to a binding of the program's.
struct Rename<'a> {
    from: &'a str,
    to: &'a Ident,
    unresolved: &'a HashSet<SyntaxContext>,
}

impl VisitMut for Rename<'_> {
    fn visit_mut_ident(&mut self, id: &mut Ident) {
        if &*id.sym == self.from && self.unresolved.contains(&id.ctxt) {
            let span = id.span;
            *id = self.to.clone();
            id.span = span;
        }
    }
}

/// The program for `thunks`, its real names, and the struct classes its runtime lists.
fn program(graph: &ModuleGraph, shaker: &dyn Shaker, ctx: &Ctx, thunks: &[Expr]) -> (Module, HashMap<BytePos, String>, Vec<Key>) {
    let mut prelude = snippet(ctx.cm, PRELUDE);
    // The probe's statement, and the probe gone.
    let at = prelude.iter().position(|i| matches!(i, ModuleItem::Stmt(Stmt::Decl(Decl::Fn(f))) if &*f.ident.sym == "__chisel_probe")).expect("the probe");
    let ModuleItem::Stmt(Stmt::Decl(Decl::Fn(probe))) = prelude.remove(at) else { unreachable!() };
    let mut step = probe.function.body.expect("the probe's body").stmts.into_iter().next().expect("the probe's statement");
    // No place of its own: a stack names the function it counts in.
    step.visit_mut_with(&mut NoSpans);
    // The program's `Date` is the prelude's (a global binding the engine may resolve as it
    // compiles, which the prelude cannot replace).
    let date = declarator(&mut prelude, "__chisel_date").and_then(|d| match &d.name {
        Pat::Ident(b) => Some(b.id.clone()),
        _ => None,
    });

    let mut runtime = snippet(ctx.cm, RUNTIME);
    let arrows = thunks
        .iter()
        .map(|t| Some(ExprOrSpread { spread: None, expr: Box::new(Expr::Arrow(ArrowExpr { span: DUMMY_SP, ctxt: SyntaxContext::empty(), params: vec![], body: Box::new(ArrowFunctionBody::Expr(Box::new(t.clone()))), is_async: false, is_generator: false, type_params: None, return_type: None })) }))
        .collect();
    declarator(&mut runtime, "__chisel_thunks").unwrap().init = Some(Box::new(Expr::Array(ArrayLit { span: DUMMY_SP, elems: arrows })));
    let emit = member(Expr::Ident(Ident::new(ctx.comptime.0.clone(), DUMMY_SP, ctx.comptime.1)), &Atom::from(ctx.emit));
    declarator(&mut runtime, "__chisel_emit").unwrap().init = Some(Box::new(emit));

    let mut body = shaker.program(graph, runtime.iter().collect());
    // The struct classes the program defines that a value can be written as.
    let mut classes = Vec::new();
    for item in &body {
        if let ModuleItem::Stmt(Stmt::Decl(Decl::Class(c))) = item {
            if graph.types.structs.contains_key(&c.class.span.lo) || ctx.legacy.as_ref() == Some(&key(&c.ident)) {
                classes.push(key(&c.ident));
            }
        }
    }
    let protos = classes.iter().map(|k| Some(ExprOrSpread { spread: None, expr: Box::new(member(Expr::Ident(Ident::new(k.0.clone(), DUMMY_SP, k.1)), &Atom::from("prototype"))) })).collect();
    declarator(&mut runtime, "__chisel_protos").unwrap().init = Some(Box::new(Expr::Array(ArrayLit { span: DUMMY_SP, elems: protos })));

    let mut ticks = Ticks { step };
    let unresolved: HashSet<SyntaxContext> = graph.modules.iter().map(|m| m.unresolved_ctxt).collect();
    for item in body.iter_mut() {
        item.visit_mut_with(&mut ticks);
        if let Some(date) = &date {
            item.visit_mut_with(&mut Rename { from: "Date", to: date, unresolved: &unresolved });
        }
    }
    if let Some(d) = declarator(&mut runtime, "__chisel_thunks") {
        d.init.visit_mut_with(&mut ticks);
    }
    let mut items = prelude;
    items.append(&mut body);
    items.append(&mut runtime);
    let names = crate::real_names::collect(std::iter::once(&Module { span: DUMMY_SP, body: items.clone(), shebang: None }));
    let mut program = Program::Module(Module { span: DUMMY_SP, body: items, shebang: None });
    program.mutate(hygiene());
    let Program::Module(m) = program else { unreachable!() };
    (m, names, classes)
}

// ---- the pass -----------------------------------------------------------------------------------

/// What the pass did (`CHISEL_COMPTIME_LOG`).
#[derive(Default, Debug)]
pub struct Report {
    /// Each call that ships, by function: folded (and how long its value is), or kept and why.
    pub sites: Vec<(String, String, String)>,
    /// The calls found, shipping or not.
    pub found: usize,
    /// Expressions evaluated (after the cache), and the time of the program's build and their
    /// evaluation.
    pub evaluated: usize,
    pub time: Duration,
    /// The scan for the calls, and the tree-shaking that says which ship.
    pub scan: Duration,
    /// The program's build (its tree-shaking, its counter, its names), within `time`.
    pub build: Duration,
    pub shake: Duration,
    /// The whole pass, the values written back included.
    pub total: Duration,
    /// The calls in code that does not ship, not evaluated.
    pub unshipped: Vec<(String, String)>,
    pub program_bytes: usize,
}

impl Report {
    pub fn text(&self) -> String {
        let mut by: std::collections::BTreeMap<(String, String), usize> = Default::default();
        for (f, what, _) in &self.sites {
            *by.entry((f.clone(), what.clone())).or_default() += 1;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let mut out = format!(
            "comptime: {} calls that ship ({} found), {} evaluations in {:.1} ms (the program's build {:.1} ms, {} bytes); the pass {:.1} ms: scan {:.1}, shake {:.1}\n",
            self.sites.len(),
            self.found,
            self.evaluated,
            ms(self.time),
            ms(self.build),
            self.program_bytes,
            ms(self.total),
            ms(self.scan),
            ms(self.shake)
        );
        for ((f, what), n) in by {
            out += &format!("  {f}: {what} ×{n}\n");
        }
        for (f, what, at) in &self.sites {
            out += &format!("    {at}: {f}: {what}\n");
        }
        for (f, at) in &self.unshipped {
            out += &format!("    {at}: {f}: does not ship\n");
        }
        out
    }
}

fn loc(cm: &Lrc<SourceMap>, span: Span) -> String {
    match cm.try_lookup_char_pos(span.lo) {
        Ok(l) => format!("{}:{}:{}", l.file.name, l.line, l.col_display + 1),
        Err(_) => "<unknown>".into(),
    }
}

fn snippet_of(cm: &Lrc<SourceMap>, span: Span) -> String {
    let s = cm.span_to_snippet(span).unwrap_or_default();
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(59).collect::<String>())
    } else {
        s
    }
}

/// Runs the pass over every module of `graph` (identities unified). The errors fail the build.
pub fn run(graph: &mut ModuleGraph, ctx: &Ctx, shaker: &dyn Shaker, diagnostics: &mut Vec<String>) -> anyhow::Result<Report> {
    let begun = Instant::now();
    let mut scan = Scan::default();
    for m in &graph.modules {
        scan.top.insert(m.top_level_ctxt);
        scan.unresolved.insert(m.unresolved_ctxt);
        m.module.visit_with(&mut Collect { scan: &mut scan, comptime: &ctx.comptime, depth: 0 });
    }
    let mut report = Report::default();
    let env = Env { scan: &scan, comptime: &ctx.comptime };

    // The calls, where an evaluator is.
    let mut sites = Vec::new();
    let mut refused = Vec::new();
    if ctx.evaluate.is_some() && ctx.options.evaluate {
        for (mid, m) in graph.modules.iter().enumerate() {
            for (item, it) in m.module.body.iter().enumerate() {
                let mut v = Sites { env: &env, module: mid, place: Site { module: mid, item, member: None }, out: Vec::new(), refused: Vec::new(), binding: None };
                it.visit_with(&mut v);
                sites.append(&mut v.out);
                refused.append(&mut v.refused);
            }
        }
    }
    report.found = sites.len();
    report.scan = begun.elapsed();
    let found: Vec<(String, String)> = sites.iter().map(|s| (s.name.clone(), loc(ctx.cm, s.span))).collect();
    // Only what ships is evaluated: a call in code nothing reaches is dropped with it.
    let mut errors = Vec::new();
    if !sites.is_empty() || !refused.is_empty() {
        let shaking = Instant::now();
        sites.retain(|s| shaker.ships(graph, &s.place));
        refused.retain(|r| shaker.ships(graph, &r.place));
        report.shake = shaking.elapsed();
        report.unshipped = found.into_iter().filter(|(_, at)| !sites.iter().any(|s| loc(ctx.cm, s.span) == *at)).collect();
    }
    let started = Instant::now();
    for r in &refused {
        errors.push(format!("{}: comptime: {}: cannot be evaluated at build: {}", loc(ctx.cm, r.span), snippet_of(ctx.cm, r.span), r.why));
    }

    let mut replace: HashMap<(usize, u32, u32), Expr> = HashMap::new();
    let mut hoisted: Vec<Vec<(Data, Ident, Expr, usize)>> = vec![Vec::new(); graph.modules.len()];
    if let (Some(evaluate), false) = (ctx.evaluate, sites.is_empty()) {
        // One evaluation per distinct expression.
        let mut texts: HashMap<String, usize> = HashMap::new();
        let mut thunks: Vec<Expr> = Vec::new();
        let index: Vec<usize> = sites
            .iter()
            .map(|s| {
                let t = identity_text(&s.thunk);
                *texts.entry(t).or_insert_with(|| {
                    thunks.push(s.thunk.clone());
                    thunks.len() - 1
                })
            })
            .collect();
        let building = Instant::now();
        let (module, names, classes) = program(graph, shaker, ctx, &thunks);
        report.program_bytes = text_len_module(&module);
        report.build = building.elapsed();
        let sandbox = Sandbox { module: &module, cm: ctx.cm, names: &names, count: thunks.len(), options: ctx.options };
        let mut results = match evaluate(&sandbox) {
            Ok(r) => Some(r),
            Err(why) => {
                diagnostics.push(format!("comptime: nothing was evaluated at build: {why}"));
                None
            }
        };
        let mut classes_of: Vec<Vec<Key>> = vec![classes.clone(); thunks.len()];
        // A program that fails as it loads fails each of its expressions: each one that failed so
        // is tried in a program of its own, which defines what it needs alone.
        if let Some(results) = &mut results {
            if thunks.len() > 1 && results.iter().any(|r| matches!(r, Err(f) if f.load)) {
                for i in 0..thunks.len() {
                    if !matches!(&results[i], Err(f) if f.load) {
                        continue;
                    }
                    let (module, names, classes) = program(graph, shaker, ctx, std::slice::from_ref(&thunks[i]));
                    let sandbox = Sandbox { module: &module, cm: ctx.cm, names: &names, count: 1, options: ctx.options };
                    if let Ok(mut one) = evaluate(&sandbox) {
                        results[i] = one.remove(0);
                        classes_of[i] = classes;
                    }
                }
            }
        }
        report.evaluated = thunks.len();
        // The struct classes a value can be written as `new C(…)` of: the inliner's analysis, made
        // only for values that hold an instance.
        let mut instances = false;
        for r in results.iter().flatten().flatten() {
            let mut cs = Vec::new();
            classes_in(r, &mut cs);
            instances |= !cs.is_empty();
        }
        let rebuildable = if instances { crate::inline::rebuildable(graph, ctx.legacy.clone()) } else { HashMap::new() };
        let classes_of: Vec<Vec<(Key, Option<Vec<Atom>>)>> = classes_of
            .into_iter()
            .map(|cs| cs.into_iter().map(|k| {
                let fields = rebuildable.get(&k).map(|(_, f)| f.clone());
                (k, fields)
            }).collect())
            .collect();
        if let Some(results) = results {
            // The bindings whose members the program calls or writes (a chain that continues).
            let mut uses = Uses::default();
            if sites.iter().any(|s| s.binding.is_some()) {
                for m in &graph.modules {
                    m.module.visit_with(&mut uses);
                }
            }
            for (s, &i) in sites.iter().zip(&index) {
                let at = loc(ctx.cm, s.span);
                let text = snippet_of(ctx.cm, s.span);
                let data = match &results[i] {
                    Ok(d) => d,
                    Err(f) => {
                        errors.push(format!("{at}: comptime: {text}: {}", f.message));
                        continue;
                    }
                };
                let globals = graph.modules[s.module].unresolved_ctxt;
                let expr = match write(data, globals, &classes_of[i]) {
                    Ok(e) => e,
                    Err(why) => {
                        errors.push(format!("{at}: comptime: {text}: the value cannot be written: {why}"));
                        continue;
                    }
                };
                let len = text_len(&expr);
                let call_len = (s.span.hi.0 - s.span.lo.0) as usize;
                if len > ctx.options.max_bytes || (s.form == Form::Declaration && len > ctx.options.small.max(ctx.options.growth * call_len)) {
                    let msg = format!("{at}: comptime: {text}: its value is {len} bytes as text, more than {}", if len > ctx.options.max_bytes { format!("the cap of {} bytes", ctx.options.max_bytes) } else { format!("{} times the call ({call_len} bytes) and {} bytes", ctx.options.growth, ctx.options.small) });
                    if s.form == Form::Immediate {
                        errors.push(msg);
                    } else {
                        diagnostics.push(format!("{msg}: left a call (`comptime(() => …)()` computes it at build whatever its size)"));
                        report.sites.push((s.name.clone(), "kept: too large".into(), at));
                    }
                    continue;
                }
                if let Some(b) = &s.binding {
                    if !data.primitive() && uses.written.contains(b) {
                        report.sites.push((s.name.clone(), "kept: its value's members are written".into(), at));
                        continue;
                    }
                    // What `[comptime.emit]()` wrote stands for an object only in what it has: a
                    // binding of it whose methods are called, or whose other members are read,
                    // goes on with the object.
                    let others = match data {
                        Data::Emitted(inner) => match &**inner {
                            Data::Object(fields) => uses.any.contains(b) || uses.read.get(b).is_some_and(|names| names.iter().any(|n| !fields.iter().any(|(k, _)| k == &**n))),
                            _ => uses.any.contains(b) || uses.read.contains_key(b),
                        },
                        _ => false,
                    };
                    if data.emitted() && (others || uses.called.contains(b)) {
                        report.sites.push((s.name.clone(), "kept: the chain continues through its binding".into(), at));
                        continue;
                    }
                }
                let what = if data.primitive() { "folded".to_string() } else { format!("folded ({len} bytes)") };
                report.sites.push((s.name.clone(), what, at));
                let replacement = if data.primitive() || s.top_const {
                    expr
                } else {
                    let list = &mut hoisted[s.module];
                    let id = match list.iter().find(|(d, ..)| d.same(data)) {
                        Some((_, id, ..)) => id.clone(),
                        None => {
                            let id = Ident::new(Atom::from(format!("__chisel_ct{}", list.len())), DUMMY_SP, graph.modules[s.module].top_level_ctxt);
                            list.push((data.clone(), id.clone(), expr, s.place.item));
                            id
                        }
                    };
                    if let Some(h) = list.iter_mut().find(|(_, i, ..)| i.sym == id.sym) {
                        h.3 = h.3.min(s.place.item);
                    }
                    Expr::Ident(id)
                };
                replace.insert((s.module, s.span.lo.0, s.span.hi.0), replacement);
            }
            // The struct classes a hoisted value builds: declared after its first use in the same
            // module, it goes after them.
            for (mid, list) in hoisted.iter_mut().enumerate() {
                for (data, _, _, at) in list.iter_mut() {
                    let mut cs = Vec::new();
                    classes_in(data, &mut cs);
                    for c in cs {
                        let Some(k) = classes.get(c) else { continue };
                        if let Some(j) = graph.modules[mid].module.body.iter().position(|i| matches!(i, ModuleItem::Stmt(Stmt::Decl(Decl::Class(cd)))  if key(&cd.ident) == *k) || matches!(i, ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) if matches!(&e.decl, Decl::Class(cd) if key(&cd.ident) == *k))) {
                            *at = (*at).max(j + 1);
                        }
                    }
                }
            }
        }
    }
    for s in &sites {
        if !replace.contains_key(&(s.module, s.span.lo.0, s.span.hi.0)) && !report.sites.iter().any(|(_, _, a)| *a == loc(ctx.cm, s.span)) {
            report.sites.push((s.name.clone(), "kept: not evaluated".into(), loc(ctx.cm, s.span)));
        }
    }
    report.time = started.elapsed();
    if !errors.is_empty() {
        anyhow::bail!("{}", errors.join("\n"));
    }

    // The values in place, the hoisted ones declared, the wrappers gone.
    for (mid, m) in graph.modules.iter_mut().enumerate() {
        let mut r = Replace { module: mid, replace: &replace, comptime: &ctx.comptime, emit: ctx.emit };
        m.module.visit_mut_with(&mut r);
        let mut list = std::mem::take(&mut hoisted[mid]);
        list.sort_by_key(|(_, _, _, at)| std::cmp::Reverse(*at));
        // Inserted from the last place back, each value before the item it is first used in.
        let mut by_place: Vec<(usize, Vec<ModuleItem>)> = Vec::new();
        for (_, id, expr, at) in list {
            let decl = ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(VarDecl {
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                kind: VarDeclKind::Const,
                declare: false,
                decls: vec![VarDeclarator { span: DUMMY_SP, name: Pat::Ident(BindingIdent { id, type_ann: None }), init: Some(Box::new(expr)), definite: false }],
            }))));
            match by_place.last_mut() {
                Some((p, items)) if *p == at => items.push(decl),
                _ => by_place.push((at, vec![decl])),
            }
        }
        for (at, items) in by_place {
            let at = at.min(m.module.body.len());
            for (j, item) in items.into_iter().enumerate() {
                m.module.body.insert(at + j, item);
            }
        }
    }
    report.total = begun.elapsed();
    Ok(report)
}

fn text_len_module(m: &Module) -> usize {
    m.body.iter().map(|i| match i {
        ModuleItem::Stmt(s) => stmt_len(s),
        _ => 0,
    }).sum()
}

fn stmt_len(s: &Stmt) -> usize {
    let cm: Lrc<SourceMap> = Default::default();
    let mut buf = Vec::new();
    {
        let writer = JsWriter::new(cm.clone(), "\n", &mut buf, None);
        let mut emitter = Emitter { cfg: Config::default().with_minify(true), cm, comments: None, wr: writer };
        let m = Module { span: DUMMY_SP, body: vec![ModuleItem::Stmt(s.clone())], shebang: None };
        let _ = emitter.emit_module(&m);
    }
    buf.len()
}

/// The bindings the program calls a member of (`b.m(…)`) or writes one of (`b.x = …`, `b.x++`,
/// `delete b.x`), and the members it reads of each (`b.x`; a computed one, `b[k]`, is any).
#[derive(Default)]
struct Uses {
    called: HashSet<Key>,
    written: HashSet<Key>,
    read: HashMap<Key, HashSet<Atom>>,
    any: HashSet<Key>,
}

fn base_of(e: &Expr) -> Option<Key> {
    match unparen(e) {
        Expr::Ident(id) => Some(key(id)),
        Expr::Member(m) => base_of(&m.obj),
        _ => None,
    }
}

impl Visit for Uses {
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        if let Expr::Ident(id) = unparen(&m.obj) {
            match &m.prop {
                MemberProp::Ident(n) => _ = self.read.entry(key(id)).or_default().insert(n.sym.clone()),
                _ => _ = self.any.insert(key(id)),
            }
        }
        m.visit_children_with(self);
    }

    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if let Expr::Member(m) = unparen(callee) {
                if let Some(k) = base_of(&m.obj) {
                    self.called.insert(k);
                }
            }
        }
        c.visit_children_with(self);
    }

    fn visit_simple_assign_target(&mut self, t: &SimpleAssignTarget) {
        if let SimpleAssignTarget::Member(m) = t {
            if let Some(k) = base_of(&m.obj) {
                self.written.insert(k);
            }
        }
        t.visit_children_with(self);
    }

    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Member(m) = unparen(&u.arg) {
            if let Some(k) = base_of(&m.obj) {
                self.written.insert(k);
            }
        }
        u.visit_children_with(self);
    }

    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete {
            if let Expr::Member(m) = unparen(&u.arg) {
                if let Some(k) = base_of(&m.obj) {
                    self.written.insert(k);
                }
            }
        }
        u.visit_children_with(self);
    }
}

/// The values in place of their calls, and every `comptime(f)` as `f`; a class's
/// `[comptime.emit]` method removed.
struct Replace<'a> {
    module: usize,
    replace: &'a HashMap<(usize, u32, u32), Expr>,
    comptime: &'a Key,
    emit: &'a str,
}

impl VisitMut for Replace<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        let span = e.span();
        if !span.is_dummy() {
            if let Some(v) = self.replace.get(&(self.module, span.lo.0, span.hi.0)) {
                *e = paren(v.clone());
                return;
            }
        }
        e.visit_mut_children_with(self);
        if let Some(f) = wrapped(e, self.comptime) {
            *e = paren(f.clone());
        }
    }

    fn visit_mut_class_members(&mut self, members: &mut Vec<ClassMember>) {
        members.retain(|m| {
            let ClassMember::Method(m) = m else { return true };
            let PropName::Computed(c) = &m.key else { return true };
            !matches!(unparen(&c.expr), Expr::Member(MemberExpr { obj, prop: MemberProp::Ident(p), .. }) if &*p.sym == self.emit && matches!(unparen(obj), Expr::Ident(id) if key(id) == *self.comptime))
        });
        members.visit_mut_children_with(self);
    }
}
