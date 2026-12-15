//! Typed classes (`chisel_core::structs`, `Types::typed`): a class with fields declared `f64` /
//! `i32`, which the engine keeps the contracts of and chisel's inliner trusts a declaration of,
//! whether or not it says `implements Struct`. Its members are inlined only where the whole program
//! proves them its own (`chisel_core::inline`, `Proof`): a program that extends the class and
//! overrides one, or replaces one on its prototype, computes what it computed. Every program is
//! bundled with the inliner (`fuse`) and without it, and run each way on node and, with `TSUN_DEV`
//! (the engine's `tsun-dev` binary), as text and as its bytecode file: the outputs are the same.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::{Hooks, Input, Tree};
use tsundere_vm::bundler as engine;

const PRELUDE: &str = "export type f64 = number\nexport type i32 = number\nexport function f64(x: number): number { return +x }\nexport interface Struct {}\n";

/// A bundle of `main` (minified, as a build ships it), with the inliner or without, its bytecode
/// file and what the engine made of its table.
struct Built {
    code: String,
    file: Vec<u8>,
    used: engine::TableReport,
    types: chisel_core::types::Types,
}

fn build(main: &str, fuse: bool) -> Built {
    let files: HashMap<String, String> = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], minify: true, fuse, ..Default::default() };
    let mut made = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                let (file, used) = engine::bytecode_tree(tree.module, tree.cm, tree.names, &table, &engine::Options { debug: false, ..Default::default() }).unwrap();
                made = Some((file, used, tree.types.clone()));
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let (file, used, types) = made.expect("the back end saw the tree");
    tsundere_vm::file::verify(&file).unwrap();
    Built { code: out.code, file, used, types }
}

static N: AtomicUsize = AtomicUsize::new(0);

fn run(cmd: &mut Command, what: &str) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{what} failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

