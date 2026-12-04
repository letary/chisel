//! Date chain fusion (scalar replacement of the `date()` value type), and the AST helpers the
//! chain passes share (`curve.rs`).
//!
//! A `date(...)` value (the SDK's `DateValue`) is one scalar, epoch milliseconds: a chain
//! `date(x).add(1, "day").format(p)` lowers to `formatImpl(toMs(x) + 86400000, p)`, and only an
//! escaping date materializes, as one `new DateValue(ms)`. The lowering mirrors the wrapper's method
//! bodies operation for operation, so it is bit-identical. The SDK names (the factory, the class, the
//! helpers, the methods by role) are the vocabulary's (`vocab::Date`); each role's lowering is the
//! algorithm.
//!
//! The math types (`Vec3` and the others) are no longer fused here: their methods are inlined and
//! their objects replaced by their fields by a general rule over struct classes (`inline.rs`).

use std::collections::HashSet;

use swc_core::atoms::Atom;
use swc_core::common::{BytePos, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

use crate::vocab::{self, has, DateOp};

type Key = (Atom, SyntaxContext);

fn as_method_call(call: &CallExpr) -> Option<(&Expr, String, &[ExprOrSpread])> {
    let Callee::Expr(callee) = &call.callee else { return None };
    let Expr::Member(MemberExpr { obj, prop: MemberProp::Ident(name), .. }) = &**callee else { return None };
    Some((obj, name.sym.to_string(), &call.args))
}

/// Side-effect-free and cheap to duplicate.
pub(crate) fn is_simple(e: &Expr) -> bool {
    match e {
        Expr::Lit(_) | Expr::Ident(_) | Expr::This(_) => true,
        Expr::Paren(p) => is_simple(&p.expr),
        Expr::Unary(u) if !matches!(u.op, UnaryOp::Delete) => is_simple(&u.arg),
        Expr::Member(m) => {
            (matches!(&m.prop, MemberProp::Ident(_)) && is_simple(&m.obj))
                || (matches!(&m.prop, MemberProp::Computed(c) if matches!(&*c.expr, Expr::Lit(Lit::Num(_)))) && is_simple(&m.obj))
        }
        _ => false,
    }
}

// ---- AST constructors --------------------------------------------------------------------------

pub(crate) fn num(v: f64) -> Expr {
    Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: v, raw: None }))
}

pub(crate) fn paren(e: Expr) -> Expr {
    match e {
        Expr::Bin(_) | Expr::Unary(_) | Expr::Cond(_) | Expr::Assign(_) | Expr::Seq(_) => {
            Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(e) })
        }
        other => other,
    }
}

fn bin(left: Expr, op: BinaryOp, right: Expr) -> Expr {
    Expr::Bin(BinExpr { span: DUMMY_SP, op, left: Box::new(paren(left)), right: Box::new(paren(right)) })
}

pub(crate) fn plain_ident(name: &str) -> Ident {
    Ident::new(Atom::from(name), DUMMY_SP, SyntaxContext::empty())
}

fn field(id: &Ident, name: &str) -> Expr {
    Expr::Member(MemberExpr {
        span: DUMMY_SP,
        obj: Box::new(Expr::Ident(id.clone())),
        prop: MemberProp::Ident(IdentName::new(Atom::from(name), DUMMY_SP)),
    })
}

struct VarScan {
    decls: Vec<(Key, Expr, BytePos)>,
}
impl Visit for VarScan {
    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        if let (Pat::Ident(b), Some(init)) = (&d.name, &d.init) {
            self.decls.push(((b.id.sym.clone(), b.id.ctxt), (**init).clone(), b.id.span.lo));
        }
        d.visit_children_with(self);
    }
}

