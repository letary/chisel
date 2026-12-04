//! Inlining and scalar replacement for struct classes (`inline.rs`), on the LeCodes SDK's math
//! (`fixtures/math-sdk/`, a copy of lecodes-next's `sdk/src/math`) and on an author's own struct
//! classes. Every program is bundled with the pass and without it (`fuse`) and, where `node` is on
//! the PATH, run each way, readable and minified: the outputs must be the same, byte for byte (each
//! number printed exactly, `-0` too). Without node the runs are skipped and the assertions on the
//! bundle's shape remain.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::{Format, Input};
use common::bundle;

mod common;

const VEC: &str = include_str!("../../../fixtures/math-sdk/vec.ts");
const QUAT: &str = include_str!("../../../fixtures/math-sdk/quat.ts");
const MAT4: &str = include_str!("../../../fixtures/math-sdk/mat4.ts");
const TYPED: &str = include_str!("../../../fixtures/math-sdk/typed.ts");
const INJECT: &str = include_str!("../../../fixtures/math-sdk/inject.ts");

fn build(main: &str, fuse: bool, minify: bool) -> String {
    let files: HashMap<String, String> = [
        ("/main.ts", main),
        ("/sdk/inject.ts", INJECT),
        ("/sdk/vec.ts", VEC),
        ("/sdk/quat.ts", QUAT),
        ("/sdk/mat4.ts", MAT4),
        ("/sdk/typed.ts", TYPED),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let out = bundle(Input {
        files,
        entry: "/main.ts".into(),
        scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify,
        fuse,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false,
        flatten_ui: false,
        vocab: common::sdk_vocab(),
        names: None,
    });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    out.code
}

/// What the program prints on node; `None` without node.
fn node(code: &str) -> Option<String> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!("chisel-inline-{}-{}.mjs", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, code).unwrap();
    let out = Command::new("node").arg(&path).output();
    let _ = std::fs::remove_file(&path);
    let out = out.ok()?;
    assert!(out.status.success(), "node failed: {}\n{code}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8(out.stdout).unwrap())
}

/// The program bundled with the pass (readable), once it is checked to print what it prints
/// without the pass, readable and minified.
fn exact(main: &str) -> String {
    let plain = build(main, false, false);
    let fused = build(main, true, false);
    let fused_min = build(main, true, true);
    match node(&plain) {
        Some(want) => {
            assert_eq!(node(&fused).unwrap(), want, "readable:\n{fused}");
            assert_eq!(node(&fused_min).unwrap(), want, "minified:\n{fused_min}");
        }
        None => eprintln!("node is not on the PATH: the runs are skipped"),
    }
    fused
}

/// The text of `function <name>(…) { … }` in a readable bundle.
fn function<'a>(code: &'a str, name: &str) -> &'a str {
    let start = code.find(&format!("function {name}(")).unwrap_or_else(|| panic!("no function {name}:\n{code}"));
    let rest = &code[start..];
    let end = rest.find("\n}\n").map_or(rest.len(), |i| i + 2);
    &rest[..end]
}

const PRINT: &str = "const P = (x: number): string => (Object.is(x, -0) ? \"-0\" : String(x))\n";

