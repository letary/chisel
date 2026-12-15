//! The function a member site reaches (`Types::targets`), for the engine to inline (its
//! docs/language.md, "Inlined calls"): for a call `x.m(...)` and a read `x.p` of the linked tree,
//! by where the member's name starts, the method or the getter the site most likely runs, by where
//! that function's node starts. The engine puts a small one's body at the site behind a guard that
//! proves at run time that the site runs exactly that function, the call or the read as written
//! its slow path: a target is a hint, a wrong one costs a guard that misses, never a wrong result.
//! So the declarations are believed as TypeScript checked them, with no proof over the program.
//!
//! - **By the receiver's class** (`TargetSource::Class`): what the inference says the receiver is
//!   (`this` in a class's code, a declared type, an inferred one, `new C`; a union with `null` /
//!   `undefined` too): an instance of a class of the bundle, whose name is resolved along its chain
//!   (the class, then the classes it extends: the first that has a member of the name answers), to
//!   a method for a call, a getter for a read; a class itself (`C.m(...)`, `this.m(...)` in a
//!   static method), to a static method. A class below the declared one that has a member of the
//!   name makes the site polymorphic (`Target::overridden`): it is still named, its instances miss.
//! - **By a unique name** (`TargetSource::Name`), a weaker guess, where no class is known of the
//!   receiver (nothing, a declared object type or a union): the name exactly one class of the
//!   program has a member of, a method, or a getter (a setter beside it allowed), and nothing else
//!   declares or writes (another class's member, a field, an object literal's key, a property
//!   written on another object), and no builtin's prototype has (`push`, `get`, `then` ...).
//! - **Not named**: a site whose receiver is a builtin's value (an array, a string, a number), a
//!   global's member (`Math.sqrt`), an object literal; a name that is a field (a function in a
//!   field), a setter, a method read as a value; a static getter (whose guard never passes). And,
//!   as cheap filters of what the engine would refuse anyway: a callee with no body, an async one
//!   or a generator, one past `LARGE` nodes, one whose class is not at the module's top level; a
//!   call with a spread or more arguments than the callee has parameters, an optional one.
//!
//! The sites chisel's own inliner wrote out are gone from the linked tree, and so not named. A
//! place two sites share (a body chisel's inliner copied) is named when they name the same function.

use std::collections::{HashMap, HashSet};

use swc_core::atoms::Atom;
use swc_core::common::BytePos;
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitWith};

use super::{prop_name, Inference, This, T};
use crate::types::{Target, TargetKind, TargetSource};

/// A body past this many expressions and statements is not named: the engine inlines a body
/// compiled to at most 80 instructions (its `inline::MAX_BODY`; it was 40), and a body of that
/// size is some 4 to 6 nodes an instruction. Twice that is obviously large, whatever the engine's
/// cap is set to.
const LARGE: usize = 1024;

/// The names a builtin's prototype has, which a receiver nobody typed most likely reaches: never
/// named by a unique name.
const BUILTIN: &[&str] = &[
    // Object, Function.
    "constructor", "toString", "toLocaleString", "valueOf", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toJSON", "call", "apply", "bind", "name", "length", "prototype",
    // Array, typed arrays.
    "at", "concat", "copyWithin", "entries", "every", "fill", "filter", "find", "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "forEach", "includes", "indexOf", "join", "keys",
    "lastIndexOf", "map", "pop", "push", "reduce", "reduceRight", "reverse", "shift", "slice", "some", "sort", "splice", "unshift", "values", "toReversed", "toSorted", "toSpliced", "with",
    "subarray", "buffer", "byteLength", "byteOffset",
    // String.
    "charAt", "charCodeAt", "codePointAt", "endsWith", "startsWith", "localeCompare", "match", "matchAll", "normalize", "padEnd", "padStart", "repeat", "replace", "replaceAll", "search",
    "split", "substring", "substr", "toLowerCase", "toUpperCase", "trim", "trimStart", "trimEnd",
    // Map, Set, WeakMap, WeakSet, WeakRef.
    "get", "set", "has", "delete", "clear", "add", "size", "deref",
    // Promise, iterators, RegExp, Number, Error, Date.
    "then", "catch", "finally", "next", "return", "throw", "test", "exec", "toFixed", "toPrecision", "toExponential", "message", "stack", "cause", "getTime",
];

/// What a class's static side has under a name (`Decls::statics`).
#[derive(Clone, Copy)]
enum Static {
    Method(BytePos),
    Accessor,
    Field,
}

