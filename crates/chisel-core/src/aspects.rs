//! Aspects: what a build knows of an SDK's attachable classes, and the two things it does with it.
//!
//! An *aspect class* is a class whose `extends` chain reaches the SDK's aspect base
//! (`vocab::Aspects::base`). The SDK attaches an instance to a *host* (a node, a scene), keeps it in
//! the host's store by its class and, under the class's *accessor name* (`static aspect = "body"`),
//! as a property of the host. Every frame it calls the instance's update methods. The linker has
//! unified every identity when this pass runs, so it sees every class of the program at once:
//!
//! - **Lookups** (`get`, `has`). `host.get(Body)` asks the store, a call and a map lookup;
//!   `host.body` is the same object, one cached property read. A call `R.get(C)` / `R.has(C)`
//!   whose argument names an aspect class `C` with a literal accessor name is rewritten to the
//!   property, behind the tests that make the property the store's answer; where one fails, the
//!   call is made, so the program computes what it computed:
//!   * *The receiver is a host.* `this.node` / `this.scene` (the vocabulary's `hosts`) inside an
//!     aspect class's own code is one. A binding, `this`, or a host property of one (`n`,
//!     `bot.node`) may be anything with a `get` (a `Map`): tested by the field only hosts have,
//!     `n._aspects !== void 0`. Such a receiver is read more than once, which is why it must be
//!     one of these forms; any other receiver stays the call.
//!   * *The property is the class's.* It is when the name is `C`'s alone: no other aspect class
//!     of the program has it, and every aspect class's name is known. A subclass inherits its
//!     parent's name, so a class something extends shares it (`get(Base)` misses on a host that
//!     carries a `Sub`, where the property hits): tested by the instance's class,
//!     `n.body.constructor === Body`, which names the store's entry for `Body` exactly (an attach
//!     replaces a class's instance).
//!
//!   So `this.node.get(Body)` in an aspect is `this.node.body` when the name is `Body`'s alone,
//!   `n.get(Body)` is `(n._aspects !== void 0 ? n.body : n.get(Body))`, and a shared name adds
//!   `n.body !== void 0 && n.body.constructor === Body` to the test. `has` answers
//!   `n.body !== void 0`, or `true` once the class is tested.
//!
//! - **Loops** (`ticks`). The SDK ticks a phase class by class, each class's instances by a loop
//!   of three parameters: the instances (a removed one is null), how many of them to tick and
//!   the step. For each aspect class that declares an update method itself, the pass adds the loop
//!   as a static field next to the method it was made from:
//!
//!   ```text
//!   static _tickUpdate = [this.prototype.update, function (items, n, dt) {
//!       tick: for (let i = 0; i < n; i++) {
//!           const a = items[i];
//!           if (a === null) continue;
//!           { /* the body of update, `this` written `a`, a `return` a `continue tick` */ }
//!       }
//!   }];
//!   ```
//!
//!   A class that declares no update method of its own and inherits one gets a loop of its own
//!   too, the same code: a loop then meets one class's instances, one layout (an engine's
//!   guards of the fields are proved for one). And `super.update(dt)` as a statement of the
//!   method is the parent's method written in its place, when that can move too:
//!
//!   ```text
//!   up: { const dt2 = dt; /* the parent's body, a `return` a `break up` */ }
//!   ```
//!
//!   which is what the call runs while the parent's method is the one it was written from. The
//!   loop says how many classes up it reaches, a third element (`[method, loop, 1]`): the SDK
//!   uses it while each of those methods is still its class's own loop's (`_tickUpdate[0]` of the
//!   class that declares it). Both are an SDK's of schema 6 on (one that names no `skip`).
//!
//!   An SDK whose aspects say on the instance whether they tick in a paused frame names that field
//!   (`skip`, schemas 4 and 5): its loops take a fourth parameter, whether the frame is paused,
//!   and test `a === null || paused && !a.<skip>`. From schema 6 the SDK skips a paused class's
//!   whole batch itself, and the loop reads nothing of the instance but what the method reads.
//!
//!   The SDK uses the loop while the class's method is the one named beside it (an override in a
//!   class this pass did not see, a prototype changed at run time: the generic loop). The body is
//!   written into the loop when it can be moved there: a method (no generator, no `async`) of at
//!   most one plain parameter, with no `super`, `arguments`, `new.target`, `var`, function or class
//!   declaration, and at most [`BODY`] nodes; any other is called, `a.update(dt)`, from a loop
//!   that still meets one class only. A class that extends the vocabulary's `single` base (a
//!   system: one instance a scene) gets no loop: there is nothing to batch. The loop's element is
//!   declared an instance of its class by its identity (`Declared::instances`), which it is: the
//!   owned values know of it what they know of `this` in the method.
//!
//! Neither rewrite changes what a program computes. Both key on the SDK's vocabulary and are off
//! without it.

use std::collections::{HashMap, HashSet};

