//! The member sites' targets (`chisel_core::infer`'s, `Types::targets`): the function a call
//! `x.m(...)` or a read `x.p` most likely reaches, which the engine inlines behind a guard
//! (`TypeTable::targets`). A target is a hint: a receiver of another class, a subclass's override,
//! a declaration that lies, all miss the guard and run the call or the read as written. Every
//! program is bundled once, its tree compiled with the targets and without them; each runs on node
//! (skipped when node is not on the PATH) and, with `TSUN_DEV` (the engine's `tsun-dev` binary),
//! as text and as both files: the outputs are the same. The guards are counted in the files
//! (`chisel_tsundere::inlined`), which proves the targets' places are those of the tree the engine
//! compiles: a guard is there only where the engine took an entry.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::types::{Target, TargetKind, TargetSource, Types};
use chisel_core::{Hooks, Input, Tree};
use tsundere_vm::bundler as engine;

/// A bundle of `main` (minified, as a build ships it): its text, its file with the targets and
/// without them, and the table chisel made.
struct Built {
    code: String,
    on: Vec<u8>,
    off: Vec<u8>,
    types: Types,
    /// The targets, each by the member's name at its site, in the order of their places.
    targets: Vec<(String, Target)>,
}

fn build(main: &str) -> Built {
    let files: HashMap<String, String> = [("/main.ts".to_string(), main.to_string())].into_iter().collect();
    let input = Input { files, entry: "/main.ts".into(), minify: true, ..Default::default() };
    let mut made = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let mut table = chisel_tsundere::table(tree.types);
                let options = engine::Options::default();
                let on = engine::bytecode_tree(tree.module, tree.cm, tree.names, &table, &options).unwrap().0;
                table.targets.clear();
                let off = engine::bytecode_tree(tree.module, tree.cm, tree.names, &table, &options).unwrap().0;
                // Each target by the name its place starts (in the module as parsed).
                let mut targets: Vec<(u32, String, Target)> = tree
                    .types
                    .targets
                    .iter()
                    .map(|(at, t)| {
                        let l = tree.cm.lookup_byte_offset(*at);
                        let name = l.sf.src[l.pos.0 as usize..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                        (at.0, name, *t)
                    })
                    .collect();
                targets.sort_by_key(|(at, _, _)| *at);
                made = Some((on, off, tree.types.clone(), targets.into_iter().map(|(_, n, t)| (n, t)).collect()));
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let (on, off, types, targets) = made.expect("the back end saw the tree");
    tsundere_vm::file::verify(&on).unwrap();
    tsundere_vm::file::verify(&off).unwrap();
    Built { code: out.code, on, off, types, targets }
}

static N: AtomicUsize = AtomicUsize::new(0);

fn temp(ext: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("chisel-targets-{}-{}.{ext}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, bytes).unwrap();
    path
}

fn run(cmd: &mut Command, what: &str) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{what} failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

/// `main` bundled: every run prints `want`, and the file without the targets has no guard.
fn same(main: &str, want: &str) -> Built {
    let b = build(main);
    let js = temp("mjs", b.code.as_bytes());
    if let Ok(o) = Command::new("node").arg(&js).output() {
        assert!(o.status.success(), "node failed: {}\n{}", String::from_utf8_lossy(&o.stderr), b.code);
        assert_eq!(String::from_utf8(o.stdout).unwrap().replace("\r\n", "\n"), want, "node:\n{}", b.code);
    }
    if let Ok(tsun) = std::env::var("TSUN_DEV") {
        assert_eq!(run(Command::new(&tsun).arg("run").arg(&js), "the text"), want, "the text:\n{}", b.code);
        for (file, how) in [(&b.on, "with the targets"), (&b.off, "without the targets")] {
            let tsb = temp("tsb", file);
            assert_eq!(run(Command::new(&tsun).arg("run").arg(&tsb), how), want, "the bytecode {how}:\n{}", b.code);
            let _ = std::fs::remove_file(tsb);
        }
    }
    let _ = std::fs::remove_file(js);
    let off = chisel_tsundere::inlined(&b.off).unwrap();
    assert_eq!((off.methods, off.getters), (0, 0), "no target, no guard");
    b
}

/// The guards of the file with the targets, by callee (its real name).
fn guards(b: &Built) -> HashMap<String, usize> {
    chisel_tsundere::inlined(&b.on).unwrap().by_callee
}

/// The targets of the sites of the member `name`.
fn named<'a>(ts: &'a [(String, Target)], name: &str) -> Vec<&'a Target> {
    ts.iter().filter(|(n, _)| n == name).map(|(_, t)| t).collect()
}