fn temp(ext: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("chisel-typed-{}-{}.{ext}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, bytes).unwrap();
    path
}

/// What each bundle of `b` prints: on node (skipped when node is not on the PATH) and, with
/// `TSUN_DEV`, on the engine as text and as its file.
fn outputs(b: &Built) -> Vec<String> {
    let mut out = Vec::new();
    let js = temp("mjs", b.code.as_bytes());
    if let Ok(o) = Command::new("node").arg(&js).output() {
        assert!(o.status.success(), "node failed: {}\n{}", String::from_utf8_lossy(&o.stderr), b.code);
        out.push(String::from_utf8(o.stdout).unwrap().replace("\r\n", "\n"));
    }
    if let Ok(tsun) = std::env::var("TSUN_DEV") {
        let tsb = temp("tsb", &b.file);
        out.push(run(Command::new(&tsun).arg("run").arg(&js), "the text"));
        out.push(run(Command::new(&tsun).arg("run").arg(&tsb), "the bytecode"));
        let _ = std::fs::remove_file(tsb);
    }
    let _ = std::fs::remove_file(js);
    out
}

/// `main` with the inliner and without it: each run prints `want`. The bundle with the inliner.
fn same(main: &str, want: &str) -> Built {
    let (with, without) = (build(main, true), build(main, false));
    for (b, how) in [(&without, "without the inliner"), (&with, "with the inliner")] {
        for o in outputs(b) {
            assert_eq!(o, want, "{how}:\n{}", b.code);
        }
    }
    with
}

/// A class that declares its fields `f64` (and does not say `implements Struct`) is a typed class:
/// its methods and getters are inlined where its instance is known (a `new`, a parameter or an
/// array declared with it, a field nobody annotated that the inference proves holds one), its
/// objects that do not escape are their fields; the engine gets its `field_types`, the class hints
/// of the places declared with it (an array of it a `Hint::ClassArray`), and the locals chisel wrote
/// out of its fields.
#[test]
fn a_typed_class_is_inlined_and_written_out_as_locals() {
    let main = "class P {
  x: f64 = 0
  y: f64 = 0
  constructor(x: number, y: number) { this.x = x; this.y = y }
  add(o: P): P { return new P(this.x + o.x, this.y + o.y) }
  dot(o: P): f64 { return this.x * o.x + this.y * o.y }
  get len(): number { return Math.sqrt(this.x * this.x + this.y * this.y) }
}
function spread(ps: P[], c: P): number {
  let s = 0
  for (let i = 0; i < ps.length; i++) s += ps[i].dot(c)
  const m = new P(1, 2).add(new P(3, 4))
  return s + m.dot(c) + c.len
}
class Holder {
  at = new P(2, 3)
  shift(k: P): number { return this.at.add(k).dot(k) }
}
console.log(spread([new P(1, 1), new P(2, 0.5)], new P(0.5, 2)), new Holder().shift(new P(1, 1)))
";
    let b = same(main, "20.56155281280883 7\n");
    // No call of `add`, `dot` or `len` is left: the parameter's, the array's element's, the field
    // the inference typed (`this.at`), the objects made here.
    let len = b.code.matches(".len").count() - b.code.matches(".length").count();
    assert!(!b.code.contains(".add(") && !b.code.contains(".dot(") && len == 0, "{}", b.code);
    // `m` and the two objects it is made of are locals, and so is what `add` made in `shift`: the
    // `new`s left are the program's arguments and its field's (six of the nine written, `add`'s own
    // gone with the method no call reaches).
    assert_eq!(b.code.matches("new ").count(), 6, "{}", b.code);
    let t = &b.types;
    let p = *t.typed.keys().next().unwrap();
    assert_eq!(t.typed.len(), 1);
    assert!(t.structs.is_empty());
    use chisel_core::types::{Hint, NumType};
    assert_eq!(t.field_types.get(&p), Some(&vec![("x".to_string(), NumType::F64), ("y".to_string(), NumType::F64)]));
    assert!(t.hints.values().any(|h| *h == Hint::Class(p)) && t.hints.values().any(|h| *h == Hint::ClassArray(p)), "{:?}", t.hints);
    assert!(chisel_tsundere::table(t).field_locals.contains_key(&p));
    assert!(b.used.dropped.is_empty(), "{:?}", b.used.dropped);
    assert!(b.used.hints >= 3 && b.used.field_reads >= 4, "{:?}", b.used);
}

/// The same class saying `implements Struct`, its fields initialised and assigned in its
/// constructor (as the SDK's `Vec3` is): a typed class like any other, inlined, its fields its
/// `field_types`; the engine is told nothing of the marker.
#[test]
fn a_struct_class_is_a_typed_class() {
    let main = "class P implements Struct {
  x: f64 = 0
  y: f64 = 0
  constructor(x: number, y: number) { this.x = x; this.y = y }
  dot(o: P): f64 { return this.x * o.x + this.y * o.y }
}
function f(a: P, k: number): number { return a.dot(new P(k, 2)) }
console.log(f(new P(3, 4), 2))
";
    let b = same(main, "14\n");
    assert!(!b.code.contains(".dot("), "{}", b.code);
    assert_eq!((b.types.typed.len(), b.types.structs.len(), b.types.field_types.len()), (1, 1, 1));
    assert!(b.used.dropped.is_empty(), "{:?}", b.used.dropped);
}