use swc_core::atoms::Atom;
use swc_core::common::{BytePos, Mark, Spanned, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::graph::ModuleGraph;
use crate::vocab;

type Key = (Atom, SyntaxContext);

/// The most nodes (expressions and statements) of an update method whose body is written into its
/// class's loop; a longer one is called from the loop.
pub const BODY: usize = 600;

/// What the pass did: `CHISEL_ASPECTS_LOG` prints it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    /// The aspect classes of the program.
    pub classes: usize,
    /// Lookups rewritten to the host's property; those of them that test the receiver for a
    /// host, and those that test the instance's class.
    pub lookups: usize,
    pub guarded: usize,
    pub checked: usize,
    /// Lookups of an aspect class left as calls: the receiver is no form the pass reads more
    /// than once, or the class has no literal accessor name.
    pub receiver: usize,
    pub unnamed: usize,
    /// Loops made, and those of them with the method's body written in.
    pub loops: usize,
    pub inlined: usize,
}

impl Stats {
    pub fn report(&self) -> String {
        format!(
            "aspects: {} classes; lookups: {} rewritten ({} test the receiver, {} the instance's class), kept as calls: {} for their receiver, {} for a class with no literal name; loops: {} ({} with the body written in)\n",
            self.classes, self.lookups, self.guarded, self.checked, self.receiver, self.unnamed, self.loops, self.inlined
        )
    }
}

fn key(id: &Ident) -> Key {
    (id.sym.clone(), id.ctxt)
}

fn fresh(name: &str) -> Ident {
    Ident::new(Atom::from(name), DUMMY_SP, SyntaxContext::empty().apply_mark(Mark::new()))
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        _ => e,
    }
}

fn void0() -> Expr {
    Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Void, arg: Box::new(Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: 0.0, raw: None }))) })
}

fn member(obj: Expr, name: &str) -> Expr {
    Expr::Member(MemberExpr { span: DUMMY_SP, obj: Box::new(obj), prop: MemberProp::Ident(IdentName::new(Atom::from(name), DUMMY_SP)) })
}

fn bin(left: Expr, op: BinaryOp, right: Expr) -> Expr {
    Expr::Bin(BinExpr { span: DUMMY_SP, op, left: Box::new(left), right: Box::new(right) })
}

fn paren(e: Expr) -> Expr {
    Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(e) })
}

/// A name that can follow a dot.
fn ident_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c == '$' || c.is_ascii_alphabetic()) && chars.all(|c| c == '_' || c == '$' || c.is_ascii_alphanumeric())
}

// -------------------------------------------------------------------------------------------------
// The classes

/// A class declaration of the program.
struct ClassInfo {
    /// The binding it extends, when `extends` names one.
    parent: Option<Key>,
    /// Its own `static <name> = …`: the literal, or `None` for any other value.
    named: Option<Option<String>>,
    /// The update methods it declares itself (the vocabulary's `ticks`), by name.
    ticks: HashMap<String, Function>,
    /// The static fields it declares itself.
    statics: HashSet<String>,
}

/// Every class declaration (at any depth), and the bindings an `extends` that is no plain name
/// mentions (a mixin's argument: `extends Mixin(Body)`), which count as extended.
struct Classes<'a> {
    name: &'a str,
    /// The update methods' names (the vocabulary's `ticks`).
    ticks: &'a std::collections::BTreeMap<String, String>,
    classes: HashMap<Key, ClassInfo>,
    mentioned: HashSet<Key>,
    /// The parents of the classes with no binding the table knows (a class expression): extended.
    anonymous: Vec<Key>,
}

struct Idents<'a>(&'a mut HashSet<Key>);

impl Visit for Idents<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        self.0.insert(key(id));
    }
}

impl Classes<'_> {
    fn class(&mut self, ident: Option<&Ident>, class: &Class) {
        let parent = match class.super_class.as_deref().map(unparen) {
            Some(Expr::Ident(p)) => Some(key(p)),
            Some(other) => {
                other.visit_with(&mut Idents(&mut self.mentioned));
                None
            }
            None => None,
        };
        let named = class.body.iter().find_map(|m| match m {
            ClassMember::ClassProp(p) if p.is_static && matches!(&p.key, PropName::Ident(k) if k.sym == *self.name) => Some(match p.value.as_deref().map(unparen) {
                Some(Expr::Lit(Lit::Str(s))) => s.value.as_str().map(str::to_string),
                _ => None,
            }),
            _ => None,
        });
        let mut ticks = HashMap::new();
        let mut statics = HashSet::new();
        for m in &class.body {
            match m {
                ClassMember::Method(m) if !m.is_static && m.kind == MethodKind::Method && m.function.body.is_some() => {
                    if let PropName::Ident(k) = &m.key {
                        if self.ticks.contains_key(k.sym.as_str()) {
                            ticks.insert(k.sym.to_string(), (*m.function).clone());
                        }
                    }
                }
                ClassMember::ClassProp(p) if p.is_static => {
                    if let PropName::Ident(k) = &p.key {
                        statics.insert(k.sym.to_string());
                    }
                }
                _ => {}
            }
        }
        match ident {
            Some(id) => _ = self.classes.insert(key(id), ClassInfo { parent, named, ticks, statics }),
            None => self.anonymous.extend(parent),
        }
    }
}

impl Visit for Classes<'_> {
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.class(Some(&c.ident), &c.class);
        c.visit_children_with(self);
    }
    fn visit_class_expr(&mut self, c: &ClassExpr) {
        // A class expression's own name binds inside it only: no binding the program calls it by.
        self.class(None, &c.class);
        c.visit_children_with(self);
    }
}

/// An aspect class's accessor name.
#[derive(Clone, PartialEq)]
enum Name {
    /// No class of its chain declares one (an abstract base, an aspect with no accessor): a host
    /// carries it under no property.
    Absent,
    Known(String),
    /// Declared, with a value that is no string literal: any name.
    Unknown,
}

