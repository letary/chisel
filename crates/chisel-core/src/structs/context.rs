//! The declared types a callback is written against: what TypeScript reads an unannotated parameter
//! off (`scene.on("tap", (ev) => …)`, `ev.track({ onMove(pos) {} })`). The other readers of the
//! declarations need a value's type alone; here a signature's parameters are kept, and the members
//! of the interfaces and the classes with what they extend.
//!
//! A type is read for its callbacks only, and loosely: type arguments are dropped but for `this`
//! (`style: Style<this, S>` chains), a type parameter is its default or its constraint, `Omit<T, K>` and its kind are `T`. What comes of it is a hint
//! the engine guards (`infer/context.rs`), never what chisel's own passes trust.

use std::collections::HashMap;
use std::sync::Arc;

use super::*;

#[derive(Clone, Debug)]
pub(super) enum C {
    /// A name (`true`: a global's), and which of its type arguments are `this` (`None`) or a type
    /// parameter, which may be (the others are dropped).
    Name(String, bool, Vec<(usize, Option<String>)>),
    /// A type parameter: its default or its constraint, unless the argument is `this`.
    Param(String, Box<C>),
    Fn(Arc<Sig>),
    Shape(Arc<Shape>),
    /// A union's or an intersection's members.
    Any(Vec<C>),
    /// `T["name"]`.
    Prop(Box<C>, String),
    /// `T[K]`, `K` a type parameter `extends keyof …`: the member the call's literal names.
    Keyed(Box<C>, String),
    /// Such a type parameter.
    Key(String),
    /// A string's literal type (an overload's `channel: "click"`).
    Lit(String),
    This,
    Other,
}

#[derive(Debug)]
pub(super) struct Sig {
    /// Each parameter for its callbacks, and as a value's type.
    params: Vec<(C, Raw)>,
    rest: bool,
    ret: C,
}

/// An object type's, an interface's or a class's members (an overloaded method once a signature; a
/// class's constructor is `new`).
#[derive(Debug, Default)]
pub(super) struct Shape {
    extends: Vec<C>,
    members: Vec<(String, C)>,
}

/// What a module declares of them, by name or by where a node starts.
#[derive(Default, Debug)]
pub(super) struct Contexts {
    /// (With the names of its type parameters.)
    names: HashMap<String, Vec<(Vec<String>, C)>>,
    classes: HashMap<BytePos, C>,
    fns: HashMap<BytePos, Vec<C>>,
    binds: HashMap<BytePos, C>,
}

impl Contexts {
    pub(super) fn functions(&self) -> impl Iterator<Item = BytePos> + '_ {
        self.fns.keys().copied()
    }
}

pub(super) fn collect(module: &Module, unresolved: SyntaxContext) -> Contexts {
    let mut w = Walk { out: Contexts::default(), unresolved, scope: Vec::new(), overloads: HashMap::new() };
    module.visit_with(&mut w);
    w.out
}

struct Walk {
    out: Contexts,
    unresolved: SyntaxContext,
    /// The type parameters in scope, each as its default or its constraint.
    scope: Vec<(String, C)>,
    /// The signatures of functions whose body is still to come.
    overloads: HashMap<String, Vec<C>>,
}

fn type_params(d: Option<&TsTypeParamDecl>) -> Vec<String> {
    d.iter().flat_map(|d| &d.params).map(|p| p.name.sym.to_string()).collect()
}

/// `c` with the type parameters `names` being `this`.
fn with_this(c: &C, names: &[&String]) -> C {
    let go = |c: &C| with_this(c, names);
    let boxed = |c: &C| Box::new(with_this(c, names));
    match c {
        C::Param(n, _) if names.contains(&n) => C::This,
        C::Param(n, c) => C::Param(n.clone(), boxed(c)),
        C::Any(cs) => C::Any(cs.iter().map(go).collect()),
        C::Prop(c, n) => C::Prop(boxed(c), n.clone()),
        C::Keyed(c, n) => C::Keyed(boxed(c), n.clone()),
        C::Fn(s) => C::Fn(Arc::new(Sig { params: s.params.iter().map(|(c, r)| (go(c), r.clone())).collect(), rest: s.rest, ret: go(&s.ret) })),
        C::Shape(s) => C::Shape(Arc::new(Shape { extends: s.extends.iter().map(go).collect(), members: s.members.iter().map(|(n, c)| (n.clone(), go(c))).collect() })),
        C::Name(n, free, this) => C::Name(n.clone(), *free, this.iter().map(|(i, a)| (*i, a.clone().filter(|a| !names.contains(&a)))).collect()),
        C::Key(_) | C::Lit(_) | C::This | C::Other => c.clone(),
    }
}

