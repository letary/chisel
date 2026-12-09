//! Getters read on `this`, written out.
//!
//! A class reaches what it is made of through getters (`get body() { return this.node.get(Body) }`,
//! `get lostFor() { return Sim.time - this.lastSeen }`), read on `this` all over its own code,
//! each read a call. A read `this.g` in a class's instance code (its constructor, its instance
//! methods and accessors, its instance fields' values, the arrows in them) is replaced by the
//! getter's expression when the read can run nothing but that getter:
//!
//! - **The getter** is `get g() { return E }` of the class or of the nearest class above it, with
//!   `E` an expression that can stand where the read is: no `super`, `arguments`, `new.target`,
//!   `yield` or `await`, no class, at most [`SIZE`] nodes. `this` in `E` is the same object.
//! - **Nothing else answers the read.** No other class of the chain above has a member named `g`
//!   (a field there is the instance's own property, which wins over any getter; a method or a
//!   getter higher up would be shadowed, but a setter-less redefinition is not worth telling
//!   apart); no class below has one (an override: `this` may be its instance); no class of either
//!   side has an instance member under a computed key (it may be named `g`).
//! - **Every class is in view.** The chain above ends at a class that extends nothing (a builtin
//!   or an unknown base may define `g` its own way); the class and those below it are extended
//!   by declarations only (a class expression or a mixin, `extends Mixin(C)`, is a subclass this
//!   pass does not read); the class's binding is never assigned.
//! - **The use is a read.** A call `this.g()` of a getter's function passes `this` to it, a
//!   tagged template too; `this.g++`, `delete this.g` and a pattern's target write: they stay.
//! - **Of a typed class** (one of the chain or below it: `Types::typed`), **nothing visibly defines
//!   another `g`** (`inline::Program`, the rule the inliner holds a typed class's members to): no
//!   `Object.defineProperty`, `delete` or other prototype on what is known to be an instance of
//!   the class or its prototype, no such prototype taken as a value; a definition on what nothing
//!   classifies is trusted not to reach one (`CHISEL_INLINE_STRICT=1`: it does). An assignment does
//!   not count: it does not pass the accessor (it calls its setter, or fails).
//!
//! What `E` reads on `this` is written out in turn (another getter, to a depth of [`DEPTH`];
//! never a getter inside itself). The pass runs on the unified identities, before the passes that
//! read the code as it will ship: what it writes out they see as written (`aspects.rs` turns the
//! `this.node.get(Body)` of a getter into `this.node.body`).
//!
//! What is taken from the declarations and not proved: of an ordinary class, that its accessors are
//! the ones its declaration has (a program that redefines one at run time, `Object.defineProperty`
//! on the prototype or on an instance, is not seen); of any class, that a getter is called with
//! `this` an instance of its class (a getter's function read off the prototype and called on
//! another object reads that object). `CHISEL_INLINE_OFF=getters` turns the pass off.

use std::collections::{HashMap, HashSet};

use swc_core::atoms::Atom;
use swc_core::common::{SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::graph::ModuleGraph;

type Key = (Atom, SyntaxContext);

/// The most nodes of a getter's `return E` that is written out where the getter is read.
pub const SIZE: usize = 40;

/// How deep a getter read by a getter's expression is written out.
pub const DEPTH: usize = 4;

/// What the pass did: `CHISEL_GETTERS_LOG` prints it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    /// The getters a read on `this` may be written out as, by (class, name) pairs.
    pub getters: usize,
    /// The reads written out.
    pub reads: usize,
}