/// The aspect classes: each one's accessor name, and whether a lookup by the class may be the
/// property.
struct Table {
    /// Every aspect class, with its name.
    names: HashMap<Key, Name>,
    /// The classes whose lookup is the property: the name is theirs alone.
    exact: HashSet<Key>,
    /// The classes that extend the `single` base (systems).
    single: HashSet<Key>,
}

impl Table {
    fn of(found: &Classes, base: &Key, single: Option<&Key>) -> Table {
        // Whether `k`'s chain reaches `to` (a chain that circles reaches nothing).
        let reaches = |k: &Key, to: &Key| {
            let mut at = k.clone();
            for _ in 0..64 {
                if at == *to {
                    return true;
                }
                match found.classes.get(&at).and_then(|c| c.parent.clone()) {
                    Some(p) => at = p,
                    None => return false,
                }
            }
            false
        };
        // The name a class has: its own, else its parent's.
        let name_of = |k: &Key| {
            let mut at = k.clone();
            for _ in 0..64 {
                let Some(c) = found.classes.get(&at) else { break };
                match &c.named {
                    Some(Some(n)) => return Name::Known(n.clone()),
                    Some(None) => return Name::Unknown,
                    None => {}
                }
                let Some(p) = c.parent.clone() else { break };
                at = p;
            }
            Name::Absent
        };
        let mut names: HashMap<Key, Name> = HashMap::new();
        let mut single_set = HashSet::new();
        for k in found.classes.keys() {
            if k != base && reaches(k, base) {
                names.insert(k.clone(), name_of(k));
                if single.is_some_and(|s| k != s && reaches(k, s)) {
                    single_set.insert(k.clone());
                }
            }
        }
        // A name is a class's alone when no other aspect class has it. A class something extends
        // shares its name with what extends it, unless that one declares another; a class a mixin
        // or a class expression extends shares it with a class this table cannot see.
        let mut count: HashMap<&str, usize> = HashMap::new();
        for n in names.values() {
            if let Name::Known(n) = n {
                *count.entry(n.as_str()).or_default() += 1;
            }
        }
        let unseen: HashSet<&Key> = found.mentioned.iter().chain(&found.anonymous).collect();
        let all_known = names.values().all(|n| *n != Name::Unknown);
        let exact = names
            .iter()
            .filter(|(k, n)| all_known && !unseen.contains(k) && matches!(n, Name::Known(n) if ident_name(n) && count[n.as_str()] == 1))
            .map(|(k, _)| k.clone())
            .collect();
        Table { names, exact, single: single_set }
    }
}

// -------------------------------------------------------------------------------------------------
// Lookups

struct Lookups<'a> {
    v: &'a vocab::Aspects,
    table: &'a Table,
    /// `this` is an instance of an aspect class here.
    in_aspect: bool,
    stats: &'a mut Stats,
}

impl Lookups<'_> {
    /// `e` as the property read of a lookup, when it is one this pass rewrites.
    fn rewrite(&mut self, e: &Expr) -> Option<Expr> {
        let Expr::Call(call) = e else { return None };
        let Callee::Expr(callee) = &call.callee else { return None };
        let Expr::Member(m) = unparen(callee) else { return None };
        let MemberProp::Ident(method) = &m.prop else { return None };
        let has = method.sym == *self.v.has;
        if !has && method.sym != *self.v.get {
            return None;
        }
        let [arg] = call.args.as_slice() else { return None };
        let Expr::Ident(class) = unparen(&arg.expr) else { return None };
        if arg.spread.is_some() || !self.table.names.contains_key(&key(class)) {
            return None;
        }
        let name = match self.table.names.get(&key(class)) {
            Some(Name::Known(n)) if ident_name(n) => n.clone(),
            _ => {
                self.stats.unnamed += 1;
                return None;
            }
        };
        let alone = self.table.exact.contains(&key(class));
        let recv = unparen(&m.obj);
        let host = self.in_aspect && self.host_of_this(recv);
        if !host && (!self.read_twice(recv) || self.v.store.is_empty()) {
            self.stats.receiver += 1;
            return None;
        }
        let prop = || member(recv.clone(), &name);
        let present = || bin(prop(), BinaryOp::NotEqEq, void0());
        // What makes the property the store's answer for the class, where the receiver's form and
        // the class's name do not: the receiver is a host; the property holds an instance of
        // this very class (the store's entry for it, as an attach replaces a class's instance).
        let mut tests: Vec<Expr> = Vec::new();
        if !host {
            tests.push(bin(member(recv.clone(), &self.v.store), BinaryOp::NotEqEq, void0()));
            self.stats.guarded += 1;
        }
        if !alone {
            tests.push(present());
            tests.push(bin(member(prop(), "constructor"), BinaryOp::EqEqEq, Expr::Ident(class.clone())));
            self.stats.checked += 1;
        }
        self.stats.lookups += 1;
        let Some(test) = tests.into_iter().reduce(|all, t| bin(all, BinaryOp::LogicalAnd, t)) else {
            return Some(if has { present() } else { prop() });
        };
        // With the class proved, the property is there: `has` is true.
        let answer = match (has, alone) {
            (false, _) => prop(),
            (true, true) => present(),
            (true, false) => Expr::Lit(Lit::Bool(Bool { span: DUMMY_SP, value: true })),
        };
        Some(paren(Expr::Cond(CondExpr { span: DUMMY_SP, test: Box::new(test), cons: Box::new(answer), alt: Box::new(e.clone()) })))
    }

    /// `this.node`, `this.scene`: a host, in an aspect class's code.
    fn host_of_this(&self, e: &Expr) -> bool {
        matches!(e, Expr::Member(m) if matches!(unparen(&m.obj), Expr::This(_)) && matches!(&m.prop, MemberProp::Ident(p) if vocab::has(&self.v.hosts, p.sym.as_str())))
    }

    /// A receiver read twice with nothing run: a binding, `this`, or a host property of one.
    fn read_twice(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident(_) | Expr::This(_) => true,
            Expr::Member(m) => matches!(unparen(&m.obj), Expr::Ident(_) | Expr::This(_)) && matches!(&m.prop, MemberProp::Ident(p) if vocab::has(&self.v.hosts, p.sym.as_str())),
            _ => false,
        }
    }
}