impl Walk {
    fn within<R>(&mut self, params: Option<&TsTypeParamDecl>, f: impl FnOnce(&mut Self) -> R) -> R {
        let n = self.scope.len();
        for p in params.iter().flat_map(|d| &d.params) {
            let name = p.name.sym.to_string();
            let c = match (&p.default, &p.constraint) {
                (_, Some(t)) if matches!(&**t, TsType::TsTypeOperator(o) if o.op == TsTypeOperatorOp::KeyOf) => C::Key(name.clone()),
                (Some(t), _) | (None, Some(t)) => C::Param(name.clone(), Box::new(self.ty(t))),
                (None, None) => C::Param(name.clone(), Box::new(C::Other)),
            };
            self.scope.push((name, c));
        }
        let r = f(self);
        self.scope.truncate(n);
        r
    }

    fn scoped(&self, name: &str) -> Option<&C> {
        self.scope.iter().rev().find(|(n, _)| n == name).map(|(_, c)| c)
    }

    fn ty(&mut self, t: &TsType) -> C {
        match t {
            TsType::TsTypeRef(r) => {
                let TsEntityName::Ident(id) = &r.type_name else { return C::Other };
                let free = id.ctxt == self.unresolved;
                if !free {
                    if let Some(c) = self.scoped(&id.sym) {
                        return c.clone();
                    }
                }
                let same = matches!(id.sym.as_str(), "Omit" | "Pick" | "Partial" | "Required" | "Readonly" | "NonNullable" | "Exclude" | "Extract");
                match r.type_params.as_deref().and_then(|p| p.params.first()) {
                    Some(t) if free && same => self.ty(t),
                    _ => {
                        let args = r.type_params.iter().flat_map(|p| &p.params).enumerate();
                        let this = args.filter_map(|(i, t)| match &**t {
                            TsType::TsThisType(_) => Some((i, None)),
                            TsType::TsTypeRef(TsTypeRef { type_name: TsEntityName::Ident(id), type_params: None, .. }) if self.scoped(&id.sym).is_some() => Some((i, Some(id.sym.to_string()))),
                            _ => None,
                        });
                        C::Name(id.sym.to_string(), free, this.collect())
                    }
                }
            }
            TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(f)) => self.sig(f.type_params.as_deref(), &f.params, Some(&f.type_ann)),
            TsType::TsTypeLit(l) => C::Shape(Arc::new(Shape { extends: Vec::new(), members: self.members(&l.members) })),
            TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(u)) => C::Any(u.types.iter().map(|t| self.ty(t)).collect()),
            TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsIntersectionType(i)) => C::Any(i.types.iter().map(|t| self.ty(t)).collect()),
            TsType::TsParenthesizedType(p) => self.ty(&p.type_ann),
            TsType::TsTypeOperator(o) if o.op == TsTypeOperatorOp::ReadOnly => self.ty(&o.type_ann),
            TsType::TsIndexedAccessType(i) => {
                let of = Box::new(self.ty(&i.obj_type));
                match self.ty(&i.index_type) {
                    C::Key(k) => C::Keyed(of, k),
                    C::Lit(s) => C::Prop(of, s),
                    _ => C::Other,
                }
            }
            TsType::TsLitType(TsLitType { lit: TsLit::Str(s), .. }) => s.value.as_str().map_or(C::Other, |s| C::Lit(s.to_string())),
            TsType::TsThisType(_) => C::This,
            _ => C::Other,
        }
    }

    /// A parameter's annotation, both ways.
    fn param(&mut self, t: Option<&TsTypeAnn>) -> (C, Raw) {
        let Some(t) = t else { return (C::Other, Raw::Other) };
        let names: Vec<String> = self.scope.iter().map(|(n, _)| n.clone()).collect();
        (self.ty(&t.type_ann), erase(raw(&t.type_ann, self.unresolved), &names))
    }

    fn sig(&mut self, params: Option<&TsTypeParamDecl>, ps: &[TsFnParam], ret: Option<&TsTypeAnn>) -> C {
        self.within(params, |w| {
            let rest = matches!(ps.last(), Some(TsFnParam::Rest(_)));
            let params = ps
                .iter()
                .map(|p| match p {
                    TsFnParam::Ident(b) => w.param(b.type_ann.as_deref()),
                    TsFnParam::Array(p) => w.param(p.type_ann.as_deref()),
                    TsFnParam::Object(p) => w.param(p.type_ann.as_deref()),
                    TsFnParam::Rest(_) => (C::Other, Raw::Other),
                })
                .collect();
            let ret = ret.map_or(C::Other, |t| w.ty(&t.type_ann));
            C::Fn(Arc::new(Sig { params, rest, ret }))
        })
    }

    fn pats<'a>(&mut self, params: Option<&TsTypeParamDecl>, ps: impl Iterator<Item = &'a Pat>, ret: Option<&TsTypeAnn>) -> C {
        self.within(params, |w| {
            let mut rest = false;
            let params = ps
                .map(|p| {
                    let p = match p {
                        Pat::Assign(a) => &*a.left,
                        p => p,
                    };
                    match p {
                        Pat::Ident(b) => w.param(b.type_ann.as_deref()),
                        Pat::Array(p) => w.param(p.type_ann.as_deref()),
                        Pat::Object(p) => w.param(p.type_ann.as_deref()),
                        Pat::Rest(_) => {
                            rest = true;
                            (C::Other, Raw::Other)
                        }
                        _ => (C::Other, Raw::Other),
                    }
                })
                .collect();
            let ret = ret.map_or(C::Other, |t| w.ty(&t.type_ann));
            C::Fn(Arc::new(Sig { params, rest, ret }))
        })
    }

    fn function(&mut self, f: &Function) -> C {
        self.pats(f.type_params.as_deref(), f.params.iter().map(|p| &p.pat), f.return_type.as_deref())
    }

    fn members(&mut self, members: &[TsTypeElement]) -> Vec<(String, C)> {
        let name = |k: &Expr| match k {
            Expr::Ident(id) => Some(id.sym.to_string()),
            Expr::Lit(Lit::Str(s)) => s.value.as_str().map(str::to_string),
            _ => None,
        };
        members
            .iter()
            .filter_map(|m| match m {
                TsTypeElement::TsMethodSignature(s) => Some((name(&s.key)?, self.sig(s.type_params.as_deref(), &s.params, s.type_ann.as_deref()))),
                TsTypeElement::TsPropertySignature(p) => Some((name(&p.key)?, self.ty(&p.type_ann.as_ref()?.type_ann))),
                _ => None,
            })
            .collect()
    }

    fn class(&mut self, c: &Class) -> Shape {
        let key = |k: &PropName| match k {
            PropName::Ident(i) => Some(i.sym.to_string()),
            PropName::Str(s) => s.value.as_str().map(str::to_string),
            _ => None,
        };
        let extends = match c.super_class.as_deref() {
            Some(Expr::Ident(id)) => vec![C::Name(id.sym.to_string(), id.ctxt == self.unresolved, Vec::new())],
            _ => Vec::new(),
        };
        // A method with overloads is its overloads: the implementation's signature is no caller's.
        let (mut members, mut overloaded) = (Vec::new(), HashSet::new());
        for m in &c.body {
            let (name, c, body) = match m {
                ClassMember::Method(m) if !m.is_static && m.kind == MethodKind::Method => {
                    let Some(n) = key(&m.key) else { continue };
                    let c = self.function(&m.function);
                    (n, c, m.function.body.is_some() || m.is_abstract)
                }
                ClassMember::Method(m) if !m.is_static && m.kind == MethodKind::Getter => {
                    let (Some(n), Some(t)) = (key(&m.key), &m.function.return_type) else { continue };
                    (n, self.ty(&t.type_ann), true)
                }
                ClassMember::Constructor(k) => {
                    let ps: Vec<Pat> = k
                        .params
                        .iter()
                        .map(|p| match p {
                            ParamOrTsParamProp::Param(p) => p.pat.clone(),
                            ParamOrTsParamProp::TsParamProp(p) => match &p.param {
                                TsParamPropParam::Ident(b) => Pat::Ident(b.clone()),
                                TsParamPropParam::Assign(a) => Pat::Assign(a.clone()),
                            },
                        })
                        .collect();
                    ("new".to_string(), self.pats(None, ps.iter(), None), k.body.is_some())
                }
                ClassMember::ClassProp(p) if !p.is_static => {
                    let (Some(n), Some(t)) = (key(&p.key), &p.type_ann) else { continue };
                    (n, self.ty(&t.type_ann), true)
                }
                _ => continue,
            };
            if !body {
                overloaded.insert(name.clone());
            } else if overloaded.contains(&name) {
                continue;
            }
            members.push((name, c));
        }
        Shape { extends, members }
    }
}

