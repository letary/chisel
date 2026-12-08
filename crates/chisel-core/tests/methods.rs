//! Methods called on `this` in an ordinary class, written out (`inline.rs`, `this_methods`). Every
//! program is bundled with the inliner and without it (`fuse` off) and, where `node` is on the
//! PATH, run each way, readable and minified: the outputs must be the same. Without node the runs
//! are skipped and the assertions on the bundle's shape remain.

use std::collections::HashMap;

use chisel_core::{Format, Input};
use common::{bundle, node};

use crate::common;

fn build(main: &str, fuse: bool, minify: bool) -> String {
    let files: HashMap<String, String> = [("/main.ts", main)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let out = bundle(Input { files, entry: "/main.ts".into(), format: Format::Esm, minify, fuse, ..Default::default() });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    out.code
}

fn exact(main: &str) -> String {
    let plain = build(main, false, false);
    let with = build(main, true, false);
    let with_min = build(main, true, true);
    match node(&plain) {
        Some(want) => {
            assert_eq!(node(&with).unwrap(), want, "readable:\n{with}");
            assert_eq!(node(&with_min).unwrap(), want, "minified:\n{with_min}");
        }
        None => eprintln!("node is not on the PATH: the runs are skipped"),
    }
    with
}

/// The text of the function or method `name(` up to the next line that closes it at `indent`.
fn body<'a>(code: &'a str, head: &str) -> &'a str {
    let start = code.find(head).unwrap_or_else(|| panic!("no `{head}`:\n{code}"));
    let rest = &code[start..];
    &rest[..rest.find("\n  }\n").map_or(rest.len(), |i| i + 4)]
}

#[test]
fn a_small_method_called_on_this_is_its_body() {
    let main = r#"
let calls = 0
const next = () => ++calls
class Wheel {
  grip = 0.5
  slip = 0
  load(k: number) { return this.grip * k + this.slip }
  clampSlip(v: number, hi: number) { return v < 0 ? 0 : v > hi ? hi : v }
  bump() { this.slip += 1 }
  step(dt: number) {
    this.bump()
    const a = this.load(dt * 2)
    const b = this.clampSlip(a - 1, this.load(next()))
    const later = () => this.load(3)
    return [a, b, later(), this.load(next()) + this.load(next())].join()
  }
}
const w = new Wheel()
console.log(w.step(0.5), w.step(2), calls)
"#;
    let code = exact(main);
    let step = body(&code, "step(dt)");
    assert!(!step.contains("this.load("), "{code}");
    assert!(!step.contains("this.clampSlip("), "{code}");
    assert!(!step.contains("this.bump("), "{code}");
    assert!(step.contains("this.slip += 1"), "{code}");
}

#[test]
fn a_method_of_a_class_above_is_reached_from_below() {
    let main = r#"
class Base {
  k = 2
  twice(v: number) { return v * this.k }
}
class Mid extends Base { m = 1 }
class Leaf extends Mid {
  run(v: number) { return this.twice(v) + this.m }
}
console.log(new Leaf().run(4))
"#;
    let code = exact(main);
    assert!(!body(&code, "run(v)").contains("this.twice("), "{code}");
}

#[test]
fn what_another_member_may_answer_stays_a_call() {
    // An override below, a field of the name, a write of the name on anything, a class the pass
    // does not read that extends the class, an assigned class binding, a computed member, a
    // chain that ends out of view.
    let main = r#"
class A { f(v: number) { return v + 1 } run(v: number) { return this.f(v) } }
class A2 extends A { f(v: number) { return v + 100 } }

class B { f(v: number) { return v + 2 } run(v: number) { return this.f(v) } }
class B2 extends B { f = (v: number) => v + 200 }

class C { f(v: number) { return v + 3 } run(v: number) { return this.f(v) } }
const c = new C() as any
const c2 = new C() as any
c2.f = (v: number) => v + 300

class D { g(v: number) { return v + 4 } run(v: number) { return this.g(v) } }
const D2 = class extends D { g(v: number) { return v + 400 } }

let E = class E0 { h(v: number) { return v + 5 } run(v: number) { return this.h(v) } }
class F { i(v: number) { return v + 6 } run(v: number) { return this.i(v) } }
const mix = (K: any) => class extends K { i(v: number) { return v + 600 } }
const F2 = mix(F)

const name = "j"
class G { j(v: number) { return v + 7 } [name](v: number) { return v + 700 } run(v: number) { return this.j(v) } }

class H extends Array<number> { k(v: number) { return v + 8 } run(v: number) { return this.k(v) } }

class I { l(v: number) { return v + 9 } run(v: number) { return this.l(v) } }
I.prototype["l"] = function (v: number) { return v + 900 }

console.log(new A().run(1), new A2().run(1), new B().run(1), new B2().run(1), c.run(1), c2.run(1))
console.log(new D().run(1), new D2().run(1), new E().run(1), new F().run(1), new F2().run(1))
console.log(new G().run(1), new H().run(1), new I().run(1))
"#;
    let code = exact(main);
    for call in ["this.f(v)", "this.g(v)", "this.i(v)", "this.j(v)", "this.k(v)", "this.l(v)"] {
        assert!(code.contains(call), "{call} must stay a call:\n{code}");
    }
}

#[test]
fn a_method_that_is_no_expression_or_runs_alone_stays_a_call() {
    // A loop in the method and `super` stay calls; a method that calls itself is written out
    // once, its own call inside staying one; a call in a field's value (no statement list of
    // the caller's) stays.
    let main = r#"
class Base { v = 1; plus(n: number) { return this.v + n } }
class Sum extends Base {
  total(n: number) { let s = 0; for (let i = 0; i < n; i++) s += i; return s }
  up(n: number) { return super.plus(n) + 1 }
  fact(n: number): number { return n <= 1 ? 1 : n * this.fact(n - 1) }
  small(n: number) { return n * 2 }
  first = this.small(4)
  run(n: number) { return [this.total(n), this.up(n), this.fact(n), this.small(n), this.first].join() }
}
console.log(new Sum().run(5))
"#;
    let code = exact(main);
    let run = body(&code, "run(n)");
    assert!(run.contains("this.total(n)") && run.contains("this.up(n)") && run.contains("this.fact("), "{code}");
    assert!(code.contains("first = this.small(4)"), "{code}");
    assert!(!run.contains("this.small(n)"), "{code}");
}