impl VisitMut for Lookups<'_> {
    fn visit_mut_class_decl(&mut self, c: &mut ClassDecl) {
        let aspect = self.table.names.contains_key(&key(&c.ident));
        self.class(&mut c.class, aspect);
    }
    fn visit_mut_class_expr(&mut self, c: &mut ClassExpr) {
        self.class(&mut c.class, false);
    }
    // `this` of a function that is no arrow is its caller's.
    fn visit_mut_function(&mut self, f: &mut Function) {
        let was = std::mem::replace(&mut self.in_aspect, false);
        f.visit_mut_children_with(self);
        self.in_aspect = was;
    }
    fn visit_mut_getter_prop(&mut self, p: &mut GetterProp) {
        let was = std::mem::replace(&mut self.in_aspect, false);
        p.visit_mut_children_with(self);
        self.in_aspect = was;
    }
    fn visit_mut_setter_prop(&mut self, p: &mut SetterProp) {
        let was = std::mem::replace(&mut self.in_aspect, false);
        p.visit_mut_children_with(self);
        self.in_aspect = was;
    }
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        if let Some(read) = self.rewrite(e) {
            *e = read;
        }
    }
}

impl Lookups<'_> {
    /// A class's members: `this` is an instance in its constructor, its instance methods and its
    /// instance fields' values; the class itself in the static ones.
    fn class(&mut self, class: &mut Class, aspect: bool) {
        let was = self.in_aspect;
        // The heritage is the enclosing code's.
        class.super_class.visit_mut_with(self);
        for m in &mut class.body {
            match m {
                ClassMember::Constructor(c) => {
                    self.in_aspect = aspect;
                    c.visit_mut_children_with(self);
                }
                ClassMember::Method(m) => {
                    self.in_aspect = aspect && !m.is_static;
                    m.function.visit_mut_children_with(self);
                }
                ClassMember::PrivateMethod(m) => {
                    self.in_aspect = aspect && !m.is_static;
                    m.function.visit_mut_children_with(self);
                }
                ClassMember::ClassProp(p) => {
                    self.in_aspect = aspect && !p.is_static;
                    p.value.visit_mut_with(self);
                }
                ClassMember::PrivateProp(p) => {
                    self.in_aspect = aspect && !p.is_static;
                    p.value.visit_mut_with(self);
                }
                ClassMember::StaticBlock(b) => {
                    self.in_aspect = false;
                    b.visit_mut_children_with(self);
                }
                _ => {}
            }
        }
        self.in_aspect = was;
    }
}

// -------------------------------------------------------------------------------------------------
// Loops

/// Whether a method's body can be written into a loop, and how many nodes it has: walked as the
/// method's own code (an arrow's too, whose `this` and `arguments` are the method's), never a
/// nested function's or class's.
#[derive(Default)]
struct Movable {
    refused: bool,
    nodes: usize,
}

impl Visit for Movable {
    fn visit_expr(&mut self, e: &Expr) {
        self.nodes += 1;
        match e {
            Expr::SuperProp(_) | Expr::MetaProp(_) | Expr::Yield(_) | Expr::Await(_) | Expr::Class(_) => self.refused = true,
            Expr::Ident(id) if id.sym == "arguments" => self.refused = true,
            _ => {}
        }
        e.visit_children_with(self);
    }
    fn visit_stmt(&mut self, s: &Stmt) {
        self.nodes += 1;
        s.visit_children_with(self);
    }
    fn visit_super(&mut self, _: &Super) {
        self.refused = true;
    }
    fn visit_var_decl(&mut self, v: &VarDecl) {
        self.refused |= v.kind == VarDeclKind::Var;
        v.visit_children_with(self);
    }
    fn visit_fn_decl(&mut self, _: &FnDecl) {
        self.refused = true;
    }
    fn visit_class_decl(&mut self, _: &ClassDecl) {
        self.refused = true;
    }
    fn visit_function(&mut self, _: &Function) {}
    fn visit_getter_prop(&mut self, _: &GetterProp) {}
    fn visit_setter_prop(&mut self, _: &SetterProp) {}
}

/// `this` written as the loop's instance, in the method's own code and its arrows.
struct ThisIs<'a>(&'a Ident);