/// A method called and a getter read on a parameter declared with a class, and a class's static
/// method: each site names its member's function, and the engine inlines it there.
#[test]
fn a_declared_class_names_its_methods_and_getters() {
    let main = "class Counter {
  n = 0
  constructor(n: number) { this.n = n }
  add(k: number): number { return this.n + k }
  get twice(): number { return this.n * 2 }
  static sq(x: number): number { return x * x }
}
function use(c: Counter, k: number): number { return c.add(k) + c.twice + Counter.sq(k) }
let s = 0
for (let i = 0; i < 5; i++) s += use(new Counter(i), i)
console.log(s)
";
    let b = same(main, "70\n");
    let ts = &b.targets;
    let [add] = named(ts, "add")[..] else { panic!("{ts:?}") };
    let [twice] = named(ts, "twice")[..] else { panic!("{ts:?}") };
    let [sq] = named(ts, "sq")[..] else { panic!("{ts:?}") };
    assert_eq!((add.kind, add.source, add.overridden), (TargetKind::Method, TargetSource::Class, false));
    assert_eq!((twice.kind, twice.source), (TargetKind::Getter, TargetSource::Class));
    assert_eq!((sq.kind, sq.source), (TargetKind::Method, TargetSource::Class));
    let g = guards(&b);
    assert_eq!((g.get("Counter.add"), g.get("get Counter.twice"), g.get("Counter.sq")), (Some(&1), Some(&1), Some(&1)), "{g:?}\n{}", b.code);
}

/// A subclass's instance where the base class is declared: the site names the base's member (an
/// override below makes it polymorphic) and the subclass's instance misses the guard.
#[test]
fn a_subclass_instance_misses_the_guard() {
    let main = "class Shape {
  area(): number { return 1 }
  get kind(): string { return \"shape\" }
}
class Square extends Shape {
  s = 2
  area(): number { return this.s * this.s }
  get kind(): string { return \"square\" }
}
function report(x: Shape): string { return x.kind + \":\" + x.area() }
console.log(report(new Shape()), report(new Square()), report(new Square()))
";
    let b = same(main, "shape:1 square:4 square:4\n");
    let ts = &b.targets;
    let (area, kind) = (named(ts, "area"), named(ts, "kind"));
    assert!(!area.is_empty() && area.iter().all(|t| t.overridden) && !kind.is_empty() && kind.iter().all(|t| t.overridden), "{ts:?}");
    let g = guards(&b);
    assert_eq!((g.get("Shape.area"), g.get("get Shape.kind")), (Some(&1), Some(&1)), "{g:?}");
}

/// A declaration that lies (`as unknown as C` over another class's instance with members of the
/// same names): the guard misses, the program computes what its text computes.
#[test]
fn a_wrong_declaration_computes_what_the_text_does() {
    let main = "class C {
  v = 1
  val(): number { return this.v + 1 }
  get size(): number { return 10 }
}
class D {
  val(): number { return 100 }
  get size(): number { return 200 }
}
function f(c: C): number { return c.val() + c.size }
const d = new D() as unknown as C
console.log(f(new C()), f(d), f(new C()))
";
    let b = same(main, "12 300 12\n");
    let g = guards(&b);
    assert_eq!((g.get("C.val"), g.get("get C.size")), (Some(&1), Some(&1)), "{g:?}");
}

/// `this.m()` and `this.p` in a class's own code name the class's members.
#[test]
fn this_in_a_class_names_its_own_members() {
    let main = "class Acc {
  total = 0
  step(k: number): number { return k * 2 }
  get half(): number { return this.total / 2 }
  run(n: number): number {
    for (let i = 0; i < n; i++) this.total += this.step(i)
    return this.half
  }
}
console.log(new Acc().run(5))
";
    let b = same(main, "10\n");
    assert_eq!(named(&b.targets, "step").len(), 1, "{:?}", b.targets);
    let g = guards(&b);
    // In `run`, and in `run`'s body where the module's call of it is inlined in turn.
    assert_eq!((g.get("Acc.step"), g.get("get Acc.half")), (Some(&2), Some(&2)), "{g:?}\n{}", b.code);
}