/// What the target pass knows of a function that may be named: how many parameters it has, and
/// why it is not named (`None`: it may be).
#[derive(Clone, Copy)]
struct CalleeInfo {
    params: usize,
    why: Option<&'static str>,
}

/// The declarations the target pass reads besides the inference's classes (`Decls::collect`).
#[derive(Default)]
struct Decls {
    /// Every class member's function, by where it starts.
    callees: HashMap<BytePos, CalleeInfo>,
    /// Each class's static members, by the class's place.
    statics: HashMap<BytePos, HashMap<Atom, Static>>,
    /// The names an object literal has a property of, or a write `o.n = …` (not on `this`) writes.
    literal_keys: HashSet<Atom>,
    written: HashSet<Atom>,
}

/// Whether a body may be named, by what the tree says cheaply (the engine says the rest).
fn callee_why(f: &Function) -> Option<&'static str> {
    struct Nodes(usize);
    impl Visit for Nodes {
        fn visit_expr(&mut self, e: &Expr) {
            self.0 += 1;
            if self.0 <= LARGE {
                e.visit_children_with(self);
            }
        }
        fn visit_stmt(&mut self, s: &Stmt) {
            self.0 += 1;
            if self.0 <= LARGE {
                s.visit_children_with(self);
            }
        }
    }
    let Some(body) = &f.body else { return Some("a callee with no body") };
    if f.is_async || f.is_generator {
        return Some("an async callee or a generator");
    }
    if f.span.lo.is_dummy() {
        return Some("a callee with no place");
    }
    let mut n = Nodes(0);
    body.stmts.visit_with(&mut n);
    (n.0 > LARGE).then_some("a large callee")
}

impl Decls {
    fn collect(module: &Module) -> Decls {
        // The classes the module makes at its top level: the engine inlines no other's members.
        let mut top: HashSet<BytePos> = HashSet::new();
        for item in &module.body {
            let decl = match item {
                ModuleItem::Stmt(Stmt::Decl(d)) => d,
                ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(e)) => &e.decl,
                _ => continue,
            };
            match decl {
                Decl::Class(c) => _ = top.insert(c.class.span.lo),
                Decl::Var(v) => {
                    for d in &v.decls {
                        if let Some(Expr::Class(c)) = d.init.as_deref().map(unparen) {
                            top.insert(c.class.span.lo);
                        }
                    }
                }
                _ => {}
            }
        }
        let mut d = Decls::default();
        d.walk(module, &top);
        d
    }

    fn walk(&mut self, module: &Module, top: &HashSet<BytePos>) {
        struct W<'a> {
            d: &'a mut Decls,
            top: &'a HashSet<BytePos>,
        }
        impl Visit for W<'_> {
            fn visit_class(&mut self, c: &Class) {
                let pos = c.span.lo;
                let nested = !self.top.contains(&pos);
                for m in &c.body {
                    match m {
                        ClassMember::Method(m) => {
                            let f = &*m.function;
                            let why = callee_why(f).or(nested.then_some("a callee whose class is not at the top level"));
                            self.d.callees.insert(f.span.lo, CalleeInfo { params: f.params.len(), why });
                            if m.is_static {
                                if let Some(n) = prop_name(&m.key) {
                                    let s = match m.kind {
                                        MethodKind::Method => Static::Method(f.span.lo),
                                        _ => Static::Accessor,
                                    };
                                    self.d.statics.entry(pos).or_default().insert(n, s);
                                }
                            }
                        }
                        ClassMember::ClassProp(p) if p.is_static => {
                            if let Some(n) = prop_name(&p.key) {
                                self.d.statics.entry(pos).or_default().insert(n, Static::Field);
                            }
                        }
                        _ => {}
                    }
                }
                c.visit_children_with(self);
            }
            fn visit_prop(&mut self, p: &Prop) {
                let key = match p {
                    Prop::Shorthand(id) => Some(id.sym.clone()),
                    Prop::KeyValue(kv) => prop_name(&kv.key),
                    Prop::Assign(a) => Some(a.key.sym.clone()),
                    Prop::Getter(g) => prop_name(&g.key),
                    Prop::Setter(s) => prop_name(&s.key),
                    Prop::Method(m) => prop_name(&m.key),
                };
                if let Some(k) = key {
                    self.d.literal_keys.insert(k);
                }
                p.visit_children_with(self);
            }
            fn visit_assign_expr(&mut self, a: &AssignExpr) {
                if let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left {
                    if let (MemberProp::Ident(n), false) = (&m.prop, matches!(&*m.obj, Expr::This(_))) {
                        self.d.written.insert(n.sym.clone());
                    }
                }
                a.visit_children_with(self);
            }
        }
        module.visit_with(&mut W { d: self, top });
    }
}