impl VisitMut for ThisIs<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        if let Expr::This(_) = e {
            *e = Expr::Ident(self.0.clone());
            return;
        }
        e.visit_mut_children_with(self);
    }
    fn visit_mut_function(&mut self, _: &mut Function) {}
    fn visit_mut_getter_prop(&mut self, _: &mut GetterProp) {}
    fn visit_mut_setter_prop(&mut self, _: &mut SetterProp) {}
}

/// A `return` of the method written as the loop's next turn (its value evaluated first).
struct ReturnIs<'a>(&'a Ident);

impl VisitMut for ReturnIs<'_> {
    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        s.visit_mut_children_with(self);
        if let Stmt::Return(r) = s {
            let next = Stmt::Continue(ContinueStmt { span: DUMMY_SP, label: Some(self.0.clone()) });
            *s = match r.arg.take() {
                Some(value) => Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts: vec![Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: value }), next] }),
                None => next,
            };
        }
    }
    fn visit_mut_function(&mut self, _: &mut Function) {}
    fn visit_mut_arrow_expr(&mut self, _: &mut ArrowExpr) {}
    fn visit_mut_getter_prop(&mut self, _: &mut GetterProp) {}
    fn visit_mut_setter_prop(&mut self, _: &mut SetterProp) {}
    fn visit_mut_class(&mut self, _: &mut Class) {}
}

/// A `return` of a method written in place of its call written as leaving the block that holds it
/// (its value evaluated first).
struct ReturnBreaks<'a>(&'a Ident);

impl VisitMut for ReturnBreaks<'_> {
    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        s.visit_mut_children_with(self);
        if let Stmt::Return(r) = s {
            let out = Stmt::Break(BreakStmt { span: DUMMY_SP, label: Some(self.0.clone()) });
            *s = match r.arg.take() {
                Some(value) => Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts: vec![Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: value }), out] }),
                None => out,
            };
        }
    }
    fn visit_mut_function(&mut self, _: &mut Function) {}
    fn visit_mut_arrow_expr(&mut self, _: &mut ArrowExpr) {}
    fn visit_mut_getter_prop(&mut self, _: &mut GetterProp) {}
    fn visit_mut_setter_prop(&mut self, _: &mut SetterProp) {}
    fn visit_mut_class(&mut self, _: &mut Class) {}
}

/// Whether code names a private member (`this.#x`, `#x in o`): it can be written only inside the
/// class that declares the name, so a method that does cannot move into another class's loop.
#[derive(Default)]
struct Private(bool);

impl Visit for Private {
    fn visit_private_name(&mut self, _: &PrivateName) {
        self.0 = true;
    }
}

fn names_private(f: &Function) -> bool {
    let mut p = Private::default();
    f.body.visit_with(&mut p);
    p.0
}

/// A binding's every use written as another binding's (a shorthand property keeps its key).
struct Renamed<'a> {
    from: Key,
    to: &'a Ident,
}

impl VisitMut for Renamed<'_> {
    fn visit_mut_ident(&mut self, id: &mut Ident) {
        if key(id) == self.from {
            let span = id.span;
            *id = self.to.clone();
            id.span = span;
        }
    }
    fn visit_mut_prop(&mut self, p: &mut Prop) {
        if let Prop::Shorthand(id) = p {
            if key(id) == self.from {
                let mut value = self.to.clone();
                value.span = id.span;
                *p = Prop::KeyValue(KeyValueProp { key: PropName::Ident(IdentName::new(id.sym.clone(), DUMMY_SP)), value: Box::new(Expr::Ident(value)) });
            }
            return;
        }
        p.visit_mut_children_with(self);
    }
}

/// The nearest class from `from` up (itself first) that declares the update method `method`, when
/// the pass makes that class a loop of it (an aspect class, no system, with no static field of the
/// loop's name of its own): the class whose `<field>[0]` is that method as it was written.
fn provider<'a>(found: &'a Classes, table: &Table, from: &Key, method: &str, field: &str) -> Option<(Key, &'a Function)> {
    let mut at = from.clone();
    for _ in 0..64 {
        let c = found.classes.get(&at)?;
        if let Some(f) = c.ticks.get(method) {
            let made = table.names.contains_key(&at) && !table.single.contains(&at) && !c.statics.contains(field);
            return made.then_some((at, f));
        }
        at = c.parent.clone()?;
    }
    None
}

/// `super.<method>(arg?)` as a statement of a method's own code (not an arrow's: its `return`
/// would be the arrow's) replaced by the method it calls, the one `provider` finds above `home`,
/// when that one can move (`Movable`, a plain parameter at most, no more arguments than that, no
/// private name: this is another class's code);
/// the same in the body written in, up to `SUPERS` classes. How many classes up the result
/// reaches; a `super` it leaves is the caller's to refuse.
struct Supers<'a> {
    found: &'a Classes<'a>,
    table: &'a Table,
    home: Key,
    method: &'a str,
    field: &'a str,
    depth: usize,
    reached: usize,
}

/// How many classes up a loop's body is written from.
const SUPERS: usize = 4;