impl Stats {
    pub fn report(&self) -> String {
        format!("getters: {} of a class's code readable in place; {} reads on this written out\n", self.getters, self.reads)
    }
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

// -------------------------------------------------------------------------------------------------
// The classes

/// A class declaration of the program.
struct Class_ {
    /// The binding it extends; `Err` when `extends` is no plain name.
    parent: Result<Option<Key>, ()>,
    /// Its instance members by name: a getter whose body is `return E` that can be read in place
    /// (with `E`), or anything else of that name.
    members: HashMap<Atom, Option<Expr>>,
    /// An instance member under a computed key: it may have any name.
    computed: bool,
}

/// Whether an expression can stand where its getter is read, and how many nodes it has: walked as
/// the getter's own code (an arrow's too), never a nested function's.
#[derive(Default)]
struct Placeable {
    refused: bool,
    nodes: usize,
}

impl Visit for Placeable {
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
    fn visit_function(&mut self, _: &Function) {}
    fn visit_getter_prop(&mut self, _: &GetterProp) {}
    fn visit_setter_prop(&mut self, _: &SetterProp) {}
}

/// `E` of a getter whose body is `return E`, when it can be read in place.
fn getter_value(f: &Function) -> Option<Expr> {
    let [Stmt::Return(ReturnStmt { arg: Some(value), .. })] = f.body.as_ref()?.stmts.as_slice() else { return None };
    let mut check = Placeable::default();
    value.visit_with(&mut check);
    (!check.refused && check.nodes <= SIZE && f.params.is_empty() && !f.is_async && !f.is_generator).then(|| (**value).clone())
}

/// Every class declaration (at any depth), the bindings a class this pass does not read extends
/// or mentions in its `extends`, and the bindings something assigns.
#[derive(Default)]
struct Classes {
    classes: HashMap<Key, Class_>,
    unseen: HashSet<Key>,
    assigned: HashSet<Key>,
}

struct Idents<'a>(&'a mut HashSet<Key>);

impl Visit for Idents<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        self.0.insert(key(id));
    }
}

impl Classes {
    fn class(&mut self, ident: Option<&Ident>, class: &Class) {
        let parent = match class.super_class.as_deref().map(unparen) {
            None => Ok(None),
            Some(Expr::Ident(p)) => Ok(Some(key(p))),
            Some(other) => {
                other.visit_with(&mut Idents(&mut self.unseen));
                Err(())
            }
        };
        let Some(ident) = ident else {
            // A class expression: a subclass with no binding the program calls it by.
            self.unseen.extend(parent.ok().flatten());
            return;
        };
        let mut members: HashMap<Atom, Option<Expr>> = HashMap::new();
        let mut computed = false;
        for m in &class.body {
            let (name, value) = match m {
                ClassMember::Method(m) if !m.is_static => match (&m.key, m.kind) {
                    (PropName::Ident(k), MethodKind::Getter) => (k.sym.clone(), getter_value(&m.function)),
                    // A setter beside a getter changes no read.
                    (PropName::Ident(_), MethodKind::Setter) => continue,
                    (PropName::Ident(k), MethodKind::Method) => (k.sym.clone(), None),
                    _ => {
                        computed = true;
                        continue;
                    }
                },
                ClassMember::ClassProp(p) if !p.is_static => match &p.key {
                    PropName::Ident(k) => (k.sym.clone(), None),
                    _ => {
                        computed = true;
                        continue;
                    }
                },
                _ => continue,
            };
            // Two members of one name (a field beside a getter): no getter's read.
            let value = if members.contains_key(&name) { None } else { value };
            members.insert(name, value);
        }
        // Two declarations of one binding (a redeclared `var`-like name cannot be a class, but a
        // name met twice proves nothing): neither is read.
        if self.classes.insert(key(ident), Class_ { parent, members, computed }).is_some() {
            self.assigned.insert(key(ident));
        }
    }
}

impl Visit for Classes {
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.class(Some(&c.ident), &c.class);
        c.visit_children_with(self);
    }
    fn visit_class_expr(&mut self, c: &ClassExpr) {
        self.class(None, &c.class);
        c.visit_children_with(self);
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        a.left.visit_with(&mut Targets(&mut self.assigned));
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Ident(id) = unparen(&u.arg) {
            self.assigned.insert(key(id));
        }
        u.visit_children_with(self);
    }
}

/// The bindings an assignment's target writes.
struct Targets<'a>(&'a mut HashSet<Key>);

impl Visit for Targets<'_> {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.0.insert(key(&b.id));
    }
    // What a member's object or a computed key reads is no target.
    fn visit_member_expr(&mut self, _: &MemberExpr) {}
}

