//! The parameters of a function written where a declared type says what it is called with
//! (`Rules::contexts`): an argument (`scene.on("tap", (ev) => …)`), a method of an object literal
//! argument (`ev.track({ onMove(pos) {} })`), an annotated binding's value, a value assigned to a
//! declared field. TypeScript types such a parameter by the callee's signature; so does this
//! (`structs/context.rs`).
//!
//! Read before the inliner, which puts a callee's body in a call's place (`infer::contexts`), and
//! for the table alone: the hint is guarded, so a signature picked wrong costs time, not a
//! result. What chisel's inliner trusts (`receivers`) does not read it.

use super::*;
use crate::structs::Context;

/// How many expressions one receiver is followed through (a binding may be written from itself).
const FUEL: u32 = 400;

/// A function (or an object literal with one) the walk met, and where its type is to be found.
pub(super) enum Site {
    /// The arguments of a call (`new`: of a constructor), with the string literals among them.
    Call { callee: X, new: bool, args: Vec<X>, literals: Vec<Option<String>> },
    /// What is stored into the binding declared here.
    Binding(BytePos, X),
    /// What is stored into the place.
    Place(X, X),
}

fn has_fn(x: &X) -> bool {
    match x {
        X::Fn(_) => true,
        X::Obj(props) => props.iter().any(|(_, x)| has_fn(x)),
        X::Join(a, b) => has_fn(a) || has_fn(b),
        _ => false,
    }
}