// ================================================================================================
// Date chain fusion (single-scalar: epoch milliseconds).
// ================================================================================================
//
// A `date(...)` value (SDK `DateValue`) is the 1-component analog of a Vec3 chain: its one scalar is
// epoch-ms. A chain `date(x).add(1,"day").format(p)` lowers to `formatImpl(toMs(x) + 86400000, p)` —
// the wrapper and every intermediate never allocate; only an *escaping* date (one stored/returned as
// a value) materializes back into `new DateValue(ms)`, exactly like `new_vec3` for Vec3.
//
// The lowering mirrors the wrapper's method bodies operation-for-operation, so it is bit-identical:
//   • root `date(x)` → `toMs(x)`  (`date()` → `Date.now()`); a typed local `d` → `d.t`.
//   • `add`/`subtract` with a LINEAR unit (ms…week) → `m ± n*MS` (calendar month/year bail → the
//     whole chain is left as real method calls, like an unsupported Vec3 method).
//   • scalar terminals `valueOf`/`unix`/`diff`/`isBefore`/`isAfter`/`isSame` → number/bool.
//   • materializing terminals `format`/`timeAgo` → the module-private `formatImpl`/`timeAgoImpl`.
// `startOf`/`endOf` are local-timezone dependent (not closed-form ms math) and are left to the real
// method. See packages/sdk/src/runtime/datetime.ts — its `t` field, immutability, and the `*Impl`
// free functions exist for this pass.

/// Milliseconds per linear unit — must match `MS` in datetime.ts exactly (integer f64 → bit-exact).
/// `None` marks the calendar units (month/year), which are not closed-form and are left un-fused.
/// Not vocabulary: the unit strings are values the mirrored method bodies interpret, and each one's
/// factor IS the lowering (like the default `format` pattern and `diff`'s default unit below).
fn unit_ms(u: &str) -> Option<f64> {
    Some(match u {
        "ms" => 1.0,
        "second" => 1000.0,
        "minute" => 60_000.0,
        "hour" => 3_600_000.0,
        "day" => 86_400_000.0,
        "week" => 604_800_000.0,
        _ => return None,
    })
}

/// Identities the date-fuser emits references to. All share the date module's `top_level_ctxt`; the
/// linker verifies the helper bindings exist before enabling the pass.
pub struct DateCtx {
    pub date: Key,          // the `date(value?)` factory global
    pub date_value: Key,    // the `DateValue` class (for materialized escapes)
    pub to_ms: Key,         // toMs(value): number
    pub format_impl: Key,   // formatImpl(ms, pattern, locale?): string
    pub time_ago_impl: Key, // timeAgoImpl(ms, locale, nowMs): string
}

pub struct DateFuser<'a> {
    ctx: &'a DateCtx,
    names: &'a vocab::Date,
    date_vars: HashSet<Key>,
    pub fused: usize,
}

impl<'a> VisitMut for DateFuser<'a> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        // A final value (string / number / bool) — the common case.
        if let Some(s) = self.date_terminal(&*e) {
            self.fused += 1;
            *e = paren(s);
            return;
        }
        // A date-returning chain (`…add/subtract…`) used as a value → rebuild one wrapper.
        if is_date_returning_call(&*e, &self.names.methods) {
            if let Some(ms) = self.fuse_date(&*e) {
                self.fused += 1;
                *e = new_date_value(ms, &self.ctx.date_value);
                return;
            }
        }
        e.visit_mut_children_with(self);
    }
}

impl<'a> DateFuser<'a> {
    /// Fuse an expression that evaluates to a `DateValue` into its epoch-ms scalar. `None` if the
    /// expression isn't a recognized date root/chain, or a chain hits a non-fusable method.
    fn fuse_date(&self, e: &Expr) -> Option<Expr> {
        match e {
            Expr::Paren(p) => self.fuse_date(&p.expr),
            Expr::Ident(id) if self.date_vars.contains(&(id.sym.clone(), id.ctxt)) => Some(field(id, &self.names.field)),
            Expr::Call(call) => {
                if let Callee::Expr(callee) = &call.callee {
                    if let Expr::Ident(id) = &**callee {
                        if (id.sym.clone(), id.ctxt) == self.ctx.date {
                            return self.date_root(&call.args);
                        }
                    }
                }
                let (obj, method, args) = as_method_call(call)?;
                let m = self.fuse_date(obj)?;
                self.apply_date_method(m, &method, args)
            }
            _ => None,
        }
    }