/// An ordinary class that owns a value (`class Ship { pos: V }`, as an app writes it: the marker is
/// `V`'s alone) hands the engine its flat fields as typed fields, beside the number fields it
/// declares; a subclass its own; a field that stays a reference (`far`) none.
#[test]
fn an_ordinary_owners_flat_fields_are_typed() {
    let main = "class V implements Struct {
  x: f64 = 0
  y: f64 = 0
  constructor(x: number = 0, y: number = 0) { this.x = x; this.y = y }
  add(o: V): V { return new V(this.x + o.x, this.y + o.y) }
}
class Ship {
  pos: V
  vel = new V(1, 2)
  far: V | null = null
  name = \"s\"
  mass: f64 = 2
  constructor(pos: V) { this.pos = pos }
}
class Tug extends Ship { pull: V = new V(0.5, 0.25) }
function step(ships: Ship[]) { for (let i = 0; i < ships.length; i++) { const s = ships[i]; s.pos = s.pos.add(s.vel) } }
const tug = new Tug(new V(10, 20))
const ships: Ship[] = [new Ship(new V(3, 4)), tug]
step(ships)
step(ships)
tug.pos = tug.pos.add(tug.pull)
console.log(ships.map((s) => s.pos.x + \",\" + s.pos.y + \",\" + s.mass).join(\" \"))
";
    let b = same(main, "5,8,2 12.5,24.25,2\n");
    let mut fields: Vec<Vec<&str>> = b
        .types
        .field_types
        .values()
        .map(|fs| {
            assert!(fs.iter().all(|(_, t)| *t == chisel_core::types::NumType::F64));
            let mut names: Vec<&str> = fs.iter().map(|(n, _)| n.as_str()).collect();
            names.sort();
            names
        })
        .collect();
    fields.sort();
    assert_eq!(fields, [vec!["mass", "pos$x", "pos$y", "vel$x", "vel$y"], vec!["pull$x", "pull$y"], vec!["x", "y"]]);
    assert!(b.used.dropped.is_empty(), "{:?}", b.used.dropped);
}

const P: &str = "class P {
  x: f64 = 0
  constructor(x: number) { this.x = x }
  twice(): f64 { return this.x * 2 }
  get half(): number { return this.x / 2 }
}
function f(p: P): number { return p.twice() + p.half }
";

/// A class that extends a typed class and overrides a member: a parameter declared with the typed
/// class may be its instance, so the member stays a call; one it does not override is inlined.
#[test]
fn an_override_below_keeps_the_call() {
    let main = format!("{P}class Q extends P {{\n  twice(): f64 {{ return this.x * 3 }}\n}}\nconsole.log(f(new P(1)), f(new Q(1)))\n");
    let b = same(&main, "2.5 3.5\n");
    assert!(b.code.contains(".twice()") && !b.code.contains(".half"), "{}", b.code);
}

/// A method replaced on the prototype stays a call.
#[test]
fn a_method_assigned_on_the_prototype_keeps_the_call() {
    let main = format!("{P}P.prototype.twice = function (this: P) {{ return this.x * 5 }}\nconsole.log(f(new P(1)))\n");
    let b = same(&main, "5.5\n");
    assert!(b.code.contains(".twice()"), "{}", b.code);
}

/// A member defined on the prototype (`Object.defineProperty`) stays a call or a read, a getter
/// too: a definition passes an accessor, as an assignment does not.
#[test]
fn a_member_defined_on_the_prototype_keeps_the_call() {
    let main = format!(
        "{P}Object.defineProperty(P.prototype, \"twice\", {{ value: function (this: P) {{ return this.x * 7 }} }})\nObject.defineProperty(P.prototype, \"half\", {{ get(this: P) {{ return this.x * 10 }} }})\nconsole.log(f(new P(1)))\n"
    );
    let b = same(&main, "17\n");
    assert!(b.code.contains(".twice()") && b.code.contains(".half"), "{}", b.code);
}

/// An instance given a property under a name the program does not spell (`o[name] = …`, the key
/// a parameter's) through a reference known to be the class's (declared so, `as any` gone with the
/// types): the methods its instances may have so stay calls, even on an object made right there.
#[test]
fn a_name_nobody_spells_written_on_a_known_instance_keeps_the_call() {
    let main = format!("{P}function patch(o: P, name: string) {{ (o as any)[name] = () => 11 }}\nconst a = new P(1)\npatch(a, \"twice\")\nconsole.log(a.twice(), f(a))\n");
    let b = same(&main, "11 11.5\n");
    assert!(b.code.contains(".twice()"), "{}", b.code);
}

