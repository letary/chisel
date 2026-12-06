//! Getters read on `this` written out (`getters.rs`). Every program is bundled with the pass and
//! without it (`CHISEL_INLINE_OFF=getters` cannot be set per test, so "without" is `fuse` off: the
//! pass is one of the inliner's) and, where `node` is on the PATH, run each way, readable and
//! minified: the outputs must be the same. Without node the runs are skipped and the assertions
//! on the bundle's shape remain.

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

/// The program bundled with the pass (readable), once it is checked to print what it prints
/// without the pass, readable and minified.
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

/// The text of `class <name> … {` up to its closing brace at the line's start, in a readable bundle.
fn class<'a>(code: &'a str, name: &str) -> &'a str {
    let start = code.find(&format!("class {name} ")).unwrap_or_else(|| panic!("no class {name}:\n{code}"));
    let rest = &code[start..];
    &rest[..rest.find("\n}\n").map_or(rest.len(), |i| i + 2)]
}

#[test]
fn a_getter_read_on_this_is_its_expression() {
    let main = r#"
const clock = { time: 10 }
class Parts { body = { intent: 2, x: 0 } }
class Brain {
  node = new Parts()
  lastSeen = 4
  get body() { return this.node.body }
  get lostFor() { return clock.time - this.lastSeen }
  get intent() { return this.body.intent }
  get fire() { return function (this: any) { return this === undefined ? "no this" : this.lastSeen } }
  step(dt: number) {
    this.body.x += this.intent * dt
    const later = () => this.lostFor + this.body.x
    const plain = function (this: any) { return this?.lostFor }
    return [this.lostFor, later(), plain(), plain.call(this), this.fire(), (this.fire)()].join()
  }
}
const b = new Brain()
console.log(b.step(0.5), b.step(0.5), b.body.x, b.lostFor)
"#;
    let code = exact(main);
    let brain = class(&code, "Brain");
    // A read in the class's code is the getter's expression, a getter read by one written out too.
    assert!(brain.contains("this.node.body.x += this.node.body.intent * dt"), "{code}");
    assert!(brain.contains("clock.time - this.lastSeen + this.node.body.x"), "{code}");
    // `this` of a plain function is its caller's; a call passes `this` to the getter's function.
    assert!(brain.contains("this?.lostFor"), "{code}");
    assert!(brain.contains("this.fire()"), "{code}");
    // Outside the class the getter is read as written.
    assert!(code.contains("b.lostFor"), "{code}");
}

#[test]
fn a_read_that_another_member_may_answer_stays() {
    let main = r#"
class Base {
  v = 1
  get twice() { return this.v * 2 }
  get plain() { return this.v + 100 }
  get shadowed() { return "getter" }
  get big() { let s = 0; for (let i = 0; i < 3; i++) s += this.v; return s }
  read() { return [this.twice, this.plain, this.shadowed, this.big].join() }
}
class Sub extends Base {
  get twice() { return this.v * 20 }
  readSub() { return [this.twice, this.plain].join() }
}
class Field extends Base { shadowed = "field" as any }
class Counter {
  n = 0
  get next() { return ++this.n }
  get slot() { return this.n }
  set slot(v: number) { this.n = v }
  use() { this.slot++; this.slot = this.slot + 5; const first = this.next; return [first, this.next, this.slot].join() }
}
class Dyn { [("k" + 1)]() { return 0 }; get g() { return 7 }; read() { return this.g } }
const Mixed = (B: any) => class extends B { get plain() { return "mixed" } }
class Top { get plain() { return "top" }; read() { return this.plain } }
class FromMixin extends Mixed(Top) {}
console.log(new Base().read(), new Sub().read(), new Sub().readSub(), new Field().read(), new Counter().use(), new Dyn().read(), new FromMixin().read())
"#;
    let code = exact(main);
    let base = class(&code, "Base");
    // `plain` is nobody else's: written out. `twice` is overridden below, `shadowed` is a field
    // of a class below, `big` is no `return E`: read through the getter.
    assert!(base.contains("this.v + 100"), "{code}");
    assert!(base.contains("this.twice") && base.contains("this.shadowed") && base.contains("this.big"), "{code}");
    // In `Sub`, `twice` is a member of two classes of the chain: read through the getter; the
    // inherited `plain` is written out.
    let sub = class(&code, "Sub");
    assert!(sub.contains("this.twice") && sub.contains("this.v + 100"), "{code}");
    // A write is no read; a getter with an effect runs once per read, in the order written.
    let counter = class(&code, "Counter");
    assert!(counter.contains("this.slot++") && counter.contains("this.slot = this.n + 5"), "{code}");
    assert!(counter.contains("const first = ++this.n"), "{code}");
    // A computed member may be the getter's name; a mixin's class may override.
    assert!(class(&code, "Dyn").contains("return this.g"), "{code}");
    assert!(class(&code, "Top").contains("return this.plain"), "{code}");
}