/// What `this.<name>` reads in a class's instance code when the read can only run a getter of the
/// form `return E` (see the module comment): by the class and the name. `program`: what the whole
/// program defines; `typed`: the typed classes' bindings.
fn readable(found: &Classes, program: &crate::inline::Program, typed: &HashSet<Key>) -> HashMap<(Key, Atom), Expr> {
    // A class and the classes above it, when the chain is whole: it ends at a class that
    // extends nothing, and every class of it is a declaration in view that nothing assigns.
    let chain = |k: &Key| {
        let mut out = vec![k.clone()];
        loop {
            let c = found.classes.get(out.last().unwrap())?;
            if found.assigned.contains(out.last().unwrap()) {
                return None;
            }
            match &c.parent {
                Ok(None) => return Some(out),
                Ok(Some(p)) if out.len() < 64 && !out.contains(p) => out.push(p.clone()),
                _ => return None,
            }
        }
    };
    let chains: HashMap<&Key, Vec<Key>> = found.classes.keys().filter_map(|k| Some((k, chain(k)?))).collect();
    // The declarations below each class: every class that names it, or one below it, as its
    // parent (whatever the rest of that class's chain is).
    let mut below: HashMap<&Key, Vec<&Key>> = HashMap::new();
    for k in found.classes.keys() {
        let mut at = k;
        for _ in 0..64 {
            let Some(Ok(Some(p))) = found.classes.get(at).map(|c| &c.parent) else { break };
            let Some((p, _)) = found.classes.get_key_value(p) else { break };
            if p == k {
                break;
            }
            below.entry(p).or_default().push(k);
            at = p;
        }
    }
    let mut out = HashMap::new();
    for (k, up) in &chains {
        let down: &[&Key] = below.get(*k).map_or(&[], Vec::as_slice);
        let mut subtree = std::iter::once(*k).chain(down.iter().copied());
        if subtree.any(|c| found.unseen.contains(c) || found.assigned.contains(c)) || up.iter().chain(down.iter().copied()).any(|c| found.classes[c].computed) {
            continue;
        }
        for (at, class) in up.iter().enumerate() {
            for (name, value) in &found.classes[class].members {
                let Some(value) = value else { continue };
                let mut others = up.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, c)| c).chain(down.iter().copied());
                if !others.all(|c| !found.classes[c].members.contains_key(name)) {
                    continue;
                }
                let of_typed = up.iter().chain(down.iter().copied()).any(|c| typed.contains(c));
                let (chain, below) = (|c: &Key| up.contains(c), |c: &Key| down.contains(&c));
                if of_typed && (program.writes(name, crate::inline::MemberKind::Getter, k, &chain, &below).is_some() || program.leaks(false, k, &chain, &below).is_some()) {
                    continue;
                }
                out.insert(((*k).clone(), name.clone()), value.clone());
            }
        }
    }
    out
}

// -------------------------------------------------------------------------------------------------
// The reads

struct Reads<'a> {
    readable: &'a HashMap<(Key, Atom), Expr>,
    /// The class `this` is an instance of here (its own or one below it).
    this: Option<Key>,
    /// The expression about to be visited is no plain read (a callee, a tag, the operand of
    /// `++`, `--` or `delete`, a pattern's target): if it is `this.<getter>`, it stays.
    not_a_read: bool,
    /// The getters being written out around the expression at hand.
    inside: Vec<Atom>,
    reads: usize,
}

impl Reads<'_> {
    /// The getter's expression `e` reads, when `e` is `this.<name>` and only that getter runs.
    fn getter(&self, e: &Expr) -> Option<(Atom, Expr)> {
        let Expr::Member(m) = e else { return None };
        let (Expr::This(_), MemberProp::Ident(name)) = (unparen(&m.obj), &m.prop) else { return None };
        if self.inside.contains(&name.sym) || self.inside.len() >= DEPTH {
            return None;
        }
        let value = self.readable.get(&(self.this.clone()?, name.sym.clone()))?;
        Some((name.sym.clone(), value.clone()))
    }

    /// A class's members: `this` is an instance in its constructor, its instance methods and its
    /// instance fields' values; the class itself in the static ones.
    fn class(&mut self, class: &mut Class, k: Option<Key>) {
        let was = self.this.take();
        // The heritage is the enclosing code's.
        self.this = was.clone();
        class.super_class.visit_mut_with(self);
        for m in &mut class.body {
            match m {
                ClassMember::Constructor(c) => {
                    self.this = k.clone();
                    c.visit_mut_children_with(self);
                }
                ClassMember::Method(m) => {
                    self.this = k.clone().filter(|_| !m.is_static);
                    m.function.visit_mut_children_with(self);
                }
                ClassMember::PrivateMethod(m) => {
                    self.this = k.clone().filter(|_| !m.is_static);
                    m.function.visit_mut_children_with(self);
                }
                ClassMember::ClassProp(p) => {
                    self.this = k.clone().filter(|_| !p.is_static);
                    p.value.visit_mut_with(self);
                }
                ClassMember::PrivateProp(p) => {
                    self.this = k.clone().filter(|_| !p.is_static);
                    p.value.visit_mut_with(self);
                }
                ClassMember::StaticBlock(b) => {
                    self.this = None;
                    b.visit_mut_children_with(self);
                }
                _ => {}
            }
        }
        self.this = was;
    }

    /// Visits `f` with the next expression marked as no plain read.
    fn writes(&mut self, f: impl FnOnce(&mut Self)) {
        self.not_a_read = true;
        f(self);
        self.not_a_read = false;
    }
}