impl Visit for Walk {
    fn visit_ts_interface_decl(&mut self, i: &TsInterfaceDecl) {
        let c = self.within(i.type_params.as_deref(), |w| {
            let extends = i
                .extends
                .iter()
                .filter_map(|e| match &*e.expr {
                    Expr::Ident(id) => Some(C::Name(id.sym.to_string(), id.ctxt == w.unresolved, Vec::new())),
                    _ => None,
                })
                .collect();
            C::Shape(Arc::new(Shape { extends, members: w.members(&i.body.body) }))
        });
        self.out.names.entry(i.id.sym.to_string()).or_default().push((type_params(i.type_params.as_deref()), c));
    }

    fn visit_ts_type_alias_decl(&mut self, a: &TsTypeAliasDecl) {
        let c = self.within(a.type_params.as_deref(), |w| w.ty(&a.type_ann));
        self.out.names.entry(a.id.sym.to_string()).or_default().push((type_params(a.type_params.as_deref()), c));
    }

    fn visit_class(&mut self, c: &Class) {
        self.within(c.type_params.as_deref(), |w| {
            let shape = w.class(c);
            w.out.classes.insert(c.span.lo, C::Shape(Arc::new(shape)));
            c.visit_children_with(w);
        });
    }

    fn visit_fn_decl(&mut self, d: &FnDecl) {
        let own = self.function(&d.function);
        let name = d.ident.sym.to_string();
        if d.function.body.is_none() {
            self.overloads.entry(name).or_default().push(own);
            return;
        }
        let sigs = self.overloads.remove(&name).unwrap_or_else(|| vec![own]);
        d.function.visit_with(self);
        self.out.fns.insert(d.function.span.lo, sigs);
    }