/// What the pass found: the targets, and what it made of every site (`Types::member_sites`).
pub(super) struct Found {
    pub(super) targets: HashMap<BytePos, Target>,
    pub(super) sites: HashMap<BytePos, (bool, Option<&'static str>)>,
}

/// The targets of the member sites of `module`, the resolved copy `inf` walked and solved.
pub(super) fn find(inf: &mut Inference, module: &Module) -> Found {
    let decls = Decls::collect(module);
    let unique = unique_names(inf, &decls);
    let classes = inf.class_by_pos.clone();
    let mut pass = Pass { inf, decls: &decls, unique: &unique, below: HashMap::new(), targets: HashMap::new(), sites: HashMap::new(), conflicts: HashSet::new() };
    let mut walk = Walk { classes: &classes, this: This::None, on: |this: This, obj: &Expr, name: &IdentName, args: Option<&[ExprOrSpread]>| pass.site(this, obj, name, args) };
    module.visit_with(&mut walk);
    Found { targets: pass.targets, sites: pass.sites }
}

/// The names one class of the program has a member of, and nothing else (see the module comment):
/// the function and its kind.
fn unique_names(inf: &Inference, decls: &Decls) -> HashMap<Atom, Target> {
    #[derive(Default)]
    struct Named {
        classes: HashSet<u32>,
        methods: Vec<BytePos>,
        getters: Vec<BytePos>,
        setter: bool,
        other: usize,
    }
    let mut names: HashMap<Atom, Named> = HashMap::new();
    for (k, c) in inf.classes.iter().enumerate() {
        let k = k as u32;
        for (n, f) in &c.methods {
            let e = names.entry(n.clone()).or_default();
            e.classes.insert(k);
            e.methods.push(inf.fns[*f as usize].at);
        }
        for (n, f) in &c.getters {
            let e = names.entry(n.clone()).or_default();
            e.classes.insert(k);
            e.getters.push(inf.fns[*f as usize].at);
        }
        for n in &c.setters {
            let e = names.entry(n.clone()).or_default();
            e.classes.insert(k);
            e.setter = true;
        }
        for n in c.fields.keys().chain(c.declared.keys()) {
            let e = names.entry(n.clone()).or_default();
            e.classes.insert(k);
            e.other += 1;
        }
    }
    for statics in decls.statics.values() {
        for n in statics.keys() {
            names.entry(n.clone()).or_default().other += 1;
        }
    }
    let mut out = HashMap::new();
    for (name, e) in names {
        if e.classes.len() != 1 || e.other != 0 || BUILTIN.contains(&name.as_str()) || decls.literal_keys.contains(&name) {
            continue;
        }
        // A write of the name on another object makes it a field there, but where the class has a
        // setter of it, the write may well be the setter's.
        if decls.written.contains(&name) && !e.setter {
            continue;
        }
        let (func, kind) = match (&e.methods[..], &e.getters[..], e.setter) {
            ([m], [], false) => (*m, TargetKind::Method),
            ([], [g], _) => (*g, TargetKind::Getter),
            _ => continue,
        };
        out.insert(name, Target { func, kind, source: TargetSource::Name, overridden: false });
    }
    out
}

struct Pass<'a, 't> {
    inf: &'a mut Inference<'t>,
    decls: &'a Decls,
    unique: &'a HashMap<Atom, Target>,
    /// The classes below each class, once asked.
    below: HashMap<u32, Vec<u32>>,
    targets: HashMap<BytePos, Target>,
    sites: HashMap<BytePos, (bool, Option<&'static str>)>,
    /// The places two sites share that name different functions.
    conflicts: HashSet<BytePos>,
}

impl Pass<'_, '_> {
    fn site(&mut self, this: This, obj: &Expr, name: &IdentName, args: Option<&[ExprOrSpread]>) {
        let key = name.span.lo;
        if key.is_dummy() {
            return;
        }
        let call = args.is_some();
        let found = self.target(this, obj, &name.sym, args);
        if self.conflicts.contains(&key) {
            return;
        }
        match found {
            Ok(t) => match self.targets.get(&key) {
                Some(old) if old.func != t.func || old.kind != t.kind => {
                    self.targets.remove(&key);
                    self.conflicts.insert(key);
                    self.sites.insert(key, (call, Some("two sites at one place, two callees")));
                }
                Some(_) => {}
                None => {
                    self.targets.insert(key, t);
                    self.sites.insert(key, (call, None));
                }
            },
            Err(why) => {
                // A site that shares its place with a named one is named with it.
                if !self.targets.contains_key(&key) {
                    self.sites.insert(key, (call, Some(why)));
                }
            }
        }
    }