impl Supers<'_> {
    fn inlined(&mut self, call: &CallExpr) -> Option<Stmt> {
        let Callee::Expr(callee) = &call.callee else { return None };
        let Expr::SuperProp(SuperPropExpr { prop: SuperProp::Ident(name), .. }) = unparen(callee) else { return None };
        if name.sym != *self.method || self.depth >= SUPERS || call.args.len() > 1 || call.args.iter().any(|a| a.spread.is_some()) {
            return None;
        }
        let above = self.found.classes.get(&self.home)?.parent.clone()?;
        let (owner, f) = provider(self.found, self.table, &above, self.method, self.field)?;
        if f.is_async || f.is_generator || names_private(f) {
            return None;
        }
        let param = match f.params.as_slice() {
            [] => None,
            [Param { pat: Pat::Ident(p), decorators, .. }] if decorators.is_empty() && !p.optional => Some(p.id.clone()),
            _ => return None,
        };
        let mut body = f.body.clone()?;
        // The parent's own `super` call, from the class that declares it.
        let mut up = Supers { found: self.found, table: self.table, home: owner, method: self.method, field: self.field, depth: self.depth + 1, reached: 0 };
        body.visit_mut_with(&mut up);
        let mut check = Movable::default();
        body.visit_with(&mut check);
        if check.refused {
            return None;
        }
        self.reached = self.reached.max(1 + up.reached);
        // A label is a name of its own kind, which no pass renames: one for each class up, since
        // the blocks nest that way (two calls of one body are side by side).
        let out = fresh(&format!("up{}", self.depth));
        body.visit_mut_with(&mut ReturnBreaks(&out));
        let arg = call.args.first().map(|a| (*a.expr).clone());
        let mut stmts = Vec::with_capacity(body.stmts.len() + 1);
        // The parent's parameter under a name of its own: the argument is the caller's code,
        // which may read a binding of the same name (its own `dt`). The place stays the
        // parameter's (a back end's table declares its type there).
        let param = param.map(|p| {
            let mut to = fresh(&format!("{}$up{}", p.sym, self.depth));
            to.span = p.span;
            body.visit_mut_with(&mut Renamed { from: key(&p), to: &to });
            to
        });
        match (param, arg) {
            (Some(p), value) => stmts.push(Stmt::Decl(Decl::Var(Box::new(let_decl(VarDeclKind::Let, &p, value.unwrap_or_else(void0)))))),
            // An argument the method takes no parameter for is still evaluated.
            (None, Some(value)) => stmts.push(Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(value) })),
            (None, None) => {}
        }
        stmts.extend(body.stmts);
        Some(Stmt::Labeled(LabeledStmt { span: DUMMY_SP, label: out, body: Box::new(Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts })) }))
    }
}

impl VisitMut for Supers<'_> {
    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        let written = match s {
            Stmt::Expr(e) => match unparen(&e.expr) {
                Expr::Call(call) => self.inlined(call),
                _ => None,
            },
            _ => None,
        };
        match written {
            Some(w) => *s = w,
            None => s.visit_mut_children_with(self),
        }
    }
    fn visit_mut_function(&mut self, _: &mut Function) {}
    fn visit_mut_arrow_expr(&mut self, _: &mut ArrowExpr) {}
    fn visit_mut_getter_prop(&mut self, _: &mut GetterProp) {}
    fn visit_mut_setter_prop(&mut self, _: &mut SetterProp) {}
    fn visit_mut_class(&mut self, _: &mut Class) {}
}

fn let_decl(kind: VarDeclKind, name: &Ident, init: Expr) -> VarDecl {
    VarDecl {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        kind,
        declare: false,
        decls: vec![VarDeclarator { span: DUMMY_SP, name: Pat::Ident(name.clone().into()), init: Some(Box::new(init)), definite: false }],
    }
}

fn num(n: f64) -> Expr {
    Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: n, raw: None }))
}

