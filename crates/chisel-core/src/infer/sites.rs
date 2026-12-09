//! A measurement, not a pass (`CHISEL_SITES_DUMP=<file>`, `lib.rs`): the member sites of the linked
//! tree (a method's call, an accessor's read or write) by what the inference knows of their
//! receiver, each with the member it reaches in the closed world and the shape of that member's
//! body (its size as the inliner counts it, `inline::measure`, and what it holds), one JSON object
//! a line. The tree is not changed; nothing the bundle ships depends on it.
//!
//! [`keys`] lists the member sites of another tree (the minified one the back end gets) by the
//! places that could key them in the engine's table, to see which places the minifier keeps.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use swc_core::atoms::Atom;
use swc_core::common::{BytePos, Mark, SourceMap, Span, SyntaxContext};
use swc_core::ecma::ast::*;
use swc_core::ecma::transforms::base::resolver;
use swc_core::ecma::visit::{Visit, VisitMutWith, VisitWith};

use super::{prop_name, Inference, Rules, This, T, X};
use crate::structs::Typing;
use crate::types::{TargetKind, TargetSource, Types};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Method,
    Getter,
    Setter,
}

/// What a member's function is, as the dump reports it.
#[derive(Clone)]
struct MemberFn {
    /// Its real name (`get Wheel.spin`): what a profile calls it.
    name: String,
    at: BytePos,
    cost: usize,
    why: Option<&'static str>,
    form: &'static str,
    feats: Feats,
}

/// What a body holds (its own code: a nested function is counted as a closure, not walked).
#[derive(Clone, Copy, Default)]
struct Feats {
    stmts: usize,
    returns: usize,
    locals: usize,
    loops: usize,
    closures: usize,
    private: usize,
    sup: usize,
    arguments: usize,
    tries: usize,
    throws: usize,
    switches: usize,
    calls: usize,
    new_target: usize,
    async_gen: bool,
    /// A parameter that is no plain name (a default, a pattern, a rest).
    pattern_params: bool,
    /// The reads of its class's own name (bound inside the class).
    own_name: usize,
}

impl Visit for Feats {
    fn visit_stmt(&mut self, s: &Stmt) {
        self.stmts += 1;
        match s {
            Stmt::For(_) | Stmt::ForIn(_) | Stmt::ForOf(_) | Stmt::While(_) | Stmt::DoWhile(_) => self.loops += 1,
            Stmt::Try(_) => self.tries += 1,
            Stmt::Throw(_) => self.throws += 1,
            Stmt::Switch(_) => self.switches += 1,
            Stmt::Return(_) => self.returns += 1,
            _ => {}
        }
        s.visit_children_with(self);
    }
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        self.locals += 1;
        d.visit_children_with(self);
    }
    fn visit_function(&mut self, _: &Function) {
        self.closures += 1;
    }
    fn visit_arrow_expr(&mut self, _: &ArrowExpr) {
        self.closures += 1;
    }
    fn visit_class(&mut self, _: &Class) {
        self.closures += 1;
    }
    fn visit_private_name(&mut self, _: &PrivateName) {
        self.private += 1;
    }
    fn visit_super(&mut self, _: &Super) {
        self.sup += 1;
    }
    fn visit_ident(&mut self, id: &Ident) {
        if &*id.sym == "arguments" {
            self.arguments += 1;
        }
    }
    fn visit_meta_prop_expr(&mut self, _: &MetaPropExpr) {
        self.new_target += 1;
    }
    fn visit_call_expr(&mut self, c: &CallExpr) {
        self.calls += 1;
        c.visit_children_with(self);
    }
    fn visit_new_expr(&mut self, n: &NewExpr) {
        self.calls += 1;
        n.visit_children_with(self);
    }
}

fn callee_of(f: &Function, names: &HashMap<BytePos, String>, fallback: String, class: Option<&str>) -> MemberFn {
    let (cost, why, form) = crate::inline::measure(f);
    let mut feats = Feats { async_gen: f.is_async || f.is_generator, ..Default::default() };
    feats.pattern_params = !f.params.iter().all(|p| matches!(p.pat, Pat::Ident(_)));
    for p in &f.params {
        p.visit_with(&mut feats);
    }
    if let Some(b) = &f.body {
        b.stmts.visit_with(&mut feats);
        if let Some(c) = class {
            struct Own<'a>(&'a str, usize);
            impl Visit for Own<'_> {
                fn visit_ident(&mut self, id: &Ident) {
                    if &*id.sym == self.0 {
                        self.1 += 1;
                    }
                }
            }
            let mut own = Own(c, 0);
            b.stmts.visit_with(&mut own);
            feats.own_name = own.1;
        }
    }
    MemberFn { name: names.get(&f.span.lo).cloned().unwrap_or(fallback), at: f.span.lo, cost, why, form, feats }
}