    /// The target of a site: `args` a call's arguments (`None`: a read).
    fn target(&mut self, this: This, obj: &Expr, name: &Atom, args: Option<&[ExprOrSpread]>) -> Result<Target, &'static str> {
        let kind = if args.is_some() { TargetKind::Method } else { TargetKind::Getter };
        if matches!(obj, Expr::Lit(_)) {
            return Err("a literal's member");
        }
        self.inf.this = this;
        let x = self.inf.x(obj);
        if self.inf.global(&x).is_some() {
            return Err("a global's member");
        }
        let t = self.inf.ty(&x);
        let declared = matches!(t, T::Decl(_));
        let target = match t {
            T::Inst(c) => {
                let k = *self.inf.class_by_pos.get(&c).ok_or("an instance of a class outside the bundle")?;
                let f = self.instance(k, name, kind)?;
                Target { func: self.inf.fns[f as usize].at, kind, source: TargetSource::Class, overridden: self.overridden(k, name) }
            }
            T::Class(c) => {
                let k = *self.inf.class_by_pos.get(&c).ok_or("a class outside the bundle")?;
                let func = self.static_member(k, name, kind)?;
                Target { func, kind, source: TargetSource::Class, overridden: false }
            }
            T::Arr(_) | T::Dense(_) | T::Typed(_) | T::Str | T::Num | T::Bool => return Err("a builtin's value"),
            T::Fn(_) => return Err("a function's member"),
            T::Obj(_) => return Err("an object literal's member"),
            T::Decl(_) | T::Unknown | T::Bottom | T::Nil => match self.unique.get(name) {
                Some(u) if u.kind == kind => *u,
                _ if declared => return Err("an object type's member"),
                _ => return Err("the receiver unknown"),
            },
        };
        let callee = self.decls.callees.get(&target.func).copied().ok_or("a callee the pass does not see")?;
        if let Some(why) = callee.why {
            return Err(why);
        }
        if let Some(args) = args {
            if args.iter().any(|a| a.spread.is_some()) {
                return Err("a spread argument");
            }
            if args.len() > callee.params {
                return Err("more arguments than parameters");
            }
        }
        Ok(target)
    }

    /// The function an instance of the class `k` reaches under `name` (an index of `fns`): the
    /// first class of its chain that has a member of the name answers.
    fn instance(&mut self, k: u32, name: &Atom, kind: TargetKind) -> Result<u32, &'static str> {
        let chain = self.inf.chain(k);
        for &c in &chain {
            let class = &self.inf.classes[c as usize];
            if class.declared.contains_key(name) || class.fields.contains_key(name) {
                return Err("a field");
            }
            if let Some(&m) = class.methods.get(name) {
                return if kind == TargetKind::Method { Ok(m) } else { Err("a method read as a value") };
            }
            if let Some(&g) = class.getters.get(name) {
                return if kind == TargetKind::Getter { Ok(g) } else { Err("a getter's value called") };
            }
            if class.setters.contains(name) {
                return Err("a setter only");
            }
        }
        let last = &self.inf.classes[*chain.last().unwrap() as usize];
        Err(if last.sup.is_some() { "inherited from a base outside the bundle" } else { "not on the class" })
    }

    /// The static method the class `k` reaches under `name`, by where it starts.
    fn static_member(&mut self, k: u32, name: &Atom, kind: TargetKind) -> Result<BytePos, &'static str> {
        let chain = self.inf.chain(k);
        for &c in &chain {
            let pos = self.inf.classes[c as usize].pos;
            match self.decls.statics.get(&pos).and_then(|s| s.get(name)) {
                Some(Static::Method(f)) if kind == TargetKind::Method => return Ok(*f),
                Some(Static::Method(_)) => return Err("a method read as a value"),
                Some(Static::Accessor) => return Err("a static accessor"),
                Some(Static::Field) => return Err("a field"),
                None => {}
            }
        }
        Err("not on the class")
    }

    /// Whether a class below `k` has a member `name` (an instance of it reaches that one).
    fn overridden(&mut self, k: u32, name: &Atom) -> bool {
        let below = match self.below.get(&k) {
            Some(b) => b,
            None => {
                let b: Vec<u32> = (0..self.inf.classes.len() as u32).filter(|j| *j != k && self.inf.chain(*j).contains(&k)).collect();
                self.below.entry(k).or_insert(b)
            }
        };
        below.iter().any(|j| {
            let c = &self.inf.classes[*j as usize];
            c.declared.contains_key(name) || c.fields.contains_key(name) || c.getters.contains_key(name) || c.setters.contains(name) || c.methods.contains_key(name)
        })
    }
}