/// The loop of `method` (see the module comment), as the static field's value, its element's
/// binding (which [`run`] declares an instance of the class, `Declared::instances`) and the place
/// its `items` parameter is given (which [`run`] hints an array of the class's instances by).
///
/// `supers`: who writes the parents' methods in for `super` calls (an SDK of schema 6). `at`: the
/// place of `items` for a class that inherits the method (the method's own place is its class's
/// loop's).
fn loop_of(v: &vocab::Aspects, name: &str, method: &Function, supers: Option<Supers>, at: Option<BytePos>, stats: &mut Stats) -> (Expr, Ident, Option<BytePos>) {
    let (mut items, n, count, paused, i, a, tick) = (fresh("items"), fresh("n"), fresh("count"), fresh("paused"), fresh("i"), fresh("a"), fresh("tick"));
    let element = a.clone();
    // A place for `items`, which a made binding has none of: where the method's body opens, a
    // place of this module that is no binding's and no function's (the keys of a back end's table).
    let place = at.or(method.body.as_ref().map(|b| b.span.lo)).filter(|at| !at.is_dummy());
    // The method with its `super` calls written out, where they can be.
    let mut expanded;
    let mut reached = 0;
    let method = match supers {
        Some(mut s) => {
            expanded = method.clone();
            expanded.body.visit_mut_with(&mut s);
            reached = s.reached;
            &expanded
        }
        None => method,
    };
    if let Some(at) = place {
        items.span = swc_core::common::Span::new(at, at);
    }
    // The method's own parameter is the loop's step, so its body reads it as written.
    let own = match method.params.as_slice() {
        [] => Some(fresh("dt")),
        [Param { pat: Pat::Ident(p), decorators, .. }] if decorators.is_empty() => Some(p.id.clone()),
        _ => None,
    };
    let mut check = Movable::default();
    method.body.visit_with(&mut check);
    let moved = own.clone().filter(|_| !check.refused && check.nodes <= BODY && !method.is_async && !method.is_generator);
    // A body that is called from the loop runs its `super` calls as written.
    if moved.is_none() {
        reached = 0;
    }
    let dt = own.unwrap_or_else(|| fresh("dt"));
    let turn = match (&moved, &method.body) {
        (Some(_), Some(body)) => {
            let mut body = body.clone();
            body.visit_mut_with(&mut ThisIs(&a));
            body.visit_mut_with(&mut ReturnIs(&tick));
            stats.inlined += 1;
            Stmt::Block(BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts: body.stmts })
        }
        _ => Stmt::Expr(ExprStmt {
            span: DUMMY_SP,
            expr: Box::new(Expr::Call(CallExpr {
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                callee: Callee::Expr(Box::new(member(Expr::Ident(a.clone()), name))),
                args: vec![ExprOrSpread { spread: None, expr: Box::new(Expr::Ident(dt.clone())) }],
                type_args: None,
            })),
        }),
    };
    stats.loops += 1;
    // a === null, and with a `skip` field: || paused && !a.<skip>
    let removed = bin(Expr::Ident(a.clone()), BinaryOp::EqEqEq, Expr::Lit(Lit::Null(Null { span: DUMMY_SP })));
    let skipped = if v.skip.is_empty() {
        removed
    } else {
        bin(
            removed,
            BinaryOp::LogicalOr,
            bin(
                Expr::Ident(paused.clone()),
                BinaryOp::LogicalAnd,
                Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Bang, arg: Box::new(member(Expr::Ident(a.clone()), &v.skip)) }),
            ),
        )
    };
    let at = Expr::Member(MemberExpr { span: DUMMY_SP, obj: Box::new(Expr::Ident(items.clone())), prop: MemberProp::Computed(ComputedPropName { span: DUMMY_SP, expr: Box::new(Expr::Ident(i.clone())) }) });
    let body = BlockStmt {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        stmts: vec![
            Stmt::Decl(Decl::Var(Box::new(let_decl(VarDeclKind::Const, &a, at)))),
            Stmt::If(IfStmt { span: DUMMY_SP, test: Box::new(skipped), cons: Box::new(Stmt::Continue(ContinueStmt { span: DUMMY_SP, label: None })), alt: None }),
            turn,
        ],
    };
    let each = Stmt::For(ForStmt {
        span: DUMMY_SP,
        init: Some(VarDeclOrExpr::VarDecl(Box::new(let_decl(VarDeclKind::Let, &i, num(0.0))))),
        test: Some(Box::new(bin(Expr::Ident(i.clone()), BinaryOp::Lt, Expr::Ident(count.clone())))),
        update: Some(Box::new(Expr::Update(UpdateExpr { span: DUMMY_SP, op: UpdateOp::PlusPlus, prefix: false, arg: Box::new(Expr::Ident(i.clone())) }))),
        body: Box::new(Stmt::Block(body)),
    });
    let labeled = Stmt::Labeled(LabeledStmt { span: DUMMY_SP, label: tick, body: Box::new(each) });
    // const count = n | 0: the count as an int32, which it is, so the loop's counter is one an
    // engine proves (the parameter alone is any value to it).
    let counted = Stmt::Decl(Decl::Var(Box::new(let_decl(VarDeclKind::Const, &count, bin(Expr::Ident(n.clone()), BinaryOp::BitOr, num(0.0))))));
    let param = |id: Ident| Param { span: DUMMY_SP, decorators: Vec::new(), pat: Pat::Ident(id.into()) };
    let function = Function {
        params: if v.skip.is_empty() { vec![param(items), param(n), param(dt)] } else { vec![param(items), param(n), param(dt), param(paused)] },
        this_param: None,
        decorators: Vec::new(),
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        body: Some(FunctionBody { span: DUMMY_SP, stmts: vec![counted, labeled] }),
        is_generator: false,
        is_async: false,
        type_params: None,
        return_type: None,
    };
    // [this.prototype.<name>, function (…) {…}]: `this` is the class in a static field's value.
    let of = member(member(Expr::This(ThisExpr { span: DUMMY_SP }), "prototype"), name);
    let element_of = |e: Expr| Some(ExprOrSpread { spread: None, expr: Box::new(e) });
    let mut elems = vec![element_of(of), element_of(Expr::Fn(FnExpr { ident: None, function: Box::new(function) }))];
    if reached > 0 {
        elems.push(element_of(num(reached as f64)));
    }
    (Expr::Array(ArrayLit { span: DUMMY_SP, elems }), element, place)
}

struct Loops<'a> {
    v: &'a vocab::Aspects,
    found: &'a Classes<'a>,
    /// The typed classes, by where each one's node starts: a class that inherits its update
    /// method gets a loop of its own when it is one (its fields are what the loop's guards are for).
    typed: &'a HashSet<BytePos>,
    table: &'a Table,
    stats: &'a mut Stats,
    /// Each loop's element and its class (where the class's node starts): an instance of the class
    /// or of a subclass that inherits the method (the SDK runs the loop for those alone); and the
    /// place of the loop's `items`.
    looped: Vec<(Ident, BytePos, Option<BytePos>)>,
}