/// Every class's members with a body (`#x` ones under their `#` name), by the class's place.
struct Members<'n> {
    names: &'n HashMap<BytePos, String>,
    out: HashMap<(BytePos, Atom, Kind), MemberFn>,
    class_names: HashMap<BytePos, String>,
}

impl Visit for Members<'_> {
    fn visit_class_decl(&mut self, c: &ClassDecl) {
        self.class_names.insert(c.class.span.lo, c.ident.sym.to_string());
        c.visit_children_with(self);
    }
    fn visit_class_expr(&mut self, c: &ClassExpr) {
        if let Some(id) = &c.ident {
            self.class_names.insert(c.class.span.lo, id.sym.to_string());
        }
        c.visit_children_with(self);
    }
    fn visit_class(&mut self, c: &Class) {
        let pos = c.span.lo;
        for m in &c.body {
            let (name, kind, f) = match m {
                ClassMember::Method(m) if !m.is_static => {
                    let Some(n) = prop_name(&m.key) else { continue };
                    let k = match m.kind {
                        MethodKind::Method => Kind::Method,
                        MethodKind::Getter => Kind::Getter,
                        MethodKind::Setter => Kind::Setter,
                    };
                    (n, k, &*m.function)
                }
                ClassMember::Method(m) => {
                    let Some(n) = prop_name(&m.key) else { continue };
                    if m.kind != MethodKind::Method {
                        continue;
                    }
                    (Atom::from(format!("static {n}")), Kind::Method, &*m.function)
                }
                ClassMember::PrivateMethod(m) => {
                    let k = match m.kind {
                        MethodKind::Method => Kind::Method,
                        MethodKind::Getter => Kind::Getter,
                        MethodKind::Setter => Kind::Setter,
                    };
                    (Atom::from(format!("#{}", m.key.name)), k, &*m.function)
                }
                _ => continue,
            };
            let fallback = format!("{}.{name}", self.class_names.get(&pos).map_or("<class>", |s| s.as_str()));
            let class = self.class_names.get(&pos).map(String::as_str);
            self.out.insert((pos, name, kind), callee_of(f, self.names, fallback, class));
        }
        c.visit_children_with(self);
    }
}

/// The walk of the sites, `this` as the inference's walk has it.
struct Sites<'a, 't> {
    inf: &'a mut Inference<'t>,
    cm: &'a SourceMap,
    names: &'a HashMap<BytePos, String>,
    members: &'a HashMap<(BytePos, Atom, Kind), MemberFn>,
    class_names: &'a HashMap<BytePos, String>,
    this: This,
    /// The enclosing functions' real names and places, innermost last.
    fns: Vec<(String, BytePos)>,
    out: Vec<Value>,
    /// The classes below each class, once asked.
    below: HashMap<u32, Vec<u32>>,
}

impl Sites<'_, '_> {
    fn place(&self, at: BytePos) -> String {
        if at.is_dummy() {
            return String::new();
        }
        let l = self.cm.lookup_char_pos(at);
        format!("{}:{}:{}", l.file.name, l.line, l.col_display + 1)
    }

    fn enter(&mut self, at: BytePos, default: &str) {
        let name = self.names.get(&at).cloned().unwrap_or_else(|| default.to_string());
        self.fns.push((name, at));
    }

    fn class_name(&self, pos: BytePos) -> String {
        self.class_names.get(&pos).cloned().unwrap_or_else(|| "<class>".to_string())
    }