impl Inference<'_> {
    pub(super) fn call_site(&mut self, callee: &Expr, args: &[ExprOrSpread], new: bool) {
        if !self.reads_contexts {
            return;
        }
        let xs: Vec<X> = args.iter().take_while(|a| a.spread.is_none()).map(|a| self.x(&a.expr)).collect();
        if !xs.iter().any(has_fn) {
            return;
        }
        let literals = args
            .iter()
            .map(|a| match &*a.expr {
                Expr::Lit(Lit::Str(s)) => s.value.as_str().map(str::to_string),
                _ => None,
            })
            .collect();
        let callee = self.x(callee);
        self.sites.push(Site::Call { callee, new, args: xs, literals });
    }

    pub(super) fn stored(&mut self, site: impl FnOnce(X) -> Site, value: &Expr) {
        if self.reads_contexts {
            let x = self.x(value);
            if has_fn(&x) {
                self.sites.push(site(x));
            }
        }
    }

    /// Types the parameters of every site whose type is known. A parameter's
    /// type may be what the next site's receiver needs: until nothing is added. `solved`: the
    /// fixpoint's types may name a receiver too.
    pub(super) fn contexts(&mut self, solved: bool) {
        loop {
            let before = self.sites.len();
            let sites = std::mem::take(&mut self.sites);
            for site in sites {
                if !self.site(&site, solved) {
                    self.sites.push(site);
                }
            }
            if self.sites.len() == before {
                return;
            }
        }
    }

    /// Whether the site's type was found (it is done with).
    fn site(&mut self, site: &Site, solved: bool) -> bool {
        match site {
            Site::Call { callee, new, args, literals } => {
                let of = if *new {
                    let Some(of) = self.class_named(callee).and_then(|pos| self.typing.class_context(pos)) else { return false };
                    self.typing.member_context(&[of], "new")
                } else {
                    self.context(callee, solved, &mut FUEL.clone())
                };
                let Some(called) = self.typing.called(&of, Some(literals)) else { return false };
                for (x, want) in args.iter().zip(&called.params) {
                    self.wanted(x, want);
                }
                true
            }
            Site::Binding(at, x) => {
                let Some(c) = self.typing.binding_context(*at) else { return false };
                self.wanted(x, &[c]);
                true
            }
            Site::Place(to, x) => {
                let of = self.context(to, solved, &mut FUEL.clone());
                self.wanted(x, &of);
                !of.is_empty()
            }
        }
    }

    /// `x` is written where `want` is declared: its functions' parameters are that type's.
    fn wanted(&mut self, x: &X, want: &[Context]) {
        match x {
            X::Fn(addr) => {
                let Some(types) = self.typing.callback(want) else { return };
                for (k, b) in self.fn_params.get(addr).cloned().unwrap_or_default() {
                    let Some(t) = types.get(k) else { continue };
                    let id = self.intern(t.clone());
                    if self.decl_t(id) == T::Unknown {
                        continue;
                    }
                    let bind = &mut self.binds[b as usize];
                    if let Some(s) = bind.srcs.iter_mut().find(|s| matches!(s, Src::Unknown)) {
                        *s = Src::Declared(id);
                        bind.made = Made::Context;
                    }
                }
            }
            X::Obj(props) => {
                for (name, x) in props.iter().filter(|(_, x)| has_fn(x)) {
                    let want = self.typing.member_context(want, name);
                    self.wanted(x, &want);
                }
            }
            X::Join(a, b) => {
                self.wanted(a, want);
                self.wanted(b, want);
            }
            _ => {}
        }
    }

    /// The declared type `x` is read off, for its members and its signatures.
    fn context(&mut self, x: &X, solved: bool, fuel: &mut u32) -> Vec<Context> {
        if *fuel == 0 {
            return Vec::new();
        }
        *fuel -= 1;
        let class = |s: &Self, pos: BytePos| s.typing.class_context(pos).into_iter().collect::<Vec<_>>();
        let of = match x {
            X::Ident(id) if self.unresolved.contains(&id.1) || self.assigned.contains(id) && !self.bind_of.contains_key(id) => Vec::new(),
            X::Ident(id) => {
                if let Some(f) = self.fn_of.get(id) {
                    self.typing.function_context(self.fns[*f as usize].at)
                } else if let Some(b) = self.bind_of.get(id).copied() {
                    let bind = &self.binds[b as usize];
                    let mut srcs = bind.srcs.iter().filter(|s| !matches!(s, Src::Of(X::Nil)));
                    match (self.typing.binding_context(bind.at), srcs.next().cloned(), srcs.next()) {
                        (Some(c), ..) => vec![c],
                        (None, Some(Src::Of(x)), None) => self.context(&x, solved, fuel),
                        (None, Some(Src::Declared(d)), None) => self.typing.type_context(&self.decls[d as usize]).into_iter().collect(),
                        _ => Vec::new(),
                    }
                } else {
                    Vec::new()
                }
            }
            X::This(This::Inst(k)) => class(self, self.classes[*k as usize].pos),
            X::Fn(addr) => match self.fn_by_addr.get(addr) {
                Some(f) => self.typing.function_context(self.fns[*f as usize].at),
                None => Vec::new(),
            },
            X::New(c) => self.class_named(c).map_or_else(Vec::new, |pos| class(self, pos)),
            X::Member(o, name) => {
                let on = self.context(o, solved, fuel);
                let found = self.typing.member_context(&on, name);
                match &**o {
                    // A field of the class nobody annotated: its initialiser.
                    X::This(This::Inst(k)) if found.is_empty() => {
                        let init = self.chain(*k).into_iter().find_map(|c| self.classes[c as usize].fields.get(name).cloned().flatten());
                        init.map_or_else(Vec::new, |x| self.context(&x, solved, fuel))
                    }
                    _ => found,
                }
            }
            X::Call(callee, _) => {
                let of = self.context(callee, solved, fuel);
                match (self.typing.called(&of, None), &**callee) {
                    (Some(c), X::Member(o, _)) if c.chains() => self.context(o, solved, fuel),
                    (Some(c), _) if !c.chains() => vec![c.ret],
                    _ => Vec::new(),
                }
            }
            X::Join(a, b) => {
                let a = self.context(a, solved, fuel);
                if a.is_empty() { self.context(b, solved, fuel) } else { a }
            }
            _ => Vec::new(),
        };
        if !of.is_empty() || !solved {
            return of;
        }
        match self.ty(x) {
            T::Inst(c) => class(self, c),
            T::Decl(d) => self.typing.type_context(&self.decls[d as usize]).into_iter().collect(),
            _ => of,
        }
    }

    fn class_named(&self, x: &X) -> Option<BytePos> {
        match x {
            X::Ident(id) if !self.assigned.contains(id) => Some(self.classes[*self.class_of.get(id)? as usize].pos),
            X::Class(pos) => Some(*pos),
            _ => None,
        }
    }
}