    /// `date(x)` → `toMs(x)` (fusing `x` if it is itself a date); `date()` → `Date.now()`.
    fn date_root(&self, args: &[ExprOrSpread]) -> Option<Expr> {
        match args.first() {
            None => Some(global_call("Date", "now", vec![])),
            Some(a) if a.spread.is_none() => Some(self.to_ms_of((*a.expr).clone())),
            _ => None,
        }
    }

    /// Normalize any `DateInput` expression to epoch-ms: fuse it if it's a date, else wrap `toMs`.
    fn to_ms_of(&self, e: Expr) -> Expr {
        match self.fuse_date(&e) {
            Some(ms) => ms,
            None => call_key(&self.ctx.to_ms, vec![e]),
        }
    }

    /// Date-returning methods. Only linear-unit `add`/`subtract` fuse to scalar math.
    fn apply_date_method(&self, m: Expr, method: &str, args: &[ExprOrSpread]) -> Option<Expr> {
        match self.names.methods.op(method)? {
            role @ (DateOp::Add | DateOp::Subtract) => {
                let n = nth(args, 0)?;
                let ms = unit_ms(&str_lit_of(&nth(args, 1)?)?)?;
                let term = bin(n, BinaryOp::Mul, num(ms));
                let op = if role == DateOp::Add { BinaryOp::Add } else { BinaryOp::Sub };
                Some(bin(m, op, term))
            }
            _ => None,
        }
    }

    /// A method call on a date whose result is a final non-date value (string / number / bool).
    fn date_terminal(&self, e: &Expr) -> Option<Expr> {
        let Expr::Call(call) = e else { return None };
        let (obj, method, args) = as_method_call(call)?;
        let m = self.fuse_date(obj)?;
        match self.names.methods.op(&method)? {
            DateOp::Format => {
                let pattern = nth(args, 0).unwrap_or_else(|| str_lit("D MMMM YYYY"));
                let mut a = vec![m, pattern];
                if let Some(loc) = nth(args, 1) {
                    a.push(loc);
                }
                Some(call_key(&self.ctx.format_impl, a))
            }
            DateOp::TimeAgo => {
                let loc = nth(args, 0).unwrap_or_else(void0);
                let now = match nth(args, 1) {
                    Some(nw) => self.to_ms_of(nw),
                    None => global_call("Date", "now", vec![]),
                };
                Some(call_key(&self.ctx.time_ago_impl, vec![m, loc, now]))
            }
            DateOp::ValueOf => Some(m),
            DateOp::Unix => Some(global_call("Math", "floor", vec![bin(m, BinaryOp::Div, num(1000.0))])),
            DateOp::Diff => {
                let other = self.to_ms_of(nth(args, 0)?);
                let unit = match nth(args, 1) {
                    Some(u) => str_lit_of(&u)?,
                    None => "ms".to_string(),
                };
                let per = unit_ms(&unit)?;
                Some(global_call("Math", "trunc", vec![bin(bin(m, BinaryOp::Sub, other), BinaryOp::Div, num(per))]))
            }
            DateOp::IsBefore => Some(bin(m, BinaryOp::Lt, self.to_ms_of(nth(args, 0)?))),
            DateOp::IsAfter => Some(bin(m, BinaryOp::Gt, self.to_ms_of(nth(args, 0)?))),
            DateOp::IsSame => Some(bin(m, BinaryOp::EqEqEq, self.to_ms_of(nth(args, 0)?))),
            DateOp::Add | DateOp::Subtract => None,
        }
    }
}

/// A call of the date methods that fuse to a date (`add` / `subtract`), on any receiver.
fn is_date_returning_call(e: &Expr, methods: &vocab::DateMethods) -> bool {
    if let Expr::Call(call) = e {
        if let Callee::Expr(callee) = &call.callee {
            if let Expr::Member(MemberExpr { prop: MemberProp::Ident(name), .. }) = &**callee {
                return matches!(methods.op(&name.sym), Some(DateOp::Add | DateOp::Subtract));
            }
        }
    }
    false
}

// ---- Date value type inference for local variables (mirrors the Vec3 fixpoint) -----------------