#[test]
fn vec2_quat_and_an_authors_struct_are_inlined_and_dissolved() {
    let main = format!(
        "{PRINT}class Pt implements Struct {{\n  x: f64\n  y: f64\n  constructor(x: number, y: number) {{ this.x = x; this.y = y }}\n  plus(o: Pt): Pt {{ return new Pt(this.x + o.x, this.y + o.y) }}\n  len2(): number {{ return this.x * this.x + this.y * this.y }}\n}}\n\
function f(k: number): number {{\n  const a = new Vec2(k, 2).add([1, 1]).scale(0.5)\n  const q = new Quat(0, 0, 0, 1).mul(new Quat(0.1 * k, 0.2, 0.3, 0.9)).conjugate()\n  const p = new Pt(k, 1).plus(new Pt(2, k))\n  return a.dot([3, 4]) + q.dot([1, 2, 3, 4]) + p.len2()\n}}\n\
let s = 0\nfor (let i = 0; i < 50; i++) s += f(i * 0.37)\nconsole.log(P(s))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    for call in [".add(", ".scale(", ".mul(", ".conjugate(", ".plus(", ".len2(", ".dot("] {
        assert!(!f.contains(call), "{call} is still a call:\n{f}");
    }
    for new in ["new Vec2", "new Quat", "new Pt"] {
        assert!(!f.contains(new), "{new} is still built:\n{f}");
    }
}

#[test]
fn a_method_that_is_not_inlinable_stays_a_call() {
    // `project` has an `if`: a call, its receiver an object. `length` is a straight line, inlined;
    // `angle` too, but it is past the size inlined everywhere and removes no object here (its
    // receiver escapes into `project`): a call.
    let main = format!("{PRINT}function f(k: number): number {{\n  const v = new Vec3(k, 1, 2)\n  return v.project([0, 1, 0]).y + v.length() + v.angle([1, 0, 0])\n}}\nconsole.log(P(f(3)), P(f(-0.5)))\n");
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains(".project("), "{f}");
    assert!(f.contains("new Vec3"), "the receiver of a call stays an object:\n{f}");
    assert!(!f.contains(".length("), "{f}");
    assert!(f.contains(".angle("), "{f}");
}

#[test]
fn arguments_are_evaluated_once_each_in_order_receiver_first() {
    let main = format!(
        "{PRINT}const log: string[] = []\nconst at = (tag: string): void => {{ log.push(tag) }}\n\
function f(k: number): string {{\n  const a = new Vec3(k, 2, 3), b = new Vec3(4, 5, k)\n\
  const r = (at(\"recv\"), a).scaleAndAdd((at(\"v\"), b), (at(\"s\"), 2))\n\
  const t = a.scale((at(\"once\"), k + 1))\n\
  const m = new Vec3((at(\"1\"), 1), (at(\"2\"), 2), (at(\"3\"), 3)).lerp((at(\"to\"), a), (at(\"t\"), 0.5))\n\
  const o = a.rotateX((at(\"rad\"), 0.25))\n\
  const w = (at(\"cond\"), k > 0) ? a.add((at(\"yes\"), b)) : b.sub((at(\"no\"), a))\n\
  return [r.x, r.y, r.z, t.x, t.y, t.z, m.x, m.y, m.z, o.x, o.y, o.z, w.x].map(P).join()\n}}\n\
console.log(f(1.5), f(-2), log.join())\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    for call in [".scaleAndAdd(", ".scale(", ".lerp(", ".rotateX(", ".add(", ".sub("] {
        assert!(!f.contains(call), "{call} is still a call:\n{f}");
    }
    // `k + 1` is used three times by `scale`, written once.
    assert_eq!(f.matches("\"once\"").count(), 1, "{f}");
}

#[test]
fn a_dissolved_object_is_mutated_in_a_line_a_branch_and_a_loop() {
    let main = format!(
        "{PRINT}function f(k: number): number {{\n  const v = new Vec3(k, 2, 3)\n  v.x = v.x * 2\n  v.y += 1\n  v.z++\n\
  if (k > 1) {{ v.x = -v.x }} else {{ v.set(1, 2, 3) }}\n  for (let i = 0; i < 3; i++) {{ v.y = v.y * 1.5 + i }}\n\
  let w = new Vec3(0, 0, 0)\n  for (let i = 0; i < 4; i++) w = w.add(v).scale(0.5)\n  return v.dot(w) + w.length()\n}}\n\
let s = 0\nfor (let i = 0; i < 20; i++) s += f(i * 0.3 - 1)\nconsole.log(P(s))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains("new Vec3"), "nothing is built:\n{f}");
    assert!(!f.contains(".set(") && !f.contains(".add("), "{f}");
    assert!(f.contains("v_x") && f.contains("w_x"), "the fields are locals:\n{f}");
}

#[test]
fn an_object_that_escapes_is_built_once_where_it_escapes_and_is_the_same_object() {
    let main = format!(
        "{PRINT}const keep: any[] = []\nfunction sink(o: any): void {{ keep.push(o) }}\nclass Holder {{ v: any = null }}\nlet caught: any = null\n\
function f(k: number) {{\n\
  const a = new Vec3(k, 1, 1)\n  a.x += 1\n  sink(a)\n  a.y = 5\n\
  const b = new Vec3(k, 2, 2)\n  b.y *= 2\n  const h = new Holder()\n  h.v = b\n\
  const c = new Vec3(k, 3, 3)\n  c.z -= 1\n  keep[keep.length] = c\n\
  const t = new Vec3(k, 6, 6)\n  t.y = t.y * 3\n  try {{ throw t }} catch (e) {{ caught = e }}\n\
  const r = new Vec3(k, 0, 1)\n  r.z = r.z + k\n\
  const u = new Vec3(k, 7, 7)\n  u.x = -u.x\n  const arr = [u]\n\
  const q = new Vec3(k, 8, 8)\n  q.y = 0\n  const s = `${{q}}`\n\
  return {{ r, h, b, c, t, arr, u, s }}\n}}\n\
const o = f(2)\n\
console.log(keep[0] instanceof Vec3, P(keep[0].x), P(keep[0].y), o.h.v === o.b, P(o.b.y), keep[1] === o.c, P(o.c.z), caught === o.t, P(caught.y), P(o.r.z), o.arr[0] === o.u, P(o.u.x), o.s)\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    // Dissolved until the escape: the writes before it are a local's.
    assert!(f.contains("a_x += 1") && f.contains("sink(a)") && f.contains("a.y = 5"), "{f}");
    assert!(f.contains("b_y *= 2") && f.contains("c_z -= 1") && f.contains("t_y = t_y * 3"), "{f}");
    assert_eq!(f.matches("new Vec3").count(), 7, "each escaping object is built once:\n{f}");
}

#[test]
fn an_aliased_object_is_one_object() {
    let main = format!(
        "{PRINT}function f(k: number): string {{\n  const d = new Vec3(k, 4, 4)\n  d.y = d.y + 1\n  const e = d\n  e.x = 9\n  return [d.x, d.y, d === e ? 1 : 0].map(P).join()\n}}\nconsole.log(f(1), f(-1))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains("d_y = d_y + 1") && f.contains("const e = d"), "{f}");
}

#[test]
fn an_object_a_closure_captures_is_an_object_from_there() {
    let main = format!(
        "{PRINT}function f(k: number): string {{\n  const v = new Vec3(k, 1, 2)\n  v.x *= 2\n  const read = (): number => v.x + v.y\n  v.y = 10\n  return [read(), v.x].map(P).join()\n}}\nconsole.log(f(1), f(2.5))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains("v_x *= 2") && f.contains("v.y = 10"), "{f}");
}

#[test]
fn getters_and_static_getters_are_inlined() {
    let main = format!(
        "{PRINT}class C implements Struct {{\n  x: f64\n  y: f64\n  constructor(x: number, y: number) {{ this.x = x; this.y = y }}\n  get len(): number {{ return Math.hypot(this.x, this.y) }}\n  static get unit(): C {{ return new C(1, 0) }}\n}}\n\
function f(k: number): number {{\n  const c = new C(k, 2)\n  return c.len + C.unit.x + Vec3.up.scale(k).y + Vec3.forward.z\n}}\nconsole.log(P(f(3)), P(f(-1)))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains(".len") && !f.contains("C.unit") && !f.contains("Vec3.up") && !f.contains("Vec3.forward"), "{f}");
    // An object read once for a field is that field's value.
    assert!(!f.contains("new C") && !f.contains("new Vec3(0, 0, -1)"), "{f}");
}

#[test]
fn a_tuple_or_a_typed_array_argument_computes_what_it_did() {
    let main = format!(
        "{PRINT}function f(k: number): string {{\n  const v = new Vec3(k, 2, 3)\n  const t = v.add([1, 2, 3]).dot([k, 1, 0])\n\
  const f32 = new Float32Array([0.5, 1.5, k])\n  const u = v.add(f32).dot(f32)\n\
  const odd = v.add([\"1\", 2, 3] as any)\n  const hole = v.add([1, 2] as any)\n\
  return [P(t), P(u), odd.x, P(odd.y), P(odd.z), P(hole.z)].join()\n}}\nconsole.log(f(1.25), f(-3))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains(".add(") && !f.contains(".dot("), "{f}");
    // A typed array is no struct instance: the helper reads it as written.
    assert!(f.contains("cx(f32)") && f.contains("cz(f32)"), "{f}");
}

#[test]
fn a_struct_class_that_is_extended_and_a_class_that_is_no_struct_are_never_inlined() {
    let main = format!(
        "{PRINT}class V2 extends Vec3 {{ add(v: Vec3Like): Vec3 {{ return new Vec3(100, 100, 100) }} }}\nclass Plain {{ x = 1; inc(): number {{ return this.x + 1 }} }}\n\
function f(): string {{\n  const a: Vec3 = new V2(1, 2, 3)\n  const b = new Vec3(1, 2, 3).add([1, 1, 1])\n  return [a.add([1, 1, 1]).x, b.x, new Plain().inc()].map(P).join()\n}}\nconsole.log(f())\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert_eq!(f.matches(".add(").count(), 2, "{f}");
    assert!(f.contains(".inc("), "{f}");
}

#[test]
fn recursion_stays_a_call() {
    let main = format!(
        "{PRINT}class R implements Struct {{\n  x: f64\n  constructor(x: number) {{ this.x = x }}\n  sum(n: number): number {{ return n <= 0 ? 0 : this.x + this.sum(n - 1) }}\n}}\n\
function f(k: number): number {{ return new R(k).sum(5) }}\nconsole.log(P(f(1.5)), P(f(-2)))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert_eq!(f.matches(".sum(").count(), 1, "the inner call stays:\n{f}");
}

#[test]
fn an_i32_field_dissolves_only_with_values_proved_int32() {
    let main = format!(
        "{PRINT}class Cell implements Struct {{\n  i: i32\n  w: f64\n  constructor(i: number, w: number) {{ this.i = i; this.w = w }}\n}}\n\
function f(k: number): string {{\n  const a = new Cell(k | 0, k)\n  a.i = a.i + 1 | 0\n  const b = new Cell(k * 2, k)\n  return [a.i, a.w, b.i, b.w].map(P).join()\n}}\nconsole.log(f(3), f(2.5))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains("a_i"), "an int32 stored in it: dissolved\n{f}");
    assert!(f.contains("new Cell(k * 2"), "`k * 2` is no int32 for certain: an object\n{f}");
}

/// The bit-exact validation of the old chain fusion, over the inliner: randomized values through
/// every inlined method of the SDK's math, in chains, in loops, through `normalize`'s zero and
/// `?:`, on locals and temps, each result printed exactly.
#[test]
fn randomized_values_are_bit_identical() {
    let main = format!(
        "{PRINT}let seed = 7\nconst rnd = (): number => {{ seed = (seed * 16807) % 2147483647; return (seed / 2147483647) * 20 - 10 }}\n\
const out: string[] = []\nconst p = (x: number): void => {{ out.push(P(x)) }}\n\
for (let i = 0; i < 120; i++) {{\n\
  const a = new Vec3(rnd(), rnd(), rnd()), b = new Vec3(rnd(), rnd(), rnd()), s = rnd()\n\
  const zero = new Vec3(0, 0, 0)\n\
  const n = a.add(b).scale(s).normalize()\n  p(n.x); p(n.y); p(n.z)\n\
  p(a.cross(b).dot(a.sub(b))); p(a.distanceTo(b)); p(a.lerp(b, 0.3).length()); p(zero.normalize().x)\n\
  p(a.scaleAndAdd(b, s).negate().lengthSq()); p(a.reflect(b.normalize()).y); p(a.min(b).x + a.max(b).z)\n\
  const c = a.rotateY(s, b)\n  p(c.x); p(c.z); p(a.rotateZ(s).y); p(a.clamp([-1, -1, -1], [1, 1, 1]).x); p(a.distanceSqTo(b)); p(a.angle(b))\n\
  const v2 = new Vec2(rnd(), rnd()).sub([1, -1])\n  p(v2.cross([2, 3])); p(v2.perp().normalize().x); p(v2.rotate(s).y); p(v2.heading())\n\
  const q = new Quat(rnd(), rnd(), rnd(), rnd()).mul(new Quat(0.1, 0.2, 0.3, 0.9))\n  p(q.dot([1, 2, 3, 4])); p(q.conjugate().w); p(q.invert().x); p(a.rotate(q).z)\n\
  const m = Mat4.compose([a.x, a.y, a.z], [0, 0, 0, 1], s)\n  const d = m.transformDirection(b)\n  p(d.x); p(d.y); p(d.z); p(m.position.y); p(m.basisZ.z)\n\
  let acc = new Vec3(0, 0, 0)\n  for (let j = 0; j < 3; j++) acc = acc.scaleAndAdd(n, 0.5).scale(0.9)\n  p(acc.x); p(acc.y); p(acc.z)\n\
  const t = [s, -s, 0]\n  p(a.add(t).x); p(Vec3.from(t).dot(b))\n\
}}\nconsole.log(out.length, out.join(\" \"))\n"
    );
    let code = exact(&main);
    for call in [".add(", ".scale(", ".normalize(", ".cross(", ".scaleAndAdd(", ".lerp("] {
        assert!(!code.contains(call), "{call} is still a call:\n{code}");
    }
    if let Some(out) = node(&code) {
        let n: usize = out.split(' ').next().unwrap().parse().unwrap();
        assert!(n >= 800, "{n} values");
    }
}