    /// Where the type of `x` comes from: `this`, a `new` here, an annotation at the last step
    /// (a binding's, a field's, a result's), or the inference.
    fn origin(&mut self, x: &X) -> &'static str {
        match x {
            X::This(_) => "this",
            X::New(_) => "built",
            X::Ident(id) => match self.inf.bind_of.get(id) {
                Some(b) if self.inf.binds[*b as usize].declared.is_some() => "declared",
                _ => match self.inf.fn_of.get(id) {
                    Some(_) => "inferred",
                    None => "inferred",
                },
            },
            X::Member(o, name) => {
                let t = self.inf.ty(o);
                match t {
                    T::Inst(c) => {
                        let Some(&k) = self.inf.class_by_pos.get(&c) else { return "inferred" };
                        for ci in self.inf.chain(k) {
                            let cl = &self.inf.classes[ci as usize];
                            if let Some(d) = cl.declared.get(name) {
                                return if d.is_some() { "declared" } else { "inferred" };
                            }
                            if cl.fields.contains_key(name) {
                                return "inferred";
                            }
                            if let Some(&g) = cl.getters.get(name) {
                                return if self.inf.fns[g as usize].declared.is_some() { "declared" } else { "inferred" };
                            }
                        }
                        "inferred"
                    }
                    T::Decl(_) => "declared",
                    _ => "inferred",
                }
            }
            X::Call(callee, _) => match &**callee {
                X::Member(o, name) => {
                    let t = self.inf.ty(o);
                    if let T::Inst(c) = t {
                        if let Some(&k) = self.inf.class_by_pos.get(&c) {
                            for ci in self.inf.chain(k) {
                                if let Some(&m) = self.inf.classes[ci as usize].methods.get(name) {
                                    return if self.inf.fns[m as usize].declared.is_some() { "declared" } else { "inferred" };
                                }
                            }
                        }
                    }
                    if let T::Decl(_) = t {
                        return "declared";
                    }
                    "inferred"
                }
                X::Ident(id) => match self.inf.fn_of.get(id) {
                    Some(f) if self.inf.fns[*f as usize].declared.is_some() => "declared",
                    _ => "inferred",
                },
                _ => "inferred",
            },
            X::Index(o) => self.origin(o),
            _ => "inferred",
        }
    }

    /// The class of an instance `t` is (where it is one class).
    fn class_of(&mut self, t: &T) -> Option<u32> {
        match t {
            T::Inst(c) => self.inf.class_by_pos.get(c).copied(),
            T::Decl(id) => {
                let s = self.inf.summary(*id);
                if s.any || s.kinds != 1 {
                    return None;
                }
                s.class.and_then(|c| self.inf.class_by_pos.get(&c).copied())
            }
            _ => None,
        }
    }

    /// The classes that have an instance member `name` of any kind.
    fn has(&self, k: u32, name: &Atom) -> bool {
        let c = &self.inf.classes[k as usize];
        c.declared.contains_key(name) || c.fields.contains_key(name) || c.getters.contains_key(name) || c.setters.contains(name) || c.methods.contains_key(name)
    }

    fn record(&mut self, kind: &'static str, obj: &Expr, name: &Atom, prop: Span, expr: Span) {
        let fn_name = self.fns.last().map_or("<main>".to_string(), |(n, _)| n.clone());
        let fn_at = self.fns.last().map_or(String::new(), |(_, at)| self.place(*at));
        let mut v = json!({
            "kind": kind,
            "member": name.as_str(),
            "at": self.place(prop.lo),
            "key": prop.lo.0,
            "lo": expr.lo.0,
            "hi": expr.hi.0,
            "fn": fn_name,
            "fn_at": fn_at,
        });
        let name_classes = (0..self.inf.classes.len() as u32).filter(|k| {
            let c = &self.inf.classes[*k as usize];
            c.methods.contains_key(name) || c.getters.contains_key(name) || c.setters.contains(name)
        });
        v["name_classes"] = json!(name_classes.count());
        if matches!(obj, Expr::Lit(_)) {
            v["recv"] = json!("unknown");
            self.out.push(v);
            return;
        }
        self.inf.this = self.this;
        let x = self.inf.x(obj);
        let t = self.inf.ty(&x);
        if let T::Class(c) = t {
            v["recv"] = json!("static");
            v["class"] = json!(self.class_name(c));
            if let Some(&k) = self.inf.class_by_pos.get(&c) {
                if let Some(owner) = self.inf.chain(k).into_iter().find(|ci| self.inf.classes[*ci as usize].statics.contains_key(name)) {
                    let pos = self.inf.classes[owner as usize].pos;
                    v["mkind"] = json!("static");
                    self.callee(&mut v, pos, &Atom::from(format!("static {name}")), Kind::Method);
                }
            }
            self.out.push(v);
            return;
        }
        let Some(k) = self.class_of(&t) else {
            v["recv"] = json!("unknown");
            self.out.push(v);
            return;
        };
        v["recv"] = json!(self.origin(&x));
        v["class"] = json!(self.class_name(self.inf.classes[k as usize].pos));
        let chain = self.inf.chain(k);
        let Some(owner) = chain.iter().copied().find(|c| self.has(*c, name)) else {
            // No class of the chain has it, or the chain leaves the bundle's classes.
            v["mkind"] = json!("none");
            v["chain_whole"] = json!(self.inf.classes[*chain.last().unwrap() as usize].sup.is_none());
            self.out.push(v);
            return;
        };
        let oc = &self.inf.classes[owner as usize];
        let opos = oc.pos;
        let mkind = if oc.declared.contains_key(name) || oc.fields.contains_key(name) {
            "field"
        } else if oc.methods.contains_key(name) {
            "method"
        } else if oc.getters.contains_key(name) && oc.setters.contains(name) {
            "accessor"
        } else if oc.getters.contains_key(name) {
            "getter"
        } else {
            "setter"
        };
        v["mkind"] = json!(mkind);
        v["owner"] = json!(self.class_name(opos));
        // An override: a class below the owner that has a member of the name.
        let below = match self.below.get(&owner) {
            Some(b) => b.clone(),
            None => {
                let b: Vec<u32> = (0..self.inf.classes.len() as u32).filter(|j| *j != owner && self.inf.chain(*j).contains(&owner)).collect();
                self.below.insert(owner, b.clone());
                b
            }
        };
        v["below"] = json!(below.len());
        v["overridden"] = json!(below.iter().any(|j| self.has(*j, name)));
        // The chain ends at a class of the bundle that extends nothing.
        v["chain_whole"] = json!(self.inf.classes[*chain.last().unwrap() as usize].sup.is_none());
        let want = match (kind, mkind) {
            ("call", "method") => Some(Kind::Method),
            ("read", "getter" | "accessor") => Some(Kind::Getter),
            ("write", "setter" | "accessor") => Some(Kind::Setter),
            _ => None,
        };
        if let Some(want) = want {
            self.callee(&mut v, opos, name, want);
        }
        self.out.push(v);
    }

    fn callee(&mut self, v: &mut Value, pos: BytePos, name: &Atom, kind: Kind) {
        let Some(c) = self.members.get(&(pos, name.clone(), kind)) else { return };
        let f = c.feats;
        v["callee"] = json!(c.name);
        v["callee_at"] = json!(self.place(c.at));
        v["callee_key"] = json!(c.at.0);
        v["cost"] = json!(c.cost);
        v["why"] = json!(c.why);
        v["form"] = json!(c.form);
        v["feats"] = json!({
            "stmts": f.stmts, "returns": f.returns, "locals": f.locals, "loops": f.loops, "closures": f.closures,
            "private": f.private, "super": f.sup, "arguments": f.arguments, "tries": f.tries, "throws": f.throws,
            "switches": f.switches, "calls": f.calls, "new_target": f.new_target, "async_gen": f.async_gen,
            "pattern_params": f.pattern_params, "own_name": f.own_name,
        });
    }

    fn record_private(&mut self, kind: &'static str, obj: &Expr, name: &PrivateName, prop: Span, expr: Span) {
        let fn_name = self.fns.last().map_or("<main>".to_string(), |(n, _)| n.clone());
        let mut v = json!({
            "kind": kind, "member": format!("#{}", name.name), "at": self.place(prop.lo), "key": prop.lo.0, "lo": expr.lo.0, "hi": expr.hi.0,
            "fn": fn_name, "recv": if matches!(obj, Expr::This(_)) { "this" } else { "other" }, "private": true,
        });
        if let This::Inst(k) = self.this {
            let pos = self.inf.classes[k as usize].pos;
            let want = match kind {
                "call" => Kind::Method,
                "read" => Kind::Getter,
                _ => Kind::Setter,
            };
            let n = Atom::from(format!("#{}", name.name));
            v["class"] = json!(self.class_name(pos));
            if self.members.contains_key(&(pos, n.clone(), want)) {
                v["mkind"] = json!(match want {
                    Kind::Method => "method",
                    Kind::Getter => "getter",
                    Kind::Setter => "setter",
                });
                v["overridden"] = json!(false);
                self.callee(&mut v, pos, &n, want);
            } else {
                v["mkind"] = json!("field");
            }
        }
        self.out.push(v);
    }

    fn class_body(&mut self, c: &Class) {
        let k = self.inf.class_by_pos.get(&c.span.lo).copied();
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
                    self.function_body(&m.function);
                }
                ClassMember::PrivateMethod(m) => {
                    self.this = if m.is_static { stat } else { inst };
                    self.function_body(&m.function);
                }
                ClassMember::Constructor(ctor) => {
                    self.this = inst;
                    self.enter(ctor.span.lo, "<constructor>");
                    ctor.params.visit_with(self);
                    ctor.body.visit_with(self);
                    self.fns.pop();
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

    /// A function's parameters and body, `this` as set.
    fn function_body(&mut self, f: &Function) {
        self.enter(f.span.lo, "<fn>");
        f.params.visit_with(self);
        f.body.visit_with(self);
        self.fns.pop();
    }
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        _ => e,
    }
}