    fn visit_function(&mut self, f: &Function) {
        let own = self.function(f);
        self.out.fns.insert(f.span.lo, vec![own]);
        self.within(f.type_params.as_deref(), |w| f.visit_children_with(w));
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        let own = self.pats(a.type_params.as_deref(), a.params.iter(), a.return_type.as_deref());
        self.out.fns.insert(a.span.lo, vec![own]);
        self.within(a.type_params.as_deref(), |w| a.visit_children_with(w));
    }

    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        if let Some(t) = &b.type_ann {
            let c = self.ty(&t.type_ann);
            self.out.binds.insert(b.id.span.lo, c);
        }
    }
}

// ---- resolved across the modules -------------------------------------------------------------------

/// Such a type, in the module that writes it.
#[derive(Clone, Debug)]
pub struct Context(usize, C);

/// A call's signature as its arguments pick it: each parameter's types, and its result's.
pub struct Called {
    pub params: Vec<Vec<Context>>,
    pub ret: Context,
}

impl Called {
    /// The result is the receiver (`onClick(…): this`).
    pub fn chains(&self) -> bool {
        matches!(self.ret.1, C::This)
    }
}

impl Resolver<'_> {
    /// `c`'s signatures and object types, through names, aliases and unions.
    fn plain(&self, m: usize, c: &C, depth: usize, out: &mut Vec<Context>) {
        if depth > 16 {
            return;
        }
        match c {
            C::Fn(_) | C::Shape(_) => out.push(Context(m, c.clone())),
            C::Any(cs) => cs.iter().for_each(|c| self.plain(m, c, depth + 1, out)),
            C::Prop(of, name) => self.member(m, of, name, depth + 1).iter().for_each(|c| self.plain(c.0, &c.1, depth + 1, out)),
            C::Param(_, c) => self.plain(m, c, depth + 1, out),
            C::Name(n, free, this) => {
                let Some(o) = self.origin(m, n, *free, 0) else { return };
                let info = &self.infos[o.0].contexts;
                if let Some(Decl::Class(pos)) = self.decl(&o) {
                    out.extend(info.classes.get(pos).map(|c| Context(o.0, c.clone())));
                }
                for (params, c) in info.names.get(&o.1).into_iter().flatten() {
                    let names: Vec<&String> = this.iter().filter(|(_, a)| a.is_none()).filter_map(|(i, _)| params.get(*i)).collect();
                    if names.is_empty() { self.plain(o.0, c, depth + 1, out) } else { self.plain(o.0, &with_this(c, &names), depth + 1, out) }
                }
            }
            C::Keyed(..) | C::Key(_) | C::Lit(_) | C::This | C::Other => {}
        }
    }

    /// The member `name` of `c`: its own, else of what it extends.
    fn member(&self, m: usize, c: &C, name: &str, depth: usize) -> Vec<Context> {
        if depth > 16 {
            return Vec::new();
        }
        let mut shapes = Vec::new();
        self.plain(m, c, depth, &mut shapes);
        let mut out = Vec::new();
        for Context(m, c) in &shapes {
            let C::Shape(s) = c else { continue };
            let own = out.len();
            out.extend(s.members.iter().filter(|(n, _)| n == name).map(|(_, c)| Context(*m, c.clone())));
            if out.len() == own {
                s.extends.iter().for_each(|e| out.extend(self.member(*m, e, name, depth + 1)));
            }
        }
        out
    }

    fn sigs(&self, of: &[Context]) -> Vec<(usize, Arc<Sig>)> {
        let mut out = Vec::new();
        of.iter().for_each(|c| self.plain(c.0, &c.1, 0, &mut out));
        out.into_iter().filter_map(|c| if let C::Fn(s) = c.1 { Some((c.0, s)) } else { None }).collect()
    }
}