/// A receiver nobody typed: a name exactly one class has a member of is named by that name (the
/// weaker source), and an object that holds functions under those names (written by computed keys,
/// which the pass does not see) misses the guard.
#[test]
fn a_unique_name_names_an_untyped_receiver() {
    let main = "class Gauge {
  level = 3
  reading(): number { return this.level * 10 }
  get label(): string { return \"g\" + this.level }
}
function show(t: any): string { return t.reading() + t.label }
const o: any = {}
o[\"reading\"] = () => 5
o[\"label\"] = \"o\"
console.log(show(new Gauge()), show(o), show(new Gauge()))
";
    let b = same(main, "30g3 5o 30g3\n");
    let ts = &b.targets;
    let [reading] = named(ts, "reading")[..] else { panic!("{ts:?}") };
    let [label] = named(ts, "label")[..] else { panic!("{ts:?}") };
    assert_eq!((reading.source, reading.kind), (TargetSource::Name, TargetKind::Method));
    assert_eq!((label.source, label.kind), (TargetSource::Name, TargetKind::Getter));
    let g = guards(&b);
    assert_eq!((g.get("Gauge.reading"), g.get("get Gauge.label")), (Some(&1), Some(&1)), "{g:?}");
}

/// A name another class or an object literal also has is no unique name: a receiver nobody typed
/// gets no target.
#[test]
fn a_shared_name_names_nothing() {
    let main = "class A { ping(): number { return 1 } }
class B { ping(): number { return 2 } }
const lit = { pong(): number { return 3 } }
class E { pong(): number { return 4 } }
function call(x: any): number { return x.ping() + x.pong() }
console.log(call({ ping: () => 0, pong: () => 0 }), new A().ping() + new B().ping() + lit.pong() + new E().pong())
";
    let b = same(main, "0 10\n");
    assert!(b.targets.iter().all(|(_, t)| t.source == TargetSource::Class), "{:?}", b.targets);
    assert!(b.types.member_sites.values().any(|(call, w)| *call && *w == Some("the receiver unknown")), "{:?}", b.types.member_sites);
}

/// A callee the engine compiles to more instructions than it inlines is named (chisel filters only
/// what it can tell cheaply) and gets no guard: the call stays a call.
#[test]
fn a_large_callee_gets_no_guard() {
    let main = "class Big {
  a = 1
  b = 2
  work(k: number): number {
    let s = this.a * k + this.b
    s = s * k - this.a
    s = s * s + k * this.b
    s = s / (k + 1) + this.a * this.b
    s = s - k * k + this.a
    s = s * 3 - this.b * k
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    s = s + (k - k) * (this.a + this.b + k)
    return s + this.a - this.b * 2
  }
  small(k: number): number { return k + this.a }
}
function g(x: Big, k: number): number { return x.work(k) + x.small(k) }
console.log(g(new Big(), 3), g(new Big(), 1))
";
    let b = same(main, "128.5 12\n");
    assert_eq!(named(&b.targets, "work").len(), 1, "{:?}", b.targets);
    let g = guards(&b);
    assert_eq!((g.get("Big.work"), g.get("Big.small")), (None, Some(&1)), "{g:?}");
}

/// A builtin's value, a global's member and a field holding a function are not named.
#[test]
fn builtins_globals_and_fields_are_not_named() {
    let main = "class H {
  f = (k: number): number => k + 1
  xs: number[] = [3, 1, 2]
  go(): number { return this.f(1) + Math.max(...this.xs) + this.xs.indexOf(1) }
}
console.log(new H().go())
";
    let b = same(main, "6\n");
    let ts = &b.targets;
    assert!(["f", "max", "indexOf"].iter().all(|n| named(ts, n).is_empty()), "{ts:?}");
    let why: Vec<&str> = b.types.member_sites.values().filter_map(|(_, w)| *w).collect();
    for w in ["a field", "a global's member", "a builtin's value"] {
        assert!(why.contains(&w), "{w}: {why:?}");
    }
}