impl Visit for Sites<'_, '_> {
    fn visit_class(&mut self, c: &Class) {
        self.class_body(c);
    }
    fn visit_function(&mut self, f: &Function) {
        let saved = std::mem::replace(&mut self.this, This::None);
        self.function_body(f);
        self.this = saved;
    }
    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        self.enter(a.span.lo, "<arrow>");
        a.params.visit_with(self);
        a.body.visit_with(self);
        self.fns.pop();
    }
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if let Expr::Member(m) = unparen(callee) {
                match &m.prop {
                    MemberProp::Ident(n) => self.record("call", &m.obj, &n.sym, n.span, c.span),
                    MemberProp::PrivateName(p) => self.record_private("call", &m.obj, p, p.span, c.span),
                    MemberProp::Computed(k) => k.visit_with(self),
                }
                m.obj.visit_with(self);
                c.args.visit_with(self);
                return;
            }
        }
        c.visit_children_with(self);
    }
    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        if let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left {
            match &m.prop {
                MemberProp::Ident(n) => self.record("write", &m.obj, &n.sym, n.span, m.span),
                MemberProp::PrivateName(p) => self.record_private("write", &m.obj, p, p.span, m.span),
                MemberProp::Computed(k) => k.visit_with(self),
            }
            m.obj.visit_with(self);
            a.right.visit_with(self);
            return;
        }
        a.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Member(m) = unparen(&u.arg) {
            match &m.prop {
                MemberProp::Ident(n) => self.record("write", &m.obj, &n.sym, n.span, m.span),
                MemberProp::PrivateName(p) => self.record_private("write", &m.obj, p, p.span, m.span),
                MemberProp::Computed(k) => k.visit_with(self),
            }
            m.obj.visit_with(self);
            return;
        }
        u.visit_children_with(self);
    }
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete {
            if let Expr::Member(m) = unparen(&u.arg) {
                m.obj.visit_with(self);
                return;
            }
        }
        u.visit_children_with(self);
    }
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        match &m.prop {
            MemberProp::Ident(n) => self.record("read", &m.obj, &n.sym, n.span, m.span),
            MemberProp::PrivateName(p) => self.record_private("read", &m.obj, p, p.span, m.span),
            MemberProp::Computed(k) => k.visit_with(self),
        }
        m.obj.visit_with(self);
    }
}