impl VisitMut for Reads<'_> {
    fn visit_mut_class_decl(&mut self, c: &mut ClassDecl) {
        let k = key(&c.ident);
        self.class(&mut c.class, Some(k));
    }
    fn visit_mut_class_expr(&mut self, c: &mut ClassExpr) {
        self.class(&mut c.class, None);
    }
    // `this` of a function that is no arrow is its caller's.
    fn visit_mut_function(&mut self, f: &mut Function) {
        let was = self.this.take();
        f.visit_mut_children_with(self);
        self.this = was;
    }
    fn visit_mut_getter_prop(&mut self, p: &mut GetterProp) {
        let was = self.this.take();
        p.visit_mut_children_with(self);
        self.this = was;
    }
    fn visit_mut_setter_prop(&mut self, p: &mut SetterProp) {
        let was = self.this.take();
        p.visit_mut_children_with(self);
        self.this = was;
    }
    fn visit_mut_callee(&mut self, c: &mut Callee) {
        self.writes(|s| c.visit_mut_children_with(s));
    }
    fn visit_mut_tagged_tpl(&mut self, t: &mut TaggedTpl) {
        self.writes(|s| t.tag.visit_mut_with(s));
        t.tpl.visit_mut_with(self);
    }
    fn visit_mut_update_expr(&mut self, u: &mut UpdateExpr) {
        self.writes(|s| u.visit_mut_children_with(s));
    }
    fn visit_mut_unary_expr(&mut self, u: &mut UnaryExpr) {
        if u.op == UnaryOp::Delete {
            self.writes(|s| u.visit_mut_children_with(s));
        } else {
            u.visit_mut_children_with(self);
        }
    }
    fn visit_mut_pat(&mut self, p: &mut Pat) {
        if let Pat::Expr(_) = p {
            self.writes(|s| p.visit_mut_children_with(s));
        } else {
            p.visit_mut_children_with(self);
        }
    }
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        // The mark is this expression's (and what its parentheses hold): its operands are reads.
        let not_a_read = std::mem::replace(&mut self.not_a_read, false);
        if let Expr::Paren(p) = e {
            self.not_a_read = not_a_read;
            p.expr.visit_mut_with(self);
            self.not_a_read = false;
            return;
        }
        e.visit_mut_children_with(self);
        if not_a_read {
            return;
        }
        if let Some((name, value)) = self.getter(e) {
            // What the getter's expression reads on `this` is written out in turn.
            let mut value = value;
            self.inside.push(name);
            value.visit_mut_with(self);
            self.inside.pop();
            *e = Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(value) });
            self.reads += 1;
        }
    }
}

/// Runs the pass over the linked modules.
pub fn run(graph: &mut ModuleGraph) -> Stats {
    let mut found = Classes::default();
    for m in &graph.modules {
        m.module.visit_with(&mut found);
    }
    // The typed classes' bindings: their getters are held against what the whole program defines.
    let typed: HashSet<Key> = graph
        .modules
        .iter()
        .flat_map(|m| m.module.body.iter())
        .filter_map(|item| match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(c))) => Some(c),
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(ExportDecl { decl: Decl::Class(c), .. })) => Some(c),
            _ => None,
        })
        .filter(|c| graph.types.typed.contains_key(&c.class.span.lo))
        .map(|c| key(&c.ident))
        .collect();
    let program = if typed.is_empty() { crate::inline::Program::default() } else { crate::inline::Program::scan(graph) };
    let readable = readable(&found, &program, &typed);
    let mut stats = Stats { getters: readable.len(), reads: 0 };
    if readable.is_empty() {
        return stats;
    }
    for m in &mut graph.modules {
        let mut reads = Reads { readable: &readable, this: None, not_a_read: false, inside: Vec::new(), reads: 0 };
        m.module.visit_mut_with(&mut reads);
        stats.reads += reads.reads;
    }
    stats
}
