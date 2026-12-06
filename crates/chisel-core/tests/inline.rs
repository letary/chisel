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

use crate::common;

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
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false,
        flatten_ui: false,
        vocab: common::sdk_vocab(),
        names: None, comptime: Default::default(), host: None,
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
    // `equals` returns from inside a loop: a call, its receiver an object. `length` is a straight
    // line, inlined; `angle` too, but it is past the size inlined everywhere and removes no
    // object here (its receiver escapes into `equals`): a call.
    let main = format!(
        "{PRINT}function f(k: number): string {{
  const m = Mat4.fromTranslation([k, 1, 2])
  const v = new Vec3(k, 1, 2)
  return [m.equals(Mat4.identity()) ? 1 : 0, v.length(), v.angle([1, 0, 0]), (v as any).x].map(P).join()
}}
console.log(f(3), f(0))
"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains(".equals("), "{f}");
    assert!(!f.contains(".length("), "{f}");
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
  const u = a.scaleAndAdd([(at(\"first\"), k), 1, 1], b.scale((at(\"second\"), 2)).x)\n\
  return [r.x, r.y, r.z, t.x, t.y, t.z, m.x, m.y, m.z, o.x, o.y, o.z, w.x, u.y].map(P).join()\n}}\n\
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
    // `sink` is inlined (it takes a struct instance): its `keep.push(a)` is the escape.
    assert!(f.contains("a_x += 1") && f.contains("keep.push(a)") && f.contains("a.y = 5"), "{f}");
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
    // A typed array is no struct instance: the helper's reads are written out, with no call.
    assert!(f.contains("f32.x ?? f32[0]") && f.contains("f32.z ?? f32[2]") && !f.contains("cx(") && !f.contains("cz("), "{f}");
}

#[test]
fn a_helper_on_a_binding_of_which_nothing_is_known_is_written_out() {
    // `v` is a parameter declared no class: `cx(v)` is `(v.x ?? v[0])`, in any place an expression
    // stands (an operand, a test, an argument). An argument that is no binding, and a binding a
    // closure assigns, stay calls: the helper read its argument once.
    let main = format!(
        "import {{ cx, cy, cz }} from \"./sdk/vec\"
{PRINT}function g(v: any, o: any): string {{
  const a = cx(v) + cy(v) * 2
  const b = cz(v) || 7
  const c = cx(o.p)
  let w: any = v
  const set = () => {{ w = [9, 9, 9] }}
  const d = cx(w)
  set()
  return [a, b, c, d, cy(w)].map(P).join()
}}
console.log(g([1, 2, 3], {{ p: [4] }}), g(new Vec3(5, 6, 0), {{ p: {{ x: 8 }} }}), g({{ x: null, 0: 3, 1: 1, 2: 1 }}, {{ p: [0] }}))
"
    );
    let code = exact(&main);
    let g = function(&code, "g");
    assert!(g.contains("v.x ?? v[0]") && g.contains("v.y ?? v[1]") && g.contains("v.z ?? v[2]"), "{g}");
    assert!(g.contains("cx(o.p)") && g.contains("cx(w)") && g.contains("cy(w)"), "{g}");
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

#[test]
fn a_method_with_branches_is_one_expression_and_its_result_dissolves() {
    // `project`, `Quat.normalize`, `invert`, `fromAxisAngle` return early; `slerp` assigns in
    // branches that both go on. Each is inlined, its result's fields assigned on every path.
    let main = format!(
        "{PRINT}function f(k: number): string {{\n\
  const v = new Vec3(k, 2, 3)\n  const p = v.project([0, k > 1 ? 1 : 0, 0])\n\
  const q = new Quat(k - 1, 0, 0, k - 1).normalize()\n  const i = new Quat(k, 0, 1, 0).invert()\n\
  const r = Quat.fromAxisAngle([0, k > 0 ? 1 : 0, 0], k)\n  const s = q.slerp(r, 0.25)\n\
  const t = (k > 0 ? new Vec3(k, 0, 0) : new Vec3(0, 0, 0)).normalize().x\n\
  return [p.x, p.y, q.x, q.w, i.x, i.w, r.y, r.w, s.x, s.w, t].map(P).join()\n}}\n\
console.log(f(2), f(1), f(0), f(-0.5))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    for call in [".project(", ".normalize(", ".invert(", ".fromAxisAngle(", ".slerp("] {
        assert!(!f.contains(call), "{call} is still a call:\n{f}");
    }
    assert!(!f.contains("new Quat") && !f.contains("new Vec3"), "nothing is built:\n{f}");
}

#[test]
fn a_switch_whose_cases_return_is_a_chain_of_tests() {
    // A literal discriminant takes its case only (`fromEuler`'s default order, "ZXY"); another is a
    // chain of `===` tests in the cases' order, cases with no statements of their own grouped with
    // the next one's.
    let main = format!(
        "{PRINT}class D implements Struct {{\n  x: f64\n  y: f64\n  constructor(x: number, y: number) {{ this.x = x; this.y = y }}\n\
  static of(n: string, k: number): D {{\n    switch (n) {{\n      case \"x\": return new D(k, 0)\n      case \"y\":\n      case \"up\": return new D(0, k)\n      default: return new D(-k, -k)\n    }}\n  }}\n}}\n\
function f(k: number, n: string): string {{\n\
  const a = Quat.fromEuler(k * 10, 20, 30)\n  const b = Quat.fromEuler(k, 2, 3, \"ZXY\")\n  const d = D.of(n, k)\n  const e = D.of(\"up\", k)\n\
  return [a.x, a.w, b.y, b.z, d.x, d.y, e.y].map(P).join()\n}}\n\
for (const n of [\"x\", \"y\", \"up\", \"z\"]) console.log(f(1.5, n), f(-2, n))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains(".fromEuler(") && !f.contains("D.of("), "{f}");
    assert!(!f.contains("new D") && !f.contains("new Quat"), "nothing is built:\n{f}");
    assert!(f.contains("n === \"x\"") && f.contains("n === \"y\" || n === \"up\""), "a chain of tests:\n{f}");
}

#[test]
fn a_loop_is_inlined_where_the_call_starts_its_statement() {
    let main = format!(
        "{PRINT}class Acc implements Struct {{\n  x: f64\n  constructor(x: number) {{ this.x = x }}\n\
  sum(n: number): number {{ let s = 0\n    for (let i = 0; i < n; i++) s += this.x * i\n    return s }}\n}}\n\
function f(k: number): string {{\n  const m = new Mat4()\n  m.set([k, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15])\n\
  const a = new Acc(k)\n  const s0 = a.sum(0), s1 = a.sum(1), s5 = a.sum(5)\n  const t = k > 1 ? a.sum(3) : 0\n\
  return [m.m[0], m.m[15], s0, s1, s5, t].map(P).join()\n}}\nconsole.log(f(2), f(0.5))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains(".set("), "{f}");
    // In a branch of `?:` the loop has no statement to be in: a call.
    assert_eq!(f.matches(".sum(").count(), 1, "{f}");
}

#[test]
fn a_function_that_returns_a_struct_is_inlined_and_its_object_dissolves() {
    let main = format!(
        "{PRINT}function dir(a: Vec3, b: Vec3) {{ return b.sub(a).normalize() }}\nconst mk = (x: number) => new Vec3(x, x * 2, x * 3)\n\
let swap = (x: number) => new Vec3(x, 0, 0)\nfunction later(x: number) {{ return new Vec3(0, x, 0) }}\n\
function f(k: number): string {{\n  const d = dir(new Vec3(k, 0, 0), new Vec3(0, k, 1))\n  const m = mk(k).add(d)\n  const s = swap(k)\n  const l = later(k)\n\
  return [d.x, d.y, m.z, s.x, l.y].map(P).join()\n}}\nconsole.log(f(1), f(-2))\nswap = (x: number) => new Vec3(-x, 0, 0)\nconsole.log(f(3))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains("dir(") && !f.contains("mk("), "{f}");
    assert!(!f.contains("new Vec3(k"), "the objects dissolve:\n{f}");
    // A binding that is reassigned: its call stays.
    assert!(f.contains("swap(k)"), "{f}");
}

#[test]
fn an_alias_is_the_same_object_under_another_name() {
    let main = format!(
        "{PRINT}const keep: any[] = []\nfunction f(k: number): string {{\n\
  const d = new Vec3(k, 4, 4)\n  const e = d\n  e.x = e.x + d.y\n  d.z = 7\n  let g = e\n  g.y = g.z * 2\n\
  const n = new Vec3(k, 1, 1)\n  const o = n\n  o.x = 5\n  keep.push(n)\n  o.y = 6\n\
  let w = new Vec3(k, 2, 2)\n  const u = w\n  w = new Vec3(1, 1, 1)\n  u.x = 3\n\
  return [d.x, d.y, d.z, e.x, g.y, keep[keep.length - 1] === o ? 1 : 0, n.y, w.x, u.x].map(P).join()\n}}\nconsole.log(f(1), f(-2))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains("d_x") && !f.contains("const e = d"), "`e` and `g` are `d`:\n{f}");
    // Built once where it escapes, its other name declared again after it.
    assert!(f.contains("const o = n"), "{f}");
}

#[test]
fn a_mat4_chain_dissolves_whole() {
    // `p.mul(m).m[8]`: four products, nothing built; `a.mul(b).mul(c)`: one array, the result's.
    let main = format!(
        "{PRINT}function f(k: number): string {{\n  const p = Mat4.fromTranslation([k, 1, 2]), m = Mat4.fromScale(k + 1)\n  return P(p.mul(m).m[8])\n}}\n\
function g(k: number): string {{\n  const a = Mat4.fromTranslation([k, 1, 2]), b = Mat4.fromScale(2), c = Mat4.fromTranslation([0, k, 0])\n\
  const r = a.mul(b).mul(c)\n  return r.m.map(P).join()\n}}\nconsole.log(f(1), f(-2), f(0.5), g(1), g(-3))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains("new Mat4") && !f.contains(".mul(") && !f.contains(".slice()"), "{f}");
    assert_eq!(f.matches(" * ").count(), 4 + 12, "four products (and the scale's twelve):\n{f}");
    let g = function(&code, "g");
    assert!(!g.contains("new Mat4") && !g.contains(".mul("), "{g}");
}

#[test]
fn a_tuple_written_by_index_and_a_sealed_tuple_copied_dissolve() {
    // `T` is only read, copied and measured: `T.slice()` is its elements. `W`'s elements are
    // written: a copy reads them as they are. `E` and `S` escape (an element, a shorthand
    // property): their copies stay copies.
    let main = format!(
        "{PRINT}const T = [1, 2, 3]\nconst W = [4, 5, 6]\nconst E = [7, 8, 9]\nconst keep: any[] = [E]\nconst S = [1, 1, 1]\nconst holder = {{ S }}\n\
function f(k: number): string {{\n  const t = [k, 2 * k, 3]\n  t[1] = t[0] + 1\n  t[2] += k\n  const c = T.slice()\n  c[0] = k\n  W[1] = k\n  const w = W.slice()\n  const e = E.slice()\n\
  holder.S.length = 1\n  const s = S.slice()\n\
  return [t[0], t[1], t[2], c[0], c[1], T.length, w[1], w[2], e[0], s.length, s[2] ?? -1].map(P).join()\n}}\nconsole.log(f(1), f(-2.5))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains("T.slice()") && !f.contains("W.slice()"), "{f}");
    assert!(f.contains("W[1]") && f.contains("E.slice()") && f.contains("S.slice()"), "{f}");
}

/// The new forms under randomized values: branches taken both ways (zero axes and quaternions),
/// a switch on a value, aliases written through both names, loops of 0, 1 and many iterations,
/// Mat4 chains compared element by element, a both-paths constructor.
#[test]
fn randomized_new_forms_are_bit_identical() {
    let main = format!(
        "{PRINT}let seed = 11\nconst rnd = (): number => {{ seed = (seed * 16807) % 2147483647; return (seed / 2147483647) * 20 - 10 }}\n\
const out: string[] = []\nconst p = (x: number): void => {{ out.push(P(x)) }}\n\
class Acc implements Struct {{\n  x: f64\n  constructor(x: number) {{ this.x = x }}\n  sum(n: number): number {{ let s = 0\n    for (let i = 0; i < n; i++) s += this.x * i\n    return s }}\n}}\n\
const ORDERS: any[] = [\"XYZ\", \"YXZ\", \"ZXY\", \"ZYX\", \"YZX\", \"XZY\"]\n\
function dir(a: Vec3, b: Vec3) {{ return b.sub(a).normalize() }}\n\
for (let i = 0; i < 150; i++) {{\n\
  const z = i % 3 === 0 ? 0 : 1, s = rnd()\n\
  const a = new Vec3(rnd() * z, rnd(), rnd() * z), b = new Vec3(rnd(), rnd() * z, rnd())\n\
  const q = Quat.fromAxisAngle([a.x, 0, a.z], s)\n  p(q.x); p(q.y); p(q.z); p(q.w)\n\
  const n = new Quat(q.x * z, 0, q.z * z, q.w * z).normalize()\n  p(n.x); p(n.w)\n\
  const iv = new Quat(a.x, a.y * z, 0, 0).invert()\n  p(iv.x); p(iv.y); p(iv.w)\n\
  const pr = a.project([b.x * z, b.y * z, 0])\n  p(pr.x); p(pr.y); p(pr.z)\n\
  const sl = q.slerp(n, 0.3)\n  p(sl.x); p(sl.w)\n\
  const e = Quat.fromEuler(s * 10, a.y, b.z, ORDERS[i % 6])\n  p(e.x); p(e.y); p(e.z); p(e.w)\n\
  const d = dir(a, b)\n  p(d.x); p(d.y); p(d.z)\n\
  const al = new Vec3(s, 1, 2)\n  const bl = al\n  bl.x = bl.x * 2 + al.y\n  al.z = bl.x - 1\n  p(al.x); p(bl.z)\n\
  const acc = new Acc(s)\n  const s0 = acc.sum(0)\n  const s1 = acc.sum(1)\n  const sn = acc.sum(i % 7)\n  p(s0); p(s1); p(sn)\n\
  const m1 = Mat4.fromTranslation([a.x, a.y, a.z]), m2 = Mat4.fromScale(s), m3 = Mat4.fromTranslation([b.x, 0, b.z])\n\
  const r = m1.mul(m2).mul(m3)\n  for (let j = 0; j < 16; j++) p(r.m[j])\n  p(m1.mul(m3).m[13])\n\
  const rot = Mat4.identity().rotate(s, [a.x, 0, a.z])\n  for (let j = 0; j < 16; j++) p(rot.m[j])\n\
  const arr = i % 2 === 0 ? [a.x, a.y, a.z] : (a.x as any)\n  const v = new Vec3(arr)\n  p(v.x); p(v.y); p(v.z)\n\
}}\nconsole.log(out.length, out.join(\" \"))\n"
    );
    let code = exact(&main);
    if let Some(out) = node(&code) {
        let n: usize = out.split(' ').next().unwrap().parse().unwrap();
        assert!(n >= 9000, "{n} values");
    }
}

#[test]
fn an_object_of_a_switch_case_dissolves_unless_another_case_reads_it() {
    let main = format!(
        "{PRINT}function f(k: number, n: number): number {{\n  switch (n) {{\n\
    case 0:\n      const v = new Vec3(k, 1, 2)\n      v.x += 1\n      return v.dot([1, 1, 1])\n\
    case 1:\n      const w = new Vec3(k, 2, 3)\n      return w.length()\n\
    case 2:\n      const u = new Vec3(k, 0, 0)\n      u.y = 1\n\
    // falls through\n    case 3:\n      return n === 2 ? u.x + u.y : -1\n\
    default:\n      return 0\n  }}\n}}\nconsole.log([0, 1, 2, 4].map((n) => P(f(1.5, n))).join(), P(f(-2, 0)))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(f.contains("v_x") && f.contains("w_x"), "{f}");
    assert!(f.contains("new Vec3(k, 0, 0)"), "`u` is read by the next case:\n{f}");
}

/// Programs a review of this pass found it changing (each run with the pass and without, as
/// every test here): a loop head that assigns a parameter, an alias in a loop head or read by a
/// function declaration, a named function expression, an argument taken in place after a
/// binding it changes or as a callee, a switch's empty case before `default` and its
/// discriminant assigned in a test, a test decided from a parameter the body reassigns, sealed
/// tuples written by patterns or `delete`, a parameter the body assigns, a body's local
/// assigned in an argument, a default and a later argument, a null receiver, a template
/// literal's conversions, destructuring writes, a function declaration before the object.
#[test]
fn the_cases_a_review_found_are_exact() {
    const CASES: &[&str] = &[
        r#"// a parameter assigned by a for-of / for-in head in an inlined loop
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  last(a: number, arr: number[]): number {
    for (a of arr) { }
    return a + this.x
  }
  key(k: string, o: object): string {
    for (k in o) { }
    return k + this.y
  }
}
function f(): string {
  const p = new P(1, 2)
  let y = 5
  const r = p.last(y, [7, 8])
  const s = p.last(5, [10])
  let z = "z"
  const t = p.key(z, { q: 1 })
  return [r, y, s, t, z].join()
}
console.log(f())
"#,
        r#"// alias declared in a for-loop head
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
}
function f(k: number): string {
  const d = new P(k, 5)
  for (let e = d; e.x < 3; e.x++) { e.y += 1 }
  return d.x + "," + d.y
}
console.log(f(0), f(4))
"#,
        r#"// an alias read by a function declaration of the block, called before the declaration
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
}
function f(k: number): string {
  const d = new P(k, 2)
  const e = d
  e.x = 5
  const r = g()
  return r + "," + d.x
  function g(): number { return e.x + e.y }
}
console.log(f(1))
"#,
        r#"// a named function expression bound to a const: its own name inside its body
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
}
const fact = function g(n: number): P {
  if (n <= 0) return new P(1, 1)
  const r = g(n - 1)
  return new P(r.x * n, r.y)
}
const tag = function h(n: number): P { return new P(typeof h === "function" ? n : -1, 0) }
function f(n: number): string {
  const p = fact(n)
  const q = tag(n)
  return p.x + "," + p.y + "," + q.x
}
console.log(f(0), f(3))
"#,
        r#"// in-place argument read after a module binding the argument changes
const log: string[] = []
let G = 0
function bump(): number { G = 5; log.push("bump"); return 1 }
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
}
function mk(n: number): P { return new P(G, n) }
function f(): string {
  const p = mk(bump())
  return p.x + "," + p.y
}
console.log(f(), log.join())
"#,
        r#"// an in-place argument that lands in callee position: a member keeps its receiver as `this`
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  apply(fn: (n: number) => number): number { return fn(this.x) }
}
function mapX(p: P, fn: (n: number) => number): P { return new P(fn(p.x), p.y) }
const o = { k: 2, f(this: any, n: number): number { return this === undefined ? -1 : n * this.k } }
function f(): string {
  const p = new P(3, 4)
  const a = p.apply(o.f)
  const q = mapX(p, o.f)
  return a + "," + q.x + "," + q.y
}
console.log(f())
"#,
        r#"// switch: an empty case with a side-effect test falling into default
const log: string[] = []
function tick(): number { log.push("tick"); return 7 }
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  pick(k: number): number {
    switch (k) {
      case 1: return this.x
      case tick():
      default: return this.y
    }
  }
}
function f(k: number): string {
  const p = new P(1, 2)
  return String(p.pick(k))
}
console.log(f(5), f(1), f(7), log.join())
"#,
        r#"// switch on a parameter the case tests assign
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  sel(n: number): number {
    switch (n) {
      case (n = 5, 1): return this.x
      case 5: return this.y
    }
    return n
  }
}
function f(n: number): string {
  const p = new P(10, 20)
  return String(p.sel(n))
}
console.log(f(7), f(1), f(5))
"#,
        r#"// a test decided from the argument's kind after the body reassigned the parameter
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  m(a: number | undefined): number {
    if (a! < 0) a = undefined
    return a === undefined ? this.x : a
  }
  n(a: number | number[]): number {
    if (a === 0) a = [7]
    if (typeof a === "number") return a + this.y
    return a[0]
  }
}
function f(k: number): string {
  const p = new P(10, 20)
  return String(p.m(k)) + "," + String(p.n(k))
}
console.log(f(-1), f(0), f(3))
"#,
        r#"// sealed tuple written through a destructuring target
const T = [1, 2, 3]
function g(): string {
  [T[0]] = [9]
  const a = T.slice()
  return a[0] + "," + a[1] + "," + a[2]
}
console.log(g())
"#,
        r#"// sealed tuple written by for-of head / object pattern
const T = [1, 2, 3]
function g(): string {
  for (T[1] of [7]) {}
  ;({ k: T[2] } = { k: 8 })
  const a = T.slice()
  return a[0] + "," + a[1] + "," + a[2]
}
console.log(g())
"#,
        r#"// sealed tuple element deleted
const T = [1, 2, 3]
function g(): string {
  delete (T as any)[0]
  const a = T.slice()
  return String(a[0]) + "," + a[1]
}
console.log(g())
"#,
        r#"// a parameter the body assigns, at a call that starts its statement
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  dbl(a: number): number { a = a * 2; return a + this.x }
  cl(a: number): number { if (a < 0) a = 0; return a + this.x }
}
function f(k: number): string {
  const p = new P(10, 20)
  const r = p.dbl(-1)
  const s = p.cl(-5)
  return r + "," + s
}
console.log(f(3))
"#,
        r#"// a body's local passed to an inlined call whose later argument assigns it
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  add2(a: number, b: number): number { return a * 10 + b }
  m(): number { let t = this.x; return this.add2(t, (t = 5, 1)) }
  k(a: number): number { return this.add2(a, (a = 7, 2)) }
}
function f(): string {
  const p = new P(1, 2)
  return p.m() + "," + p.k(3)
}
console.log(f())
"#,
        r#"// default parameter before an argument with effects (default runs code)
const log: string[] = []
function d(): number { log.push("default"); return 1 }
function e(): number { log.push("arg2"); return 2 }
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  m(a: number = d(), b: number): P { return new P(a + this.x, b + this.y) }
}
function f(u: number | undefined): string {
  const p = new P(1, 2)
  const q = p.m(u, e())
  return q.x + "," + q.y + " " + log.join()
}
console.log(f(undefined))
"#,
        r#"// null receiver: the field read is on a branch not taken
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  m(a: number): number { if (a > 0) return a; return this.x }
}
function f(p: P, a: number): string {
  try { return String(p.m(a)) } catch (e) { return "E " + (e as any).constructor.name }
}
console.log(f(new P(1, 2), 3), f(null as any, 3), f(null as any, -1))
"#,
        r#"// null receiver: the same in a straight-line body (pre-existing form)
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  m(a: number): number { return a > 0 ? a : this.x }
  n(a: number): number { return a * 2 }
}
function f(p: P, a: number): string {
  try { return String(p.m(a)) } catch (e) { return "E " + (e as any).constructor.name }
}
function g(p: P, a: number): string {
  try { return String(p.n(a)) } catch (e) { return "E " + (e as any).constructor.name }
}
console.log(f(new P(1, 2), 3), f(null as any, 3), g(null as any, 3))
"#,
        r#"// null receiver: the field read only in a test decided by kinds
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  m(a: number): number { if (typeof this.x === "number") return a; return -1 }
}
function f(p: P, a: number): string {
  try { return String(p.m(a)) } catch (e) { return "E " + (e as any).constructor.name }
}
console.log(f(new P(1, 2), 3), f(null as any, 3))
"#,
        r#"// null receiver: effects of the inlined body before its first field read
const log: string[] = []
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  loopy(n: number): number {
    let s = 0
    while (s < n) { log.push("loop"); s++ }
    return s + this.x
  }
  line(n: number): number { log.push("line"); return n + this.x }
}
function f(p: P): string {
  try { const r = p.loopy(2); return String(r) } catch (e) { return "E " + (e as any).constructor.name }
}
function g(p: P): string {
  try { const r = p.line(2); return String(r) } catch (e) { return "E " + (e as any).constructor.name }
}
console.log(f(null as any), g(null as any), log.join())
"#,
        r#"// hoisted statements run before a template literal converts an earlier substitution
const log: string[] = []
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  loopy(n: number): number {
    let s = 0
    while (s < n) { log.push("loop"); s++ }
    return s + this.x
  }
}
function f(o: object): string {
  const p = new P(1, 2)
  const r = `${o}${p.loopy(1)}`
  return r
}
console.log(f({ toString() { log.push("ts"); return "o" } }), log.join())
"#,
        r#"// template literal: a temp of a straight-line body hoisted past an earlier substitution's ToString
const log: string[] = []
function mk(n: number): number { log.push("mk"); return n }
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
  twice(n: number): number { return n * n + n + this.x }
}
function f(o: object): string {
  const p = new P(1, 2)
  return `${o}${p.twice(mk(3))}`
}
console.log(f({ toString() { log.push("ts"); return "o" } }), log.join())
"#,
        r#"// field written through a destructuring target
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
}
function f(k: number): string {
  const v = new P(k, 2)
  ;[v.x, v.y] = [v.y, v.x]
  const a = [k, 5, 6]
  ;[a[0], a[2]] = [a[2], a[0]]
  return v.x + "," + v.y + "," + a[0] + "," + a[2]
}
console.log(f(1))
"#,
        r#"// a function declaration before the object reads it (hoisted, called after)
class P implements Struct {
  x: f64; y: f64
  constructor(x: number, y: number) { this.x = x; this.y = y }
}
function f(k: number): string {
  function g(): number { return d.x + d.y }
  const d = new P(k, 2)
  d.x = 5
  return g() + "," + d.x
}
console.log(f(1))
"#,
    ];
    for main in CASES {
        exact(main);
    }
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

#[test]
fn a_small_function_is_inlined_where_no_struct_is_concerned() {
    // `clamp`, `mix` and `half` are expressions of a few nodes: their calls in a function's body
    // are written out, each argument evaluated once, in order.
    let main = format!(
        "{PRINT}let n = 0\nconst next = (): number => ++n\n\
const clamp = (v: number, lo: number, hi: number): number => (v < lo ? lo : v > hi ? hi : v)\n\
function mix(a: number, b: number, t: number): number {{ return a + (b - a) * t }}\n\
const half = (v: number): number => v * 0.5\n\
function f(k: number): string {{\n  const a = clamp(k * 3, 0, 4)\n  const b = mix(next(), next(), half(k))\n  return [a, b, clamp(next(), next(), next())].map(P).join()\n}}\n\
console.log(f(1), f(-1), f(2.5), n)\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    assert!(!f.contains("clamp(") && !f.contains("mix(") && !f.contains("half("), "the calls are written out:\n{f}");
    assert!(!f.contains("next("), "`next` is written out too:\n{f}");
    assert_eq!(f.matches("++n").count(), 5, "each argument is evaluated once:\n{f}");
}

#[test]
fn a_function_that_is_no_small_expression_stays_a_call() {
    // A `throw` before the result, a loop, a body past the size, a recursion and a binding that
    // is assigned stay calls; so does a small function's call in the module's own statements.
    let main = format!(
        "{PRINT}const fail = (m: string): never => {{ throw new Error(m) }}\n\
function total(n: number): number {{ let s = 0; for (let i = 0; i < n; i++) s += i; return s }}\n\
const wide = (a: number, b: number): number => a * a + b * b + a * b + (a - b) * (a + b) + a / (b + 1) + b / (a + 1) + (a > b ? a : b) + (a < b ? a : b)\n\
const down = (n: number): number => (n <= 0 ? 0 : 1 + down(n - 1))\n\
let swap = (v: number): number => v + 1\n\
const small = (v: number): number => v + 2\n\
function f(k: number): string {{\n  let e = \"\"\n  try {{ if (k < 0) fail(\"neg\") }} catch (x) {{ e = (x as Error).message }}\n  return [total(k), wide(k, 2), down(k), swap(k)].map(P).join() + e\n}}\n\
console.log(f(3), f(-1), small(1))\nswap = (v) => v * 10\nconsole.log(f(2))\n"
    );
    let code = exact(&main);
    let f = function(&code, "f");
    for call in ["fail(", "total(", "wide(", "down(", "swap("] {
        assert!(f.contains(call), "{call} stays a call:\n{f}");
    }
    assert!(code.contains("small(1)"), "a call in the module's statements stays:\n{code}");
}