/// The member sites of the linked `module` (see the module comment), one JSON object a line:
/// `kind` (`call` / `read` / `write`), `member`, `recv` (`this`, `declared`, `inferred`, `built`,
/// `static`, `unknown`), the receiver's `class`, what the name is on it (`mkind`: `method`,
/// `getter`, `setter`, `accessor`, `field`, `none`), its `owner`, whether a class below the owner
/// has the name too (`overridden`), the member's function (`callee`, its place, its size `cost`
/// and `why` not as the inliner reads it, its `feats`), the enclosing function (`fn`), and the
/// places that could key the site (`key`: the member's name, `lo` / `hi`: the expression). A call or a
/// read the target pass named (`types`: the table it filled, `Types::targets`) has its `target`
/// (`callee`, `callee_at`, `kind` `method` / `getter`, `source` `class` / `name`, `overridden`);
/// one it read and did not name, why (`untargeted`).
pub fn dump(module: &Module, typing: &Typing, cm: &SourceMap, names: &HashMap<BytePos, String>, types: &Types) -> String {
    let mut copy = module.clone();
    let (unresolved_mark, top_level_mark) = (Mark::new(), Mark::new());
    copy.visit_mut_with(&mut resolver(unresolved_mark, top_level_mark, false));
    let mut inf = Inference {
        typing,
        rules: Rules::from_env(),
        unresolved: [SyntaxContext::empty().apply_mark(unresolved_mark)].into_iter().collect(),
        typed: HashSet::new(),
        binds: Vec::new(),
        bind_of: HashMap::new(),
        fns: Vec::new(),
        fn_by_addr: HashMap::new(),
        fn_of: HashMap::new(),
        classes: Vec::new(),
        class_by_pos: HashMap::new(),
        class_of: HashMap::new(),
        assigned: Default::default(),
        this_writes: Vec::new(),
        other_writes: Vec::new(),
        callbacks: HashMap::new(),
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
    };
    copy.visit_with(&mut inf);
    inf.link();
    inf.solve();
    let mut members = Members { names, out: HashMap::new(), class_names: HashMap::new() };
    copy.visit_with(&mut members);
    let (members, class_names) = (members.out, members.class_names);
    // The classes whose `extends` the inference could not resolve to a class of the bundle.
    let open = inf.classes.iter().filter(|c| c.sup.is_some() && c.base.is_none()).count();
    let mut sites = Sites { inf: &mut inf, cm, names, members: &members, class_names: &class_names, this: This::None, fns: Vec::new(), out: Vec::new(), below: HashMap::new() };
    copy.visit_with(&mut sites);
    let mut text = json!({ "classes": sites.inf.classes.len(), "open_bases": open }).to_string();
    text.push('\n');
    let place = |at: BytePos| {
        let l = cm.lookup_char_pos(at);
        format!("{}:{}:{}", l.file.name, l.line, l.col_display + 1)
    };
    for v in &mut sites.out {
        if v["kind"] == "write" {
            continue;
        }
        let Some(key) = v["key"].as_u64().map(|k| BytePos(k as u32)) else { continue };
        if let Some(t) = types.targets.get(&key) {
            v["target"] = json!({
                "callee": names.get(&t.func).cloned().unwrap_or_default(),
                "callee_at": place(t.func),
                "kind": match t.kind { TargetKind::Method => "method", TargetKind::Getter => "getter" },
                "source": match t.source { TargetSource::Class => "class", TargetSource::Name => "name" },
                "overridden": t.overridden,
            });
        } else if let Some((_, Some(why))) = types.member_sites.get(&key) {
            v["untargeted"] = json!(why);
        }
    }
    for v in sites.out {
        text.push_str(&v.to_string());
        text.push('\n');
    }
    text
}