/// `names.returning` are the methods that return a date — broader than the fusable set: `startOf` /
/// `endOf` produce a date we can decompose via its field even though we can't lower them.
fn is_date_typed(e: &Expr, date: &Key, names: &vocab::Date, vars: &HashSet<Key>) -> bool {
    match e {
        Expr::Paren(p) => is_date_typed(&p.expr, date, names, vars),
        Expr::Ident(id) => vars.contains(&(id.sym.clone(), id.ctxt)),
        Expr::Call(call) => {
            if let Callee::Expr(callee) = &call.callee {
                match &**callee {
                    Expr::Ident(id) => (id.sym.clone(), id.ctxt) == *date,
                    Expr::Member(MemberExpr { obj, prop: MemberProp::Ident(name), .. }) => {
                        has(&names.returning, &name.sym) && is_date_typed(obj, date, names, vars)
                    }
                    _ => false,
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

fn collect_date_vars(module: &Module, date: &Key, names: &vocab::Date) -> HashSet<Key> {
    let mut scan = VarScan { decls: Vec::new() };
    module.visit_with(&mut scan);
    let mut vars = HashSet::new();
    loop {
        let mut changed = false;
        for (k, init, _) in &scan.decls {
            if !vars.contains(k) && is_date_typed(init, date, names, &vars) {
                vars.insert(k.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    vars
}

/// Run date fusion over a module (`names`: the date vocabulary). Returns the number of chains fused.
pub fn fuse_dates_module(module: &mut Module, ctx: &DateCtx, names: &vocab::Date) -> usize {
    let date_vars = collect_date_vars(module, &ctx.date, names);
    let mut f = DateFuser { ctx, names, date_vars, fused: 0 };
    module.visit_mut_with(&mut f);
    f.fused
}

// ---- extra AST constructors for date lowering --------------------------------------------------

pub(crate) fn nth(args: &[ExprOrSpread], i: usize) -> Option<Expr> {
    args.get(i).filter(|a| a.spread.is_none()).map(|a| (*a.expr).clone())
}

pub(crate) fn str_lit_of(e: &Expr) -> Option<String> {
    match e {
        Expr::Lit(Lit::Str(s)) => s.value.as_str().map(|x| x.to_string()),
        Expr::Paren(p) => str_lit_of(&p.expr),
        _ => None,
    }
}

pub(crate) fn str_lit(s: &str) -> Expr {
    Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: Atom::from(s).into(), raw: None }))
}

fn void0() -> Expr {
    Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Void, arg: Box::new(num(0.0)) })
}

/// A call to a top-level binding by its `(name, ctxt)` identity (survives DCE + minify consistently).
fn call_key(key: &Key, args: Vec<Expr>) -> Expr {
    let callee = Expr::Ident(Ident::new(key.0.clone(), DUMMY_SP, key.1));
    Expr::Call(CallExpr {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        callee: Callee::Expr(Box::new(callee)),
        args: args.into_iter().map(|e| ExprOrSpread { spread: None, expr: Box::new(e) }).collect(),
        type_args: None,
    })
}

/// A call to a host global's method, e.g. `Date.now()` / `Math.trunc(x)`.
fn global_call(obj: &str, method: &str, args: Vec<Expr>) -> Expr {
    let callee = Expr::Member(MemberExpr {
        span: DUMMY_SP,
        obj: Box::new(Expr::Ident(plain_ident(obj))),
        prop: MemberProp::Ident(IdentName::new(Atom::from(method), DUMMY_SP)),
    });
    Expr::Call(CallExpr {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        callee: Callee::Expr(Box::new(callee)),
        args: args.into_iter().map(|e| ExprOrSpread { spread: None, expr: Box::new(e) }).collect(),
        type_args: None,
    })
}

fn new_date_value(ms: Expr, key: &Key) -> Expr {
    Expr::New(NewExpr {
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        callee: Box::new(Expr::Ident(Ident::new(key.0.clone(), DUMMY_SP, key.1))),
        args: Some(vec![ExprOrSpread { spread: None, expr: Box::new(ms) }]),
        type_args: None,
    })
}
