//! Code made from text at run time is rejected: `eval(…)`, `new Function(…)`, `Function(…)`.
//!
//! A host on the tsundere engine runs what a compiler made ahead and has no compiler for a string
//! handed to it at run time, so such a call would throw there while it works on the other engines:
//! a bundle that behaves differently per host. It is an error of the build instead, with the place.
//!
//! Runs on what ships (the linked body, after tree-shaking, before `hygiene` renames anything), so
//! a call in a function nothing reaches (a dependency's unused branch) is no error. Only a call
//! whose callee is the free global is one: a local binding named `Function`, a method `x.eval()`,
//! and the name used as a value (`typeof eval`, `x instanceof Function`) are ordinary code. The
//! roundabout spellings (`globalThis.eval`, `(0, eval)(…)`, `f.constructor("…")`) are not looked
//! for; they fail at run time with the engine's own message.

use std::collections::HashSet;

use swc_core::common::sync::Lrc;
use swc_core::common::{SourceMap, Span, SyntaxContext};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitWith};

/// Reject the linked `body` when it makes code from text. `unresolved` holds every module's
/// context of free identifiers. All the places are reported, one per line.
pub fn check(cm: &Lrc<SourceMap>, body: &[ModuleItem], unresolved: &HashSet<SyntaxContext>) -> anyhow::Result<()> {
    let mut v = Finder { unresolved, found: Vec::new() };
    for item in body {
        item.visit_with(&mut v);
    }
    if v.found.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = v
        .found
        .iter()
        .map(|(span, what)| {
            let pos = match cm.try_lookup_char_pos(span.lo) {
                Ok(l) if !span.is_dummy() => format!("{}:{}:{}", l.file.name, l.line, l.col_display + 1),
                _ => "<generated>".to_string(),
            };
            format!(
                "{pos}: {what} is not supported — the app's code is compiled ahead, and no code is made from text at run time. \
                 Write the code as a function, or select one from a table of functions by the string."
            )
        })
        .collect();
    anyhow::bail!("{}", lines.join("\n"))
}

struct Finder<'a> {
    unresolved: &'a HashSet<SyntaxContext>,
    found: Vec<(Span, &'static str)>,
}

impl Finder<'_> {
    /// `e` (parentheses aside) is the free global `name`.
    fn is_global(&self, e: &Expr, name: &str) -> bool {
        match e {
            Expr::Paren(p) => self.is_global(&p.expr, name),
            Expr::Ident(id) => id.sym == *name && self.unresolved.contains(&id.ctxt),
            _ => false,
        }
    }
}

impl Visit for Finder<'_> {
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(callee) = &c.callee {
            if self.is_global(callee, "eval") {
                self.found.push((c.span, "eval()"));
            } else if self.is_global(callee, "Function") {
                self.found.push((c.span, "Function()"));
            }
        }
        c.visit_children_with(self);
    }

    fn visit_new_expr(&mut self, n: &NewExpr) {
        if self.is_global(&n.callee, "Function") {
            self.found.push((n.span, "new Function()"));
        }
        n.visit_children_with(self);
    }
}