/// The member sites of `module` (the minified tree a back end gets), one a line: the kind, the
/// name, and the places `dump` reports for a site (`key`, `lo`, `hi`).
pub fn keys(module: &Module) -> String {
    struct K(String);
    impl K {
        fn add(&mut self, kind: &str, name: &str, prop: Span, expr: Span) {
            self.0.push_str(&format!("{kind}\t{name}\t{}\t{}\t{}\n", prop.lo.0, expr.lo.0, expr.hi.0));
        }
    }
    impl Visit for K {
        fn visit_call_expr(&mut self, c: &CallExpr) {
            if let Callee::Expr(callee) = &c.callee {
                if let Expr::Member(m) = unparen(callee) {
                    if let MemberProp::Ident(n) = &m.prop {
                        self.add("call", &n.sym, n.span, c.span);
                        m.obj.visit_with(self);
                        c.args.visit_with(self);
                        return;
                    }
                }
            }
            c.visit_children_with(self);
        }
        fn visit_assign_expr(&mut self, a: &AssignExpr) {
            if let AssignTarget::Simple(SimpleAssignTarget::Member(m)) = &a.left {
                if let MemberProp::Ident(n) = &m.prop {
                    self.add("write", &n.sym, n.span, m.span);
                    m.obj.visit_with(self);
                    a.right.visit_with(self);
                    return;
                }
            }
            a.visit_children_with(self);
        }
        fn visit_update_expr(&mut self, u: &UpdateExpr) {
            if let Expr::Member(m) = unparen(&u.arg) {
                if let MemberProp::Ident(n) = &m.prop {
                    self.add("write", &n.sym, n.span, m.span);
                    m.obj.visit_with(self);
                    return;
                }
            }
            u.visit_children_with(self);
        }
        fn visit_member_expr(&mut self, m: &MemberExpr) {
            if let MemberProp::Ident(n) = &m.prop {
                self.add("read", &n.sym, n.span, m.span);
            }
            m.visit_children_with(self);
        }
    }
    let mut k = K(String::new());
    module.visit_with(&mut k);
    k.0
}