impl VisitMut for Loops<'_> {
    fn visit_mut_class_decl(&mut self, c: &mut ClassDecl) {
        c.visit_mut_children_with(self);
        let k = key(&c.ident);
        if !self.table.names.contains_key(&k) || self.table.single.contains(&k) {
            return;
        }
        let declares = |class: &Class, name: &str| class.body.iter().any(|m| matches!(m, ClassMember::ClassProp(p) if p.is_static && matches!(&p.key, PropName::Ident(k) if k.sym == *name)));
        // An SDK of schema 6 on (it names no `skip`) reads a loop's third element and so may be
        // given a parent's method written in; it is also the one that needs no loop shared.
        let schema6 = self.v.skip.is_empty();
        let mut made = Vec::new();
        for (nth, (method, field)) in self.v.ticks.iter().enumerate() {
            if declares(&c.class, field) {
                continue;
            }
            let own = c.class.body.iter().find_map(|m| match m {
                ClassMember::Method(m) if !m.is_static && m.kind == MethodKind::Method && matches!(&m.key, PropName::Ident(k) if k.sym == *method.as_str()) => Some(&m.function),
                _ => None,
            });
            let supers = |home: Key| schema6.then(|| Supers { found: self.found, table: self.table, home, method, field, depth: 0, reached: 0 });
            if let Some(function) = own.filter(|f| f.body.is_some()) {
                let (made_loop, element, items) = loop_of(self.v, method, function, supers(k.clone()), None, self.stats);
                self.looped.push((element, c.class.span.lo, items));
                made.push((field.clone(), made_loop));
            } else if own.is_none() && schema6 && self.typed.contains(&c.class.span.lo) {
                // The method is a class's above: the same loop, for this class's instances. Its
                // `items` has a place of this class's: inside the word `extends`, where no
                // binding and no function starts, one place for each update method.
                let Some(parent) = self.found.classes.get(&k).and_then(|i| i.parent.clone()) else { continue };
                let Some((owner, function)) = provider(self.found, self.table, &parent, method, field) else { continue };
                if names_private(function) {
                    continue;
                }
                let at = c.class.super_class.as_ref().map(|s| s.span().lo).filter(|lo| !lo.is_dummy() && !c.ident.span.hi.is_dummy() && lo.0 > c.ident.span.hi.0 + 1 + nth as u32);
                let Some(at) = at.map(|_| BytePos(c.ident.span.hi.0 + 1 + nth as u32)) else { continue };
                let (made_loop, element, items) = loop_of(self.v, method, function, supers(owner), Some(at), self.stats);
                self.looped.push((element, c.class.span.lo, items));
                made.push((field.clone(), made_loop));
            }
        }
        for (field, value) in made {
            c.class.body.push(ClassMember::ClassProp(ClassProp {
                span: DUMMY_SP,
                key: PropName::Ident(IdentName::new(Atom::from(field.as_str()), DUMMY_SP)),
                value: Some(Box::new(value)),
                type_ann: None,
                is_static: true,
                decorators: Vec::new(),
                accessibility: None,
                is_abstract: false,
                is_optional: false,
                is_override: false,
                readonly: false,
                declare: false,
                definite: false,
            }));
        }
    }
}

// -------------------------------------------------------------------------------------------------

/// Runs the pass over the linked modules. `base` and `single` are the bindings the vocabulary's
/// class names resolve to (the linker's: an inject entry's exports).
pub fn run(graph: &mut ModuleGraph, v: &vocab::Aspects, base: &Key, single: Option<&Key>) -> Stats {
    let mut found = Classes { name: &v.name, ticks: &v.ticks, classes: HashMap::new(), mentioned: HashSet::new(), anonymous: Vec::new() };
    for m in &graph.modules {
        m.module.visit_with(&mut found);
    }
    let table = Table::of(&found, base, single);
    let mut stats = Stats { classes: table.names.len(), ..Stats::default() };
    if table.names.is_empty() {
        return stats;
    }
    let typed: HashSet<BytePos> = graph.types.typed.keys().copied().collect();
    let mut looped = Vec::new();
    for m in &mut graph.modules {
        if !v.get.is_empty() || !v.has.is_empty() {
            m.module.visit_mut_with(&mut Lookups { v, table: &table, in_aspect: false, stats: &mut stats });
        }
        if !v.ticks.is_empty() {
            let mut loops = Loops { v, found: &found, typed: &typed, table: &table, stats: &mut stats, looped: Vec::new() };
            m.module.visit_mut_with(&mut loops);
            looped.extend(loops.looped);
        }
    }
    // Each loop's element is declared its class's instance: what the owned values know of `this` in
    // the method, they know of the element in the loop (a native owner's writes through
    // `this.node`). By the binding's identity, not a place: a place is what the back end's table
    // keys on, and the class's own place there names its `f64` field locals (`inline::field_local`).
    //
    // The loop's `items` is hinted an array of the class's instances for a back end, at the place
    // `loop_of` gave it, when the class is a typed one: its elements' fields are then read as
    // `this`'s are in the method (behind a guard: a removed one is null, a subclass that inherits
    // the method has another layout). Without it the body moved into the loop reads every field
    // as any object's, where the method it came from read them typed.
    for (a, class, items) in looped {
        graph.declared.instances.insert((a.sym.clone(), a.ctxt), class);
        if let Some(at) = items.filter(|_| graph.types.typed.contains_key(&class)) {
            graph.types.hints.entry(at).or_insert(crate::types::Hint::ClassArray(class));
        }
    }
    stats
}