/// The contract of a typed class, on record: its methods are its own, and one replaced through a
/// reference nothing types (`any`, `object`) is not seen. The write is trusted not to reach an
/// instance, as a declaration of the class is trusted to hold one: the call is inlined, and the
/// program computes what the method computes where its text calls the replacement.
#[test]
fn a_write_through_an_untyped_reference_does_not_stop_inlining() {
    let main = format!("{P}function patch(o: any, name: string) {{ o[name] = () => 11 }}\nconst a = new P(1)\npatch(a, \"twice\")\nconsole.log(a.twice(), f(a))\n");
    let (with, without) = (build(&main, true), build(&main, false));
    assert!(!with.code.contains(".twice()"), "{}", with.code);
    for o in outputs(&without) {
        assert_eq!(o, "11 11.5\n");
    }
    for o in outputs(&with) {
        assert_eq!(o, "2 2.5\n");
    }
}

/// `CHISEL_INLINE_STRICT=1` holds a typed class's members to every write of the program: the same
/// write through an untyped reference keeps the calls (the crate's `chisel` binary, the switch in
/// its environment alone).
#[test]
fn the_strict_rule_keeps_the_call_for_an_untyped_reference() {
    let main = format!("{P}function patch(o: any, name: string) {{ o[name] = () => 11 }}\nconst a = new P(1)\npatch(a, \"twice\")\nconsole.log(a.twice(), f(a))\n");
    let request = serde_json::json!({
        "files": { "/main.ts": main, "/prelude.ts": PRELUDE },
        "entry": "/main.ts",
        "inject": ["/prelude.ts"],
        "minify": true,
        "fuse": true,
        "bytecode": true,
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_chisel"))
        .env("CHISEL_INLINE_STRICT", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), request.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(answer.get("error").is_none_or(|e| e.is_null()), "{answer}");
    let code = answer["code"].as_str().unwrap().to_string();
    assert!(code.contains(".twice()"), "{code}");
    let js = temp("mjs", code.as_bytes());
    if let Ok(o) = Command::new("node").arg(&js).output() {
        assert_eq!(String::from_utf8(o.stdout).unwrap().replace("\r\n", "\n"), "11 11.5\n", "{code}");
    }
    let _ = std::fs::remove_file(js);
}

/// What a typed class gets is what the same class gets saying `implements Struct` (a marker for
/// the owned values alone, no field here holds one): the same text, and the same bytecode file,
/// byte for byte.
#[test]
fn a_typed_class_compiles_as_the_struct_class_it_was() {
    let class = |marker: &str| {
        format!(
            "class P{marker} {{
  x: f64 = 0
  y: f64 = 0
  constructor(x: number, y: number) {{ this.x = x; this.y = y }}
  add(o: P): P {{ return new P(this.x + o.x, this.y + o.y) }}
  dot(o: P): f64 {{ return this.x * o.x + this.y * o.y }}
}}
function sum(ps: P[], o: P): number {{
  let s = 0
  for (let i = 0; i < ps.length; i++) s += ps[i].add(o).dot(o)
  return s
}}
const keep: P[] = []
function grow(k: number): P {{ const p = new P(k, k + 1); keep.push(p); return p }}
console.log(sum([grow(1), grow(2)], new P(0.5, 0.25)), keep.length)
"
        )
    };
    let typed = same(&class(""), "3.375 2\n");
    let marked = same(&class(" implements Struct"), "3.375 2\n");
    assert_eq!(typed.code, marked.code);
    assert!(!typed.code.contains(".add(") && !typed.code.contains(".dot("), "{}", typed.code);
    assert_eq!((typed.types.structs.len(), marked.types.structs.len()), (0, 1));
    assert_eq!(typed.file, marked.file);
    let (t, m) = (&typed.used, &marked.used);
    assert_eq!((t.field_reads, t.field_writes, t.element_reads, t.member_reads), (m.field_reads, m.field_writes, m.element_reads, m.member_reads), "{t:?}\n{m:?}");
    assert!(t.dropped.is_empty() && m.dropped.is_empty());
}
