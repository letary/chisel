//! Compile-time evaluation (`chisel_core::comptime`) with the engine as its evaluator
//! (`chisel_tsundere::comptime`): what folds and what stays a call, every kind of value written
//! back and every kind refused, the errors with their places, the world a build does not have,
//! the limits, the wrapper gone and the code only it needed dropped. Every program that builds is
//! run on node with the evaluation and without it (readable and minified), and prints the same.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::comptime::Options;
use chisel_core::{Format, Hooks, Input, Output};

/// The SDK's side: the marker, a struct class (its marker and `f64` resolved as the SDK's are) and
/// a `comptime` declaration in an SDK module.
const COMPTIME: &str = "const emitSymbol: unique symbol = Symbol(\"comptime.emit\");\nexport const comptime = Object.assign(<F,>(f: F): F => f, { emit: emitSymbol } as { readonly emit: typeof emitSymbol });\n";
const TYPED: &str = "export type f64 = number;\nexport type i32 = number;\nexport function f64(x: number): number { return +x; }\nexport function i32(x: number): number { return x | 0; }\nexport interface Struct {}\n";
const VEC: &str = "import type { f64, Struct } from \"./typed\";\n\
export class Vec2 implements Struct {\n  x: f64 = 0;\n  y: f64 = 0;\n  constructor(x = 0, y = 0) { this.x = x; this.y = y; }\n\
  add(o: Vec2): Vec2 { return new Vec2(this.x + o.x, this.y + o.y); }\n  len(): number { return Math.hypot(this.x, this.y); }\n}\n\
export const polar = comptime((r: number, a: number): Vec2 => new Vec2(r * Math.cos(a), r * Math.sin(a)));\n";
/// A builder of the particle curves' kind: mutable, validating, its payload behind `[comptime.emit]`.
const CURVE: &str = "export class Curve {\n  stops: number[] = [];\n  constructor(public base: number) {}\n\
  via(t: number, v: number): this {\n    if (!(t >= 0 && t <= 1)) throw new RangeError(\"curve(): stop t=\" + t + \" is outside 0..1\");\n    this.stops.push(t, v);\n    return this;\n  }\n\
  fade(k = 0.15): this { return this.via(0, 0).via(k, 1).via(1, 0); }\n\
  get data(): Float32Array { return new Float32Array([this.base, ...this.stops]); }\n\
  [comptime.emit]() { return { data: this.data }; }\n}\n\
export const curve = comptime((base = 1): Curve => new Curve(base));\n";
const INJECT: &str = "export { comptime } from \"./comptime\";\nexport { f64, i32, type Struct } from \"./typed\";\nexport { Vec2, polar } from \"./vec\";\nexport { Curve, curve } from \"./curve\";\n";