/// Whether the argument (its text where it is a string's literal) may be the parameter `c`: a
/// literal type takes its own literal alone.
fn takes(c: &C, literal: Option<&str>) -> bool {
    match c {
        C::Lit(s) => literal == Some(s),
        C::Any(cs) if cs.iter().all(|c| matches!(c, C::Lit(_))) => cs.iter().any(|c| takes(c, literal)),
        _ => true,
    }
}

impl Typing {
    /// What a binding, a function (its overloads) or a class is declared, by where it starts.
    pub fn binding_context(&self, at: BytePos) -> Option<Context> {
        let (m, _) = *self.bindings.get(&at)?;
        Some(Context(m, self.infos[m].contexts.binds.get(&at)?.clone()))
    }

    pub fn function_context(&self, at: BytePos) -> Vec<Context> {
        let Some(m) = self.functions.get(&at) else { return Vec::new() };
        self.infos[*m].contexts.fns[&at].iter().map(|c| Context(*m, c.clone())).collect()
    }

    pub fn class_context(&self, pos: BytePos) -> Option<Context> {
        let (m, _) = *self.fields.get(&pos)?;
        Some(Context(m, self.infos[m].contexts.classes.get(&pos)?.clone()))
    }

    pub fn type_context(&self, t: &Ty) -> Option<Context> {
        let of = |t: &Raw| if let Raw::Ref(n, free) = t { Some(C::Name(n.clone(), *free, Vec::new())) } else { None };
        match &t.1 {
            Raw::Union(ts) => Some(Context(t.0, C::Any(ts.iter().filter_map(of).collect()))),
            r => Some(Context(t.0, of(r)?)),
        }
    }

    pub fn member_context(&self, of: &[Context], name: &str) -> Vec<Context> {
        self.with(|r| of.iter().flat_map(|c| r.member(c.0, &c.1, name, 0)).collect())
    }

    /// The call of `callee` with `literals` (an argument each: a string literal's text): the first
    /// signature that takes them. `None` for the literals: the first one.
    pub fn called(&self, callee: &[Context], literals: Option<&[Option<String>]>) -> Option<Called> {
        self.with(|r| {
            let (m, sig) = r.sigs(callee).into_iter().find(|(_, s)| {
                literals.is_none_or(|ls| (ls.len() <= s.params.len() || s.rest) && ls.iter().zip(&s.params).all(|(l, (c, _))| takes(c, l.as_deref())))
            })?;
            let literal = |k: &str| {
                let i = sig.params.iter().position(|(c, _)| matches!(c, C::Key(n) if n == k))?;
                literals?.get(i)?.clone()
            };
            let param = |c: &C| match c {
                C::Keyed(of, k) => literal(k).map_or_else(Vec::new, |name| r.member(m, of, &name, 0)),
                c => vec![Context(m, c.clone())],
            };
            Some(Called { params: sig.params.iter().map(|(c, _)| param(c)).collect(), ret: Context(m, sig.ret.clone()) })
        })
    }

    /// The parameters' types of a function written where `of` is wanted: of its one signature.
    pub fn callback(&self, of: &[Context]) -> Option<Vec<Ty>> {
        let sigs = self.with(|r| r.sigs(of));
        let [(m, sig)] = &sigs[..] else { return None };
        Some(sig.params.iter().map(|(_, t)| Ty(*m, t.clone())).collect())
    }
}