/// The calls `x.m(...)` and the reads `x.p` of a tree as the engine sees them (its
/// `compile/inline.rs`): a call not optional whose callee is a member with a plain name, a read
/// that is a value (no assignment's or update's target, no `delete`, no `?.`, no call's callee),
/// each with `this` where it is (the class's instance in its instance code, the class in its
/// static code; `classes`: the inference's index of each class's place).
struct Walk<'c, F> {
    classes: &'c HashMap<BytePos, u32>,
    this: This,
    on: F,
}

type OnSite<'x> = (This, &'x Expr, &'x IdentName, Option<&'x [ExprOrSpread]>);

impl<F: FnMut(This, &Expr, &IdentName, Option<&[ExprOrSpread]>)> Walk<'_, F> {
    fn site(&mut self, (this, obj, name, args): OnSite) {
        (self.on)(this, obj, name, args);
    }

    fn class_body(&mut self, c: &Class) {
        let k = self.classes.get(&c.span.lo).copied();
        let inst = k.map_or(This::None, This::Inst);
        let stat = k.map_or(This::None, This::Class);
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

    /// A member that is written, not read: its object and its computed key.
    fn target(&mut self, m: &MemberExpr) {
        m.obj.visit_with(self);
        if let MemberProp::Computed(k) = &m.prop {
            k.visit_with(self);
        }
    }
}

impl<F: FnMut(This, &Expr, &IdentName, Option<&[ExprOrSpread]>)> Visit for Walk<'_, F> {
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
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if let Expr::Member(m) = unparen(callee) {
                if let MemberProp::Ident(n) = &m.prop {
                    self.site((self.this, &m.obj, n, Some(c.args.as_slice())));
                    m.obj.visit_with(self);
                    c.args.visit_with(self);
                    return;
                }
            }
        }
        c.visit_children_with(self);
    }
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        if let MemberProp::Ident(n) = &m.prop {
            self.site((self.this, &m.obj, n, None));
        }
        m.visit_children_with(self);
    }
    fn visit_opt_chain_expr(&mut self, o: &OptChainExpr) {
        // `x?.m()`, `x?.p` and the members of their chain: no site the engine inlines.
        match &*o.base {
            OptChainBase::Member(m) => self.target(m),
            OptChainBase::Call(c) => {
                match unparen(&c.callee) {
                    Expr::Member(m) => self.target(m),
                    e => e.visit_with(self),
                }
                c.args.visit_with(self);
            }
        }
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        if let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left {
            self.target(m);
            a.right.visit_with(self);
            return;
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Member(m) = unparen(&u.arg) {
            self.target(m);
            return;
        }
        u.visit_children_with(self);
    }
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete {
            if let Expr::Member(m) = unparen(&u.arg) {
                self.target(m);
                return;
            }
        }
        u.visit_children_with(self);
    }
    fn visit_pat(&mut self, p: &Pat) {
        // A member a pattern writes (`[a.x, b.y] = …`, `for (o.k of …)`).
        if let Pat::Expr(e) = p {
            if let Expr::Member(m) = unparen(e) {
                self.target(m);
                return;
            }
        }
        p.visit_children_with(self);
    }
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        _ => e,
    }
}

/// The member sites of `module` (the tree a back end gets) as the target pass reads them, each by
/// where its member's name starts, and whether it is a call: what the back end's report counts the
/// targets against.
pub fn sites(module: &Module) -> Vec<(BytePos, bool)> {
    let classes = HashMap::new();
    let mut out = Vec::new();
    let mut walk = Walk { classes: &classes, this: This::None, on: |_: This, _: &Expr, name: &IdentName, args: Option<&[ExprOrSpread]>| out.push((name.span.lo, args.is_some())) };
    module.visit_with(&mut walk);
    out
}