fn files(main: &str, extra: &[(&str, &str)]) -> HashMap<String, String> {
    let mut f: HashMap<String, String> = [("/main.ts", main), ("/sdk/comptime.ts", COMPTIME), ("/sdk/typed.ts", TYPED), ("/sdk/vec.ts", VEC), ("/sdk/curve.ts", CURVE), ("/sdk/inject.ts", INJECT)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    for (k, v) in extra {
        f.insert(k.to_string(), v.to_string());
    }
    f
}

fn input(files: HashMap<String, String>, minify: bool, comptime: Options) -> Input {
    Input {
        files,
        entry: "/main.ts".into(),
        scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify,
        fuse: true,
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false,
        flatten_ui: false,
        vocab: None,
        names: None,
        comptime,
        host: None,
    }
}

/// The bundle with the evaluator (`chisel_tsundere::bundle`: the back end's check and evaluator).
fn with(files: HashMap<String, String>, minify: bool, options: Options) -> Output {
    chisel_tsundere::bundle(input(files, minify, options), false).0
}

/// The bundle without it: what a chisel without the engine makes.
fn without(files: HashMap<String, String>, minify: bool) -> Output {
    chisel_core::bundle(input(files, minify, Options::default()), Hooks::default())
}

fn node(code: &str) -> Option<String> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!("chisel-comptime-{}-{}.mjs", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, code).unwrap();
    let out = Command::new("node").arg(&path).output();
    let _ = std::fs::remove_file(&path);
    let out = out.ok()?;
    assert!(out.status.success(), "node failed: {}\n{code}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8(out.stdout).unwrap())
}

/// The program built with the evaluation (readable, returned) after it is checked to print, readable
/// and minified, what it prints built without it.
fn exact_with(main: &str, extra: &[(&str, &str)]) -> (String, Vec<String>) {
    let plain = without(files(main, extra), false);
    assert!(plain.error.is_none(), "{:?}", plain.error);
    let folded = with(files(main, extra), false, Options::default());
    assert!(folded.error.is_none(), "{:?}", folded.error);
    let folded_min = with(files(main, extra), true, Options::default());
    assert!(folded_min.error.is_none(), "{:?}", folded_min.error);
    let plain_min = without(files(main, extra), true);
    match node(&plain.code) {
        Some(want) => {
            assert_eq!(node(&plain_min.code).unwrap(), want, "without, minified:\n{}", plain_min.code);
            assert_eq!(node(&folded.code).unwrap(), want, "readable:\n{}", folded.code);
            assert_eq!(node(&folded_min.code).unwrap(), want, "minified:\n{}", folded_min.code);
        }
        None => eprintln!("node is not on the PATH: the runs are skipped"),
    }
    (folded.code, folded.diagnostics)
}

fn exact(main: &str) -> String {
    exact_with(main, &[]).0
}

/// The error of a build that fails.
fn error(main: &str, extra: &[(&str, &str)], options: Options) -> String {
    let out = with(files(main, extra), false, options);
    out.error.unwrap_or_else(|| panic!("the build must fail:\n{}", out.code))
}

const HEX: &str = "const hex = comptime((s: string): number[] => { const n = parseInt(s.slice(1), 16); return [(n >> 16) & 255, (n >> 8) & 255, n & 255]; });\n";

#[test]
fn every_constant_argument_kind_folds() {
    let main = format!(
        "{HEX}const sum = comptime((...xs: unknown[]): string => JSON.stringify(xs));\n\
enum Mode {{ A = 1, B = 7 }}\nenum Name {{ X = \"ex\" }}\n\
const K = 3, S = \"s\", O = {{ a: [1, 2], b: {{ c: null }} }};\nconst RED = hex(\"#ff0000\");\n\
function f() {{\n  const local = 4;\n  return sum(1, -2.5, \"x\", true, false, null, undefined, NaN, -Infinity, `t`, `a${{K}}b`, [1, [2]], {{ k: 1, \"q-r\": [S] }},\n    K, local, O, RED, Mode.B, Name.X, 2 * Math.PI, -K, !true, K > 2 ? \"y\" : \"n\", Number.EPSILON, {{ K }});\n}}\n\
console.log(f(), RED);\n"
    );
    let code = exact(&main);
    // Every call folded: the functions only they needed are gone.
    assert!(!code.contains("JSON.stringify") && !code.contains("parseInt"), "{code}");
}

/// A value a `comptime` call folds to is a literal where a host member the table marks `args` is
/// called (chisel's docs/host-imports.md, "Constant arguments"): one of its constants. Not folded (no
/// evaluation), the argument is a call, no constant.
#[test]
fn a_folded_value_is_a_constant_argument_of_a_marked_host_member() {
    let main = "import { local } from \"host:fetch\";\nconst lod = comptime((n: number): string => \"lod\" + n + \".glb\");\nconsole.log(local(lod(2)));\n";
    let host: chisel_core::host::Host = serde_json::from_value(serde_json::json!({ "bridges": { "fetch": { "global": "_creatorFetch", "min": 1, "members": { "local": { "args": true } } } } })).unwrap();
    let report = |evaluate: bool| {
        let mut i = input(files(main, &[]), false, Options { evaluate, ..Default::default() });
        i.host = Some(host.clone());
        let out = chisel_tsundere::bundle(i, false).0;
        assert!(out.error.is_none(), "{:?}", out.error);
        serde_json::to_value(&out.host["fetch"].args["local"]).unwrap()
    };
    assert_eq!(report(true), serde_json::json!({ "calls": [["lod2.glb"]] }));
    assert_eq!(report(false), serde_json::json!({ "calls": [], "dynamic": true }));
}

#[test]
fn an_argument_that_is_not_constant_leaves_an_ordinary_call() {
    let main = format!(
        "{HEX}const id = comptime((x: unknown): string => String(x));\n\
let L = 1;\nfunction f(p: string, ...rest: string[]) {{\n\
  const fresh = [p];\n\
  return [hex(p), id(L), id(fresh), id(rest), id(Math.max(1, 2)), id(/a/), id({{ m() {{ return 1; }} }}), id(() => 1), id(...rest), id(this as unknown), id(new Date(0))];\n}}\n\
console.log(f(\"#00ff00\", \"a\").join(\"|\"));\n"
    );
    let code = exact(&main);
    assert!(code.contains("parseInt") && code.contains("String(x)"), "{code}");
    // Not one of them was evaluated: no value of theirs was hoisted.
    assert!(!code.contains("__chisel_ct"), "{code}");
}

#[test]
fn a_chain_is_one_evaluation_or_none() {
    let main = "const speed = Math.max(0.3, 0);\n\
const a = curve(0.3).fade(0.15);\nconst b = curve(0.3).via(0, 1).via(1, 0).data.length;\n\
const c = curve(speed).fade(0.15);\nconst d = curve(0.3).via(speed, 1);\n\
console.log(Array.from(a.data).join(), b, Array.from(c.data).join(), Array.from(d.data).join());\n";
    let code = exact(main);
    // `a` is its payload; `b` a number; `c` and `d` whole chains at run time (no `{ data }.via(…)`).
    assert!(code.contains("const a = {\n    data: new Float32Array([") && code.contains("const b = 5;"), "{code}");
    assert!(code.contains("curve(speed).fade(0.15)") && code.contains("curve(0.3).via(speed, 1)"), "{code}");
}

#[test]
fn every_kind_of_value_is_written_exactly() {
    let main = "const v = comptime((k: string): unknown => ({\n\
  nan: NaN, negZero: -0, inf: Infinity, ninf: -Infinity, big: 1e300, tiny: 5e-324, s: \"q\\\"'\\n\\u00e9\\u{1F600}\", t: true, n: null, u: undefined,\n\
  nested: [[1, [2, [3]]], { a: { b: {} } }], [\"__proto__\"]: 7, \"a-b\": 1, 2: \"two\",\n\
  f32: new Float32Array([0.1, -0, 3.5e38, NaN]), f64: new Float64Array([0.1, -0]), i8: new Int8Array([-128, 127]), u8: new Uint8Array([255]),\n\
  c8: new Uint8ClampedArray([300]), i16: new Int16Array([-32768]), u16: new Uint16Array([65535]), i32: new Int32Array([-2147483648]), u32: new Uint32Array([4294967295]),\n\
  buf: new Uint8Array([1, 2, 3]).buffer, k,\n}));\n\
const x = v(\"key\") as any;\n\
const show = (o: any): string => JSON.stringify(o, (_k, w) => typeof w === \"number\" ? (Object.is(w, -0) ? \"-0\" : String(w)) : w instanceof ArrayBuffer ? Array.from(new Uint8Array(w)) : ArrayBuffer.isView(w) ? w.constructor.name + \":\" + Array.from(w as any).map((e: any) => Object.is(e, -0) ? \"-0\" : String(e)).join() : w === undefined ? \"undef\" : w);\n\
console.log(show(x), Object.getPrototypeOf(x) === Object.prototype, Object.keys(x).join());\n";
    let code = exact(main);
    assert!(code.contains("[\"__proto__\"]: 7") && code.contains("new Uint8Array([\n        1,\n        2,\n        3\n    ]).buffer"), "{code}");
}

#[test]
fn a_struct_instance_is_built_by_its_constructor() {
    let main = "const TAU = 2 * Math.PI;\nfunction step(k: number) {\n  const north = polar(1, TAU / 4), east = polar(1, 0);\n  return north.add(east).len() * k + polar(2, 7).x;\n}\nconsole.log(step(2), polar(3, 0).y + new Vec2(1, 1).y);\n";
    let code = exact(main);
    assert!(code.contains("new Vec2(1, 0)") && code.contains("new Vec2(6.123233995736766e-17, 1)"), "{code}");
    // Every call folded: the function went with them (the class stays: its `new` is the value).
    assert!(!code.contains("Math.cos"), "{code}");
}

#[test]
fn an_emitted_instance_is_its_data() {
    let main = "console.log(Array.from(curve(2).via(0.5, 1).data).join(), curve(1).fade().data.length);\n";
    let code = exact(main);
    // Nothing of the builder ships: not the class, not the marker, not the emit method.
    assert!(!code.contains("class Curve") && !code.contains("Symbol(") && !code.contains("comptime"), "{code}");
}

#[test]
fn each_value_that_cannot_be_written_is_an_error_saying_which() {
    let main = "const fn = comptime(() => () => 1);\nconst sym = comptime(() => Symbol(\"x\"));\nconst map = comptime(() => new Map());\n\
class Plain { a = 1 }\nconst inst = comptime(() => new Plain());\nconst cyc = comptime(() => { const o: any = { a: [] }; o.a.push(o); return o; });\n\
const deep = comptime(() => ({ x: [1, { y: () => 2 }] }));\n\
console.log(fn(), sym(), map(), inst(), cyc(), deep());\n";
    let e = error(main, &[], Options::default());
    let lines: Vec<&str> = e.lines().collect();
    assert_eq!(lines.len(), 6, "{e}");
    assert!(lines[0].starts_with("/main.ts:8:13: comptime: fn(): the value cannot be written: a function, at the value"), "{e}");
    assert!(lines[1].contains("sym(): the value cannot be written: a symbol"), "{e}");
    assert!(lines[2].contains("map(): the value cannot be written: an instance of `Map`"), "{e}");
    assert!(lines[3].contains("inst(): the value cannot be written: an instance of `Plain`") && lines[3].contains("[comptime.emit]()"), "{e}");
    assert!(lines[4].contains("cyc(): the value cannot be written: a cyclic structure"), "{e}");
    assert!(lines[5].contains("deep(): the value cannot be written: a function, at the value.x[1].y"), "{e}");
}

#[test]
fn a_value_is_hoisted_once_a_module_and_primitives_stay_in_place() {
    let main = format!(
        "{HEX}function a() {{ return hex(\"#010203\"); }}\nfunction b() {{ return hex(\"#010203\"); }}\nfunction c() {{ return [hex(\"#040506\"), hex(\"#010203\")[0], hex(\"#ff0000\").length]; }}\n\
const TOP = hex(\"#070809\");\nconsole.log(a(), b(), c(), TOP);\n"
    );
    let code = exact(&main);
    // One binding per distinct value: `#010203` and `#040506`; a module's `const` holds its own.
    assert_eq!(code.matches("const __chisel_ct").count(), 2, "{code}");
    assert!(code.contains("const TOP = [\n    7,\n    8,\n    9\n];"), "{code}");
    assert!(code.contains("1,") && code.contains("3\n"), "{code}");
}

#[test]
fn an_exception_is_an_error_at_the_call_with_where_it_was_thrown() {
    let main = "const ok = curve(0.5).via(0.5, 1);\nconsole.log(ok, curve(0.3).via(1.5, 1));\n";
    let e = error(main, &[], Options::default());
    assert_eq!(e, "/main.ts:2:17: comptime: curve(0.3).via(1.5, 1): threw RangeError: curve(): stop t=1.5 is outside 0..1 (at /sdk/curve.ts:5:30)", "{e}");
}

#[test]
fn the_world_a_build_does_not_have_is_an_error_where_it_is_reached() {
    let main = "const r = comptime(() => Math.random());\nconst n = comptime(() => Date.now());\nconst d = comptime(() => new Date().getTime());\n\
const z = comptime(() => new Date(2024, 0, 1).getTime());\nconst h = comptime(() => new Date(0).getHours());\nconst u = comptime(() => new Date(\"2024-01-02T03:04:05Z\").getTime() + new Date(0).getUTCHours());\n\
console.log(r(), n(), d(), z(), h(), u());\n";
    let e = error(main, &[], Options::default());
    let lines: Vec<&str> = e.lines().collect();
    assert_eq!(lines.len(), 5, "{e}");
    assert!(lines[0].contains("r(): Math.random() is not there at build") && lines[0].ends_with("(reached at /main.ts:1:26)"), "{e}");
    assert!(lines[1].contains("n(): Date.now() is not there at build"), "{e}");
    assert!(lines[2].contains("d(): new Date() is not there at build"), "{e}");
    assert!(lines[3].contains("z(): new Date(year, month, …), of the local time zone,"), "{e}");
    assert!(lines[4].contains("h(): Date.prototype.getHours(), of the local time zone,"), "{e}");
    // UTC is the same everywhere: `u` folds.
    let ok = with(files("const u = comptime(() => new Date(\"2024-01-02T03:04:05Z\").getTime() + new Date(0).getUTCHours());\nconsole.log(u());\n", &[]), false, Options::default());
    assert!(ok.code.contains("console.log(1704164645000)"), "{:?} {}", ok.error, ok.code);
}

#[test]
fn the_time_limit_stops_a_loop_even_one_that_catches() {
    let main = "const spin = comptime(() => { for (;;) {} });\n\
const stubborn = comptime(() => { let n = 0; for (;;) { try { for (;;) n++; } catch (e) { n--; } } });\n\
const deep = comptime((): number => { const f = (k: number): number => k <= 0 ? 0 : f(k - 1) + f(k - 1); return f(60); });\n\
console.log(spin(), stubborn(), deep());\n";
    let options = Options { time_ms: 150, ..Default::default() };
    let started = std::time::Instant::now();
    let e = error(main, &[], options);
    assert_eq!(e.lines().count(), 3, "{e}");
    assert!(e.lines().all(|l| l.ends_with("the evaluation ran past its time limit (150 ms)")), "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn the_memory_limit_stops_a_growing_heap() {
    let main = "const grow = comptime(() => { const a: object[] = []; for (;;) a.push({ x: a.length, y: [a.length] }); });\nconsole.log(grow());\n";
    let e = error(main, &[], Options { memory_mb: 32, ..Default::default() });
    assert!(e.ends_with("the evaluation took more memory than its limit (32 MB)"), "{e}");
}

#[test]
fn a_value_much_larger_than_its_call_is_refused_for_a_declaration_only() {
    let main = "const table = comptime((n: number): number[] => Array.from({ length: n }, (_, i) => Math.sin(i)));\n\
const now = comptime(() => Array.from({ length: 256 }, (_, i) => Math.sin(i)))();\n\
const big = table(256), small = table(4);
console.log(big.length, small.join(), now.length, table(256).length);\n";
    let (code, diagnostics) = exact_with(main, &[]);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(diagnostics[0].starts_with("/main.ts:3:13: comptime: table(256): its value is ") && diagnostics[0].contains("left a call"), "{diagnostics:?}");
    // `big` stays a call; `small`, `now` (the immediate form, whatever its size) and the length are values.
    assert!(code.contains("const big = table(256)") && !code.contains("table(4)") && code.contains("console.log(big.length, small.join(), now.length, 256)"), "{code}");
    // The immediate form's hard cap.
    let e = error(main, &[], Options { max_bytes: 1000, ..Default::default() });
    assert!(e.starts_with("/main.ts:2:13: comptime: comptime(() => Array.from(") && e.contains("more than the cap of 1000 bytes"), "{e}");
}

#[test]
fn a_module_that_touches_the_host_when_it_loads_names_the_global() {
    let native = "export const handle = _creatorThing.make(1);\nexport const make = comptime((n: number) => [handle, n]);\nexport const pure = comptime((n: number) => n * 2);\n";
    let main = "import { make, pure } from \"./native\";\nconsole.log(make(2), pure(3));\n";
    let e = error(main, &[("/native.ts", native)], Options::default());
    assert_eq!(e.lines().count(), 1, "{e}");
    assert!(e.starts_with("/main.ts:2:13: comptime: make(2): /native.ts reads `_creatorThing` when it loads, a global a build does not have"), "{e}");
    // The call that does not need the binding folds (the program that defines it alone).
    let main = "import { pure } from \"./native\";\nconsole.log(pure(3));\n";
    let out = with(files(main, &[("/native.ts", native)]), false, Options::default());
    assert!(out.error.is_none() && out.code.contains("console.log(6)"), "{:?}\n{}", out.error, out.code);
}

#[test]
fn the_wrapper_goes_and_so_does_what_only_folded_calls_needed() {
    let helper = "const table = [10, 20, 30];\nexport const pick = comptime((i: number) => table[i] * 2);\nexport function unused() { return pick(0); }\n";
    let main = "import { pick } from \"./helper\";\nconsole.log(pick(1), pick(2));\n";
    let out = with(files(main, &[("/helper.ts", helper)]), false, Options::default());
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.code, "console.log(40, 60);\n");
    // A call that stays keeps the function, the wrapper gone.
    let main = "import { pick } from \"./helper\";\nconsole.log(pick(1), pick(Math.floor(2.5)));\n";
    let code = exact_with(main, &[("/helper.ts", helper)]).0;
    assert!(code.contains("const pick = (i)=>table[i] * 2;") && !code.contains("comptime"), "{code}");
}

#[test]
fn without_the_evaluator_nothing_folds_and_the_program_is_the_same() {
    let main = format!("{HEX}const now = comptime(() => hex(\"#102030\"))();\nconsole.log(hex(\"#ff0000\"), now, Array.from(curve(1).fade().data).join());\n");
    let plain = without(files(&main, &[]), false);
    assert!(plain.error.is_none() && plain.diagnostics.is_empty(), "{:?}", plain.error);
    // (The call in the arrow is written out, as any small function's is: `inline.rs`.)
    assert!(!plain.code.contains("comptime") && !plain.code.contains("__chisel_ct") && plain.code.contains("hex(\"#ff0000\")") && plain.code.contains("\"#102030\""), "{}", plain.code);
    // The emit method is build-only: gone either way.
    assert!(!plain.code.contains("emit"), "{}", plain.code);
    // Switched off by the request: the same.
    let off = with(files(&main, &[]), false, Options { evaluate: false, ..Default::default() });
    assert_eq!(off.code, plain.code);
    exact(&main);
}

#[test]
fn nested_evaluations_and_values_as_arguments() {
    let main = format!(
        "{HEX}const sum = comptime((c: number[]): number => c[0] + c[1] + c[2]);\nconst double = comptime((s: string): number => sum(hex(s)) * 2);\n\
const BASE = hex(\"#010101\");\nconsole.log(double(\"#0a0b0c\"), sum(BASE), sum(hex(\"#020202\")), comptime(() => double(\"#000001\"))());\n"
    );
    let code = exact(&main);
    assert!(code.contains("console.log(66, 3, 6, 2)"), "{code}");
}

#[test]
fn a_chain_that_continues_through_its_binding_stays_a_call() {
    let main = "const c = curve(1);\nc.via(0.5, 1);\nconst d = curve(2);\nconst e = curve(3);\n\
console.log(Array.from(c.data).join(), Array.from(d.data).join(), e.base);\n";
    let code = exact(main);
    // `c` is a builder the program goes on building, `e` one whose `base` it reads; `d` is data.
    assert!(code.contains("const c = curve(1);") && !code.contains("curve(2)") && code.contains("const e = curve(3);"), "{code}");
    let main = "const v = polar(1, 0);\nv.x = 5;\nconsole.log(v.x, polar(1, 0).x);\n";
    let code = exact(main);
    // `v` is written: a call (which the inliner then expands), not the shared value; the other folds.
    assert!(!code.contains("const v = new Vec2(1, 0)") && code.contains("v.x = 5") && code.contains("console.log(v.x, 1)"), "{code}");
}

#[test]
fn the_immediate_form_must_evaluate() {
    let main = "function f(n: number, k: number[]) {\n  const three = 3;\n  return comptime(() => n + three)() + comptime(() => k.length)();\n}\n\
class A { m() { return comptime(() => this)(); } }\nconsole.log(f(1, []), new A().m());\n";
    let e = error(main, &[], Options::default());
    let lines: Vec<&str> = e.lines().collect();
    assert_eq!(lines.len(), 3, "{e}");
    assert!(lines[0].starts_with("/main.ts:3:10: comptime: comptime(() => n + three)(): cannot be evaluated at build: it refers to `n`"), "{e}");
    assert!(lines[1].contains("it refers to `k`"), "{e}");
    assert!(lines[2].contains("it refers to `this`"), "{e}");
    // A constant local is written in; a chain with a link that is not constant runs on its value.
    let main = "function f(i: number) {\n  const three = 3;\n  return comptime(() => [three, 2 * three])()[i];\n}\nconsole.log(f(0), f(1));\n";
    let code = exact(main);
    assert!(code.contains("3,\n") && code.contains("6\n") && !code.contains("comptime"), "{code}");
}

#[test]
fn a_local_declaration_folds_when_what_it_closes_over_is_constant() {
    let main = "function f(x: number) {\n  const scale = 10;\n  const g = comptime((n: number) => n * scale);\n  const h = comptime((n: number) => n * x);\n  return [g(2), g(x), h(3)];\n}\nconsole.log(f(1).join(), f(2).join());\n";
    let code = exact(main);
    assert!(code.contains("20,") && code.contains("g(x)") && code.contains("h(3)"), "{code}");
}

#[test]
fn a_call_in_code_that_does_not_ship_is_not_evaluated() {
    let main = "const bad = comptime(() => { throw new Error(\"never\"); });\nfunction dead() { return bad() + comptime(() => { throw new Error(\"no\"); })(); }\nconsole.log(1);\n";
    let out = with(files(main, &[]), false, Options::default());
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.code, "console.log(1);\n");
}

#[test]
fn a_bundle_of_folded_calls_compiles_to_a_file_that_runs() {
    let main = format!("{HEX}console.log(hex(\"#abcdef\"), polar(1, 0).add(new Vec2(1, 1)).len(), Array.from(curve(1).fade().data).join());\n");
    let (out, file) = chisel_tsundere::bundle(input(files(&main, &[]), true, Options::default()), true);
    assert!(out.error.is_none(), "{:?}", out.error);
    let file = file.expect("the bytecode file");
    tsundere_vm::file::verify(&file).unwrap();
}
