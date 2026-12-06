//! Integration tests for the chisel bundler. Grows with each milestone.

use std::collections::HashMap;

use chisel_core::{Format, Input};
use common::bundle;

use crate::common;

/// Bundle a set of files. `entry` defaults to `/main.ts`.
fn run(files: &[(&str, &str)], minify: bool) -> chisel_core::Output {
    let files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None })
}

fn ok(files: &[(&str, &str)]) -> String {
    let out = run(files, false);
    assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
    out.code
}

// ---- M0: parse → strip → codegen --------------------------------------------------------------

#[test]
fn m0_strips_types() {
    let code = ok(&[(
        "/main.ts",
        "const x: number = 1\ninterface I { a: string }\ntype T = I\nfunction f(p: I): number { return p.a.length }\nconsole.log(x, f({ a: 'hi' }))",
    )]);
    assert!(!code.contains("interface"), "interface not stripped:\n{code}");
    assert!(!code.contains(": number"), "type annotation not stripped:\n{code}");
    assert!(!code.contains("type T"), "type alias not stripped:\n{code}");
    assert!(code.contains("console.log"), "runtime code missing:\n{code}");
}

#[test]
fn m0_minify() {
    let out = run(&[("/main.ts", "const a: number = 1 + 2\nconsole.log(a)")], true);
    assert!(out.error.is_none());
    assert!(!out.code.contains('\n'), "minified output should be one line:\n{}", out.code);
}

// The compressor gets a tree without parentheses (emit.rs `paren_remover`). A parenthesised arrow —
// what `(…) as any` leaves — was not seen as a function by swc's sequence merger, which moved an
// inlined function's argument into that arrow's body: `(e = () => this)().put(a)`. Every other closure
// of the body read `e` unset until the first one ran (`set.append` threw "not a function" — the SDK's
// `screen.widgets.append`). The argument must be bound before the closures are made.
#[test]
fn minify_binds_an_inlined_functions_argument_outside_its_closures() {
    let src = r#"
type Host = { put(items: unknown[]): void, add(items: unknown[]): void }
const makeSet = <O>(owner: O, host: () => Host) => {
  const set = ((...args: unknown[]) => { host().put(args); return owner }) as any
  set.append = (...items: unknown[]) => { host().add(items) }
  set.remove = (...items: unknown[]) => { host().add(items) }
  return set
}
class Screen {
  private _set?: any
  get widgets() {
    if (!this._set) this._set = makeSet(this, () => this)
    return this._set
  }
  put(items: unknown[]) { console.log("put " + items.length) }
  add(items: unknown[]) { console.log("add " + items.length) }
}
new Screen().widgets.append(1)
"#;
    let out = run(&[("/main.ts", src)], true);
    assert!(out.error.is_none());
    // never an assignment made inside the first closure, called on the spot
    assert!(!out.code.contains("=()=>this)()"), "an argument bound inside a closure:\n{}", out.code);
    // the function is still flattened into its one caller: no call with the host closure as an argument
    assert!(!out.code.contains("(this,()=>this)"), "the once-called function was not inlined:\n{}", out.code);
}

// The same with nothing around it: the smallest input that showed it.
#[test]
fn minify_does_not_merge_an_assignment_into_a_parenthesised_arrow() {
    let src = r#"
const mk = (h: any) => { const s: any = (() => h()); s.b = () => h(); return s }
function go(o: any) { return mk(() => o) }
console.log("add " + go(1).b())
"#;
    let out = run(&[("/main.ts", src)], true);
    assert!(out.error.is_none());
    assert!(!out.code.contains("=()=>1)()"), "an argument bound inside a closure:\n{}", out.code);
}

// ---- M1: linking, injection, whole-decl DCE ---------------------------------------------------

fn run_inject(files: &[(&str, &str)], inject: &[&str]) -> chisel_core::Output {
    let files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    bundle(Input {
        files,
        entry: "/main.ts".into(), scan: false,
        inject: inject.iter().map(|s| s.to_string()).collect(),
        format: Format::Esm,
        minify: false,
        fuse: false,
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None,
    })
}

fn ok_inject(files: &[(&str, &str)], inject: &[&str]) -> String {
    let out = run_inject(files, inject);
    assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
    out.code
}

#[test]
fn m1_links_relative_imports() {
    let code = ok(&[
        ("/main.ts", "import { greet, CONST } from './util'\nconsole.log(greet('world'), CONST)"),
        ("/util.ts", "export const CONST = 42\nexport function greet(name: string): string { return 'hi ' + name }"),
    ]);
    assert!(!code.contains("import"), "imports should be linked away:\n{code}");
    assert!(!code.contains("export"), "exports should be unwrapped:\n{code}");
    assert!(code.contains("function greet"), "linked fn missing:\n{code}");
    assert!(code.contains("console.log"), "entry side effect missing:\n{code}");
}

#[test]
fn m1_injects_sdk_and_dce_unused_decls() {
    let out = run_inject(
        &[
            ("/main.ts", "const v = new Vec(1).add(new Vec(2))\nconsole.log(v.x)"),
            ("/sdk/inject.ts", "export { Vec } from './vec'\nexport { Other } from './other'"),
            ("/sdk/vec.ts", "export class Vec { x: number\n  constructor(x: number) { this.x = x }\n  add(v: Vec): Vec { return new Vec(this.x + v.x) } }"),
            ("/sdk/other.ts", "export class Other { hello(): string { return 'unused' } }"),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
    let code = out.code;
    assert!(code.contains("class Vec"), "injected Vec should be linked:\n{code}");
    assert!(!code.contains("class Other"), "unused SDK class should be DCE'd:\n{code}");
    assert!(!code.contains("import"), "no imports should remain:\n{code}");
    assert!(code.contains("new Vec("), "entry should construct Vec:\n{code}");
}

// ---- M2: method-granular DCE (statics) + transitive drop --------------------------------------

#[test]
fn m2_static_method_dce_is_transitive() {
    let out = run_inject(
        &[
            ("/main.ts", "const m = Mesh.box()\nconsole.log(m.g)"),
            ("/sdk/inject.ts", "export { Mesh } from './mesh'\nexport { Geometry } from './geometry'"),
            (
                "/sdk/mesh.ts",
                "import { Geometry } from './geometry'\nimport { fetchThing } from './net'\nexport class Mesh {\n  g: number\n  constructor(g: number) { this.g = g }\n  static box(): Mesh { return new Mesh(Geometry.box()) }\n  static sphere(): Mesh { return new Mesh(Geometry.sphere()) }\n  static load(): Mesh { return new Mesh(fetchThing()) }\n}",
            ),
            (
                "/sdk/geometry.ts",
                "export class Geometry {\n  static box(): number { return 8 }\n  static sphere(): number { return 64 }\n  static cylinder(): number { return 32 }\n}",
            ),
            ("/sdk/net.ts", "export function fetchThing(): number { return 999 }"),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "error: {:?}", out.error);
    let c = out.code;
    assert!(c.contains("static box"), "Mesh.box must survive:\n{c}");
    assert!(!c.contains("static sphere"), "unused Mesh.sphere/Geometry.sphere must be dropped:\n{c}");
    assert!(!c.contains("static load"), "unused Mesh.load must be dropped:\n{c}");
    assert!(!c.contains("static cylinder"), "unused Geometry.cylinder must be dropped:\n{c}");
    // The transitive win: fetchThing is only reachable via the (dropped) Mesh.load.
    assert!(!c.contains("fetchThing"), "fetchThing reachable only via dropped Mesh.load must vanish:\n{c}");
}

#[test]
fn m2_escaping_class_keeps_all_statics() {
    // If a class is referenced as a bare value, we can't prove a static is unused → keep them all.
    let out = run_inject(
        &[
            ("/main.ts", "const ctor = Mesh\nconsole.log(ctor.box(), ctor.sphere())"),
            ("/sdk/inject.ts", "export { Mesh } from './mesh'"),
            ("/sdk/mesh.ts", "export class Mesh {\n  static box(): number { return 1 }\n  static sphere(): number { return 2 }\n}"),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "error: {:?}", out.error);
    assert!(out.code.contains("static box") && out.code.contains("static sphere"), "escape must keep all statics:\n{}", out.code);
}

// ---- M3: instance-method DCE (presence-gating) ------------------------------------------------

#[test]
fn m3_instance_method_dce() {
    let out = run_inject(
        &[
            ("/main.ts", "const a = new Vec(3,4).add(new Vec(1,1))\nconsole.log(a.length())"),
            ("/sdk/inject.ts", "export { Vec } from './vec'"),
            (
                "/sdk/vec.ts",
                "export class Vec {\n  constructor(public x: number, public y: number) {}\n  add(v: Vec): Vec { return new Vec(this.x+v.x, this.y+v.y) }\n  length(): number { return Math.hypot(this.x, this.y) }\n  reflect(n: Vec): Vec { return new Vec(this.x, this.y) }\n  unusedDead(): number { return 1 }\n}",
            ),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "error: {:?}", out.error);
    let c = out.code;
    assert!(c.contains("add(v)") && c.contains("length()"), "used instance methods must survive:\n{c}");
    assert!(!c.contains("reflect"), "unused reflect must be dropped:\n{c}");
    assert!(!c.contains("unusedDead"), "unused method must be dropped:\n{c}");
}

#[test]
fn m3_super_member_call_keeps_the_method() {
    // `on` is reached ONLY through `super.on(…)` (no `x.on` anywhere): it must survive with its call.
    let out = run_inject(
        &[
            ("/main.ts", "const b = new Bar()\nconsole.log(b.count)"),
            ("/sdk/inject.ts", "export { Bar } from './bar'"),
            (
                "/sdk/bar.ts",
                "class Base {\n  count = 0\n  on(cb: () => void): this { this.count++; return this }\n  dead(): number { return 1 }\n}\nexport class Bar extends Base {\n  constructor() { super(); super.on(() => {}) }\n  override on(cb: () => void): this { return super.on(cb) }\n}",
            ),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "error: {:?}", out.error);
    let c = out.code;
    assert!(c.contains("super.on("), "the super call stays:\n{c}");
    assert!(c.contains("on(cb)"), "a method reached only through `super.on` must survive:\n{c}");
    assert!(!c.contains("dead"), "an unused method is still dropped:\n{c}");
}

#[test]
fn m3_numeric_index_does_not_keep_all_methods() {
    // `v[0]` is array indexing, not a dynamic method dispatch — it must NOT force keeping every method.
    let out = run_inject(
        &[
            ("/main.ts", "const r = read([5,6,7]); console.log(r)"),
            ("/sdk/inject.ts", "export { read } from './u'\nexport { Thing } from './u'"),
            (
                "/sdk/u.ts",
                "export function read(a: number[]): number { return a[0] + a[1] }\nexport class Thing {\n  used(): number { return 1 }\n  dead(): number { return 2 }\n}",
            ),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "error: {:?}", out.error);
    // Thing isn't referenced at all → whole class gone; the point is `read`'s `a[0]` didn't blow up DCE.
    assert!(!out.code.contains("class Thing"), "unreferenced class should be gone:\n{}", out.code);
    assert!(out.code.contains("function read"), "read must survive:\n{}", out.code);
}

// ---- M4: struct classes inlined (the math chain fusion's successor, `inline.rs`) -----------------

/// A Vec3 of the SDK's kind: a struct class (the free name `Struct`, as an SDK without an inject
/// entry for the marker writes it), its fields declared, its methods plain.
const STRUCT_VEC: &str = "export class Vec3 implements Struct {
  x: number
  y: number
  z: number
  constructor(x: number, y: number, z: number) { this.x = x; this.y = y; this.z = z }
  add(v: any): Vec3 { return new Vec3(this.x+v[0], this.y+v[1], this.z+v[2]) }
  plus(v: any): Vec3 { return new Vec3(this.x+v.x, this.y+v.y, this.z+v.z) }
  scale(s: number): Vec3 { return new Vec3(this.x*s, this.y*s, this.z*s) }
  dot(v: any): number { return this.x*v[0]+this.y*v[1]+this.z*v[2] }
  inner(v: any): number { return this.x*v.x+this.y*v.y+this.z*v.z }
  normalize(): Vec3 { const l = Math.hypot(this.x,this.y,this.z); return l===0 ? new Vec3(0,0,0) : new Vec3(this.x/l, this.y/l, this.z/l) }
}";

fn struct_bundle(main: &str) -> String {
    let files = [("/main.ts", main), ("/sdk/inject.ts", "export { Vec3 } from './vec'"), ("/sdk/vec.ts", STRUCT_VEC)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<HashMap<_, _>>();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec!["/sdk/inject.ts".into()], format: Format::Esm, minify: false, fuse: true, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    out.code
}

#[test]
fn m4_fusion_inlines_chain_and_dces_methods() {
    // A chain that ends in a number: every method inlined, every object replaced by its fields.
    let c = struct_bundle("function f(): number { return new Vec3(1,2,3).add([10,0,0]).scale(2).dot([1,0,0]) }
console.log(f())");
    assert!(!c.contains(".add("), "add call should be inlined:
{c}");
    assert!(!c.contains(".dot("), "dot call should be inlined:
{c}");
    assert!(!c.contains("new Vec3"), "no Vec3 should be allocated:
{c}");
    assert!(!c.contains("class Vec3"), "Vec3 class should be DCE'd after inlining:
{c}");
    assert!(c.contains("console.log"), "result still logged:
{c}");
}

#[test]
fn m4_fusion_variable_rooted_chain() {
    // Chains rooted at locals the fixpoint proves hold a Vec3 are inlined, at a module's top level
    // too (its temps are module bindings there; its objects stay: top-level code runs once).
    let c = struct_bundle("const a = new Vec3(1,2,3)
const b = new Vec3(4,5,6)
const r = a.plus(b).scale(2).inner(b)
console.log(r)");
    assert!(!c.contains(".plus(") && !c.contains(".scale(") && !c.contains(".inner("), "chain on typed vars should be inlined:
{c}");
    // `a` and `b` survive (their fields are read) but their methods are DCE'd after inlining.
    assert!(c.contains("new Vec3(1, 2, 3)"), "roots kept:
{c}");
    assert!(!c.contains("inner(v)"), "the methods are dropped:
{c}");
}

// ---- date chain fusion (single-scalar) --------------------------------------------------------

// A minimal `date()` SDK matching the real contract: a factory + immutable `DateValue` holding one
// scalar `t`, with the module-private `toMs`/`formatImpl`/`timeAgoImpl` the fuser lowers terminals to.
const DATE_SDK: &str = "\
const toMs = (v: any): number => v instanceof DateValue ? v.t : (typeof v === 'number' ? v : new Date(v).getTime())\n\
const formatImpl = (ms: number, p: string, l?: any): string => new Date(ms).toISOString() + p\n\
const timeAgoImpl = (ms: number, l: any, now: number): string => (now - ms) + 'ago'\n\
const MS: any = { day: 86400000, hour: 3600000, minute: 60000 }\n\
export class DateValue {\n\
  constructor(public t: number) {}\n\
  format(p = 'D', l?: any): string { return formatImpl(this.t, p, l) }\n\
  timeAgo(l?: any, now = Date.now()): string { return timeAgoImpl(this.t, l, toMs(now)) }\n\
  add(n: number, u: string): DateValue { const ms = MS[u]; if (ms !== undefined) return new DateValue(this.t + n * ms); const d = new Date(this.t); d.setMonth(d.getMonth() + n); return new DateValue(d.getTime()) }\n\
  subtract(n: number, u: string): DateValue { return this.add(-n, u) }\n\
  diff(o: any, u = 'ms'): number { return Math.trunc((this.t - toMs(o)) / (MS[u] || 1)) }\n\
  isBefore(o: any): boolean { return this.t < toMs(o) }\n\
  valueOf(): number { return this.t }\n\
}\n\
export const date = (v: any = Date.now()): DateValue => new DateValue(toMs(v))\n";

fn fuse_date_bundle(main: &str) -> String {
    let files = [("/main.ts", main), ("/sdk/inject.ts", "export { date } from './date'"), ("/sdk/date.ts", DATE_SDK)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<HashMap<_, _>>();
    let out = bundle(Input {
        files,
        entry: "/main.ts".into(), scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify: false,
        fuse: true,
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None,
    });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    out.code
}

#[test]
fn date_fusion_lowers_chain_to_free_function() {
    // `date(x).add(1,'day').subtract(30,'minute').format('D')` → `formatImpl(toMs(x) + … - …, 'D')`.
    let c = fuse_date_bundle("const r = date(1e12).add(1,'day').subtract(30,'minute').format('D')\nconsole.log(r)");
    assert!(!c.contains(".add("), "add fused away:\n{c}");
    assert!(!c.contains(".subtract("), "subtract fused away:\n{c}");
    assert!(!c.contains(".format("), "format fused to formatImpl:\n{c}");
    assert!(c.contains("formatImpl("), "terminal lowered to the free function:\n{c}");
    assert!(!c.contains("new DateValue"), "no wrapper allocated for a string terminal:\n{c}");
    // The linear-unit constants are inlined as scalar math.
    assert!(c.contains("86400000") && c.contains("60000"), "unit math inlined:\n{c}");
}

#[test]
fn date_fusion_scalar_terminal_allocates_nothing() {
    // `date(a).diff(date(b),'day')` → `Math.trunc((toMs(a) - toMs(b)) / 86400000)`, zero wrappers.
    let c = fuse_date_bundle("const r = date(2e12).diff(date(1e12), 'day')\nconsole.log(r)");
    assert!(!c.contains(".diff("), "diff fused away:\n{c}");
    assert!(!c.contains("new DateValue"), "both date() wrappers eliminated:\n{c}");
    assert!(c.contains("Math.trunc") && c.contains("86400000"), "scalar diff inlined:\n{c}");
}

#[test]
fn date_fusion_typed_local_and_escaping_value() {
    // A typed local decomposes via `.t`; an escaping linear chain rebuilds exactly one wrapper.
    let c = fuse_date_bundle("const f = date(1e12).add(10,'day')\nconsole.log(date(1e12).isBefore(f), f.valueOf())\n");
    assert!(!c.contains(".isBefore("), "isBefore fused to `<`:\n{c}");
    assert!(!c.contains(".valueOf("), "valueOf fused to `.t`:\n{c}");
    assert!(c.contains("new DateValue"), "escaping fused date materializes one wrapper:\n{c}");
}

#[test]
fn date_fusion_leaves_calendar_units_alone() {
    // `month`/`year` aren't closed-form ms math → the chain is left as real method calls (correct).
    let c = fuse_date_bundle("const r = date(2e12).add(1,'month').format('D')\nconsole.log(r)");
    assert!(c.contains(".add("), "calendar-unit add must NOT fuse (falls back):\n{c}");
}

#[test]
fn m4_fusion_normalize_hoists_hypot_once() {
    // A local of the inlined body is computed once, in a temp of its own.
    let c = struct_bundle("const v = new Vec3(3,4,0).normalize()
console.log(v.x, v.y)
function f(k: number): number { const w = new Vec3(k,4,0).normalize(); return w.x + w.y }
console.log(f(3))");
    assert!(!c.contains(".normalize("), "normalize call should be inlined:
{c}");
    assert_eq!(c.matches("Math.hypot(").count(), 2, "hypot must be computed exactly once per call (hoisted temp):
{c}");
    assert!(c.contains("__chisel_"), "a module-level temp has chisel's name:
{c}");
    assert!(c.contains("const l = Math.hypot("), "a block's temp is a `const` before its statement:
{c}");
}

// ---- M5: user-code tree-shaking ---------------------------------------------------------------

#[test]
fn m5_drops_unused_user_decls_and_exports() {
    // A user module (`lib`) imported by the entry: only the referenced export (and what it pulls)
    // survives; unused exports and unused locals are dropped — the case esbuild wins on today.
    let code = ok(&[
        ("/main.ts", "import { used } from './lib'\nconsole.log(used())"),
        (
            "/lib.ts",
            "export function used(): number { return helper() }\nfunction helper(): number { return 1 }\nexport const unusedConst = { a: 1, b: 2 }\nexport function unusedFn(): number { return 99 }\nconst deadLocal = 5",
        ),
    ]);
    assert!(code.contains("function used"), "used export must survive:\n{code}");
    assert!(code.contains("function helper"), "transitively-used helper must survive:\n{code}");
    assert!(!code.contains("unusedConst"), "unused export const must be dropped:\n{code}");
    assert!(!code.contains("unusedFn"), "unused export fn must be dropped:\n{code}");
    assert!(!code.contains("deadLocal"), "unused local must be dropped:\n{code}");
}

#[test]
fn m5_keeps_side_effecting_user_statements() {
    // A side-effecting top-level statement (and an impure-initialized const) must always be kept,
    // even when its binding is never referenced.
    let code = ok(&[
        ("/main.ts", "import { api } from './lib'\nconsole.log(api)"),
        (
            "/lib.ts",
            "export const api = 7\nconst eager = init()\nfunction init(): number { return 42 }\nconst lazyUnused = 5\nconsole.log('lib loaded')",
        ),
    ]);
    assert!(code.contains("api"), "used export kept:\n{code}");
    assert!(code.contains("eager") && code.contains("function init"), "impure-init const + its dep kept:\n{code}");
    assert!(code.contains("lib loaded"), "top-level side effect kept:\n{code}");
    assert!(!code.contains("lazyUnused"), "pure unused const dropped:\n{code}");
}

#[test]
fn m5_user_class_method_dce() {
    // User classes get the same instance-method DCE as the SDK.
    let code = ok(&[
        ("/main.ts", "import { Player } from './player'\nconst p = new Player()\np.move()\nconsole.log(p)"),
        ("/player.ts", "export class Player {\n  move(): void {}\n  unusedSkill(): void {}\n}"),
    ]);
    assert!(code.contains("class Player") && code.contains("move()"), "used user method kept:\n{code}");
    assert!(!code.contains("unusedSkill"), "unused user method must be DCE'd:\n{code}");
}

#[test]
fn m5_side_effect_only_import_is_kept() {
    // `import './setup'` (no bindings) must keep running setup's top-level side effects.
    let code = ok(&[
        ("/main.ts", "import './setup'\nconsole.log('main')"),
        ("/setup.ts", "register()\nfunction register(): void { console.log('registered') }"),
    ]);
    assert!(code.contains("registered"), "side-effect-only import's effects must be kept:\n{code}");
    assert!(code.contains("function register"), "the called helper must be kept:\n{code}");
}

// ---- M6: production parity — define + default export/import -----------------------------------

#[test]
fn m6_define_substitutes_free_global() {
    // `DEG2RAD` is a host global esbuild replaces via `define:`; chisel must do the same.
    let files = [("/main.ts", "const a = 90 * DEG2RAD\nconsole.log(a)")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<HashMap<_, _>>();
    let define = [("DEG2RAD".to_string(), "0.017453292519943295".to_string())].into_iter().collect();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: false, fuse: false, number_hints: false, values: true, assets: Default::default(), define, sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    assert!(out.code.contains("0.017453292519943295"), "DEG2RAD must be substituted:\n{}", out.code);
    assert!(!out.code.contains("DEG2RAD"), "no free DEG2RAD should remain:\n{}", out.code);
}

#[test]
fn m6_define_leaves_local_const_alone() {
    // A *local* `DEG2RAD` (the SDK's quat.ts pattern) must not be substituted.
    let files = [("/main.ts", "const DEG2RAD = Math.PI / 180\nconsole.log(DEG2RAD)")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<HashMap<_, _>>();
    let define = [("DEG2RAD".to_string(), "0.017453292519943295".to_string())].into_iter().collect();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: false, fuse: false, number_hints: false, values: true, assets: Default::default(), define, sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    assert!(out.code.contains("Math.PI / 180"), "local const must survive untouched:\n{}", out.code);
}

/// Bundle with a boolean `EDITOR` define + the SDK inject (the scene-editor phase-10 shape).
fn run_editor_define(files: &[(&str, &str)], value: &str) -> chisel_core::Output {
    let files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    let define = [("EDITOR".to_string(), value.to_string())].into_iter().collect();
    bundle(Input {
        files,
        entry: "/main.ts".into(), scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify: false,
        fuse: false,
        number_hints: false, values: true,
        assets: Default::default(),
        define,
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None,
    })
}

#[test]
fn m6_boolean_define_folds_branches_and_dces() {
    // `if (EDITOR) { … }` under EDITOR=false must disappear entirely — including the edge that
    // kept `registerTool` alive. Ternary / `&&` / `!` fold too.
    let files: &[(&str, &str)] = &[
        (
            "/main.ts",
            "if (EDITOR) { registerTool('scatter') }\n\
             const label = EDITOR ? 'edit' : 'play'\n\
             EDITOR && console.log('editor only')\n\
             if (!EDITOR) { console.log('production only') }\n\
             console.log(label)",
        ),
        ("/sdk/inject.ts", "export { registerTool } from './tools'"),
        ("/sdk/tools.ts", "export function registerTool(name: string): void { console.log('tool', name) }"),
    ];

    let off = run_editor_define(files, "false");
    assert!(off.error.is_none(), "error: {:?}", off.error);
    assert!(!off.code.contains("registerTool"), "dead-branch callee must be DCE'd:\n{}", off.code);
    assert!(!off.code.contains("scatter"), "dead branch body must be folded away:\n{}", off.code);
    assert!(!off.code.contains("editor only"), "`EDITOR && …` must fold away:\n{}", off.code);
    assert!(off.code.contains("'play'") && !off.code.contains("'edit'"), "ternary must fold to the alt:\n{}", off.code);
    assert!(off.code.contains("production only"), "`if (!EDITOR)` must keep its branch:\n{}", off.code);
    assert!(!off.code.contains("EDITOR"), "no free EDITOR should remain:\n{}", off.code);

    let on = run_editor_define(files, "true");
    assert!(on.error.is_none(), "error: {:?}", on.error);
    assert!(on.code.contains("registerTool"), "live branch must keep its callee:\n{}", on.code);
    assert!(on.code.contains("'edit'") && !on.code.contains("'play'"), "ternary must fold to the cons:\n{}", on.code);
    assert!(!on.code.contains("production only"), "`if (!EDITOR)` must fold away:\n{}", on.code);
}

#[test]
fn m6_boolean_define_leaves_local_binding_alone() {
    // A local `EDITOR` binding must not be substituted or folded.
    let files: &[(&str, &str)] = &[("/main.ts", "const EDITOR = compute()\nfunction compute(): boolean { return Math.random() > 0.5 }\nif (EDITOR) { console.log('maybe') }")];
    let files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    let define = [("EDITOR".to_string(), "false".to_string())].into_iter().collect();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: false, fuse: false, number_hints: false, values: true, assets: Default::default(), define, sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    assert!(out.code.contains("if (EDITOR)"), "local EDITOR branch must survive:\n{}", out.code);
    assert!(out.code.contains("maybe"), "local EDITOR branch body must survive:\n{}", out.code);
}

#[test]
fn m6_default_export_import_resolves_url() {
    // The production asset shape: an asset is a real `export default "<url>"` module, imported by
    // name. chisel must resolve the default import to that module's default binding.
    let code = ok(&[
        ("/main.ts", "import logo from './logo.png'\nconsole.log(logo)"),
        ("/logo.png", "export default \"https://cdn.example/logo.png\""),
    ]);
    assert!(code.contains("https://cdn.example/logo.png"), "default export URL must be linked in:\n{code}");
    assert!(!code.contains("import"), "default import must be linked away:\n{code}");
    assert!(!code.contains("export default"), "export default must be lowered:\n{code}");
}

#[test]
fn m6_missing_asset_is_an_error() {
    // No backing module and no `assets` mapping: the asset isn't there. It used to compile to
    // `const logo = "./logo.png"` — a relative source path nothing resolves at runtime.
    let out = run(&[("/main.ts", "import logo from './logo.png'\nconsole.log(logo)")], false);
    let err = out.error.unwrap_or_default();
    assert!(err.contains("asset not found: ./logo.png"), "missing asset must be reported: {err}");
}

#[test]
fn m6_mapped_asset_const_is_hoisted() {
    // The asset macro APPENDS its generated imports (so source-map lines stay exact), so the
    // import can sit after every use of its binding. As a `const` that's a TDZ ReferenceError
    // unless the declaration is hoisted to the top of the module.
    let mut assets = HashMap::new();
    assets.insert("./logo.png".to_string(), "https://cdn.example/logo.png".to_string());
    let files = [("/main.ts", "console.log(logo)\nimport logo from './logo.png'")]
        .iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: false, fuse: false, number_hints: false, values: true, assets, define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
    let code = out.code;
    let decl = code.find("https://cdn.example/logo.png").expect("asset const missing");
    let used = code.find("console.log").expect("use missing");
    assert!(decl < used, "asset const must be declared before its use:\n{code}");
}

#[test]
fn m6_default_export_keeps_runtime_expr() {
    // Shaders are `export default \`…${_creator.backend}…\`` — a runtime template, not a static URL.
    let code = ok(&[
        ("/main.ts", "import shader from './s.wgsl'\nconst m = { shader }\nconsole.log(m)"),
        ("/s.wgsl", "export default `/shaders/x_${_creator.backend}.wgsl`"),
    ]);
    assert!(code.contains("_creator.backend"), "runtime expr in default export must be preserved:\n{code}");
    assert!(code.contains("/shaders/x_"), "template body kept:\n{code}");
}

// ---- M7: codegen correctness — the fixer always runs --------------------------------------------

#[test]
fn m7_namespace_iife_is_parenthesized() {
    // A TS namespace lowers to an IIFE `(function(N){…})(N||(N={}))`. Without the fixer the readable
    // (non-minified) output prints it as a *nameless function declaration* → invalid JS. Regression.
    let code = ok(&[(
        "/main.ts",
        "namespace N { export const x = 5; export function f() { return x * 2 } }\nconsole.log(N.f())",
    )]);
    assert!(code.contains("(function"), "namespace IIFE must be parenthesized:\n{code}");
    assert!(!code.contains("\nfunction("), "no bare nameless function declaration at statement start:\n{code}");
}

// ---- M8: source maps ----------------------------------------------------------------------------

#[test]
fn m8_source_map_emitted_with_original_sources() {
    let files = [
        ("/main.ts", "import { greet } from './util'\nconsole.log(greet('x'))"),
        ("/util.ts", "export function greet(n: string){ return 'hi ' + n }"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect::<HashMap<_, _>>();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: false, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: true, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    let map = out.map.expect("source map should be present when requested");
    assert!(map.contains("\"version\":3") || map.contains("\"version\": 3"), "v3 source map:\n{map}");
    assert!(map.contains("/util.ts") && map.contains("/main.ts"), "original module paths in sources:\n{map}");
    assert!(!map.contains("\"mappings\":\"\"") && !map.contains("\"mappings\": \"\""), "mappings must be non-empty:\n{map}");
}

#[test]
fn m8_no_source_map_unless_requested() {
    let out = run(&[("/main.ts", "console.log(1)")], false);
    assert!(out.map.is_none(), "no map should be emitted when sourcemap is false");
}

// ---- M9: keep (host-called methods) -------------------------------------------------------------

#[test]
fn m9_keep_retains_host_called_methods() {
    // `_emitClick` has no in-bundle caller (the host invokes it) → normally dropped. `keep: ["_*"]`
    // retains every underscore method on *reached* classes; a non-underscore unused method is still
    // dropped, and an entirely unused class is not resurrected.
    let files = [
        ("/main.ts", "const b = new UIButton()\nb.render()\nconsole.log(b)"),
        ("/sdk/inject.ts", "export { UIButton } from './ui'\nexport { Unused } from './ui'"),
        (
            "/sdk/ui.ts",
            "export class UIButton {\n  render(): number { return 1 }\n  _emitClick(): number { return 2 }\n  _dead(): number { return 3 }\n  unusedPublic(): number { return 4 }\n}\nexport class Unused {\n  _emitClick(): number { return 9 }\n}",
        ),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect::<HashMap<_, _>>();
    let out = bundle(Input {
        files,
        entry: "/main.ts".into(), scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify: false,
        fuse: false,
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: vec!["_*".into()],
        reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None,
    });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    let c = out.code;
    assert!(c.contains("render()"), "used method kept:\n{c}");
    assert!(c.contains("_emitClick"), "host-called _emitClick must be kept by _*:\n{c}");
    assert!(c.contains("_dead"), "_* keeps every underscore method:\n{c}");
    assert!(!c.contains("unusedPublic"), "non-underscore unused method still DCE'd:\n{c}");
    assert!(!c.contains("class Unused"), "keep does not resurrect an unreached class:\n{c}");
}

#[test]
fn m9_keep_exact_name() {
    let files = [
        ("/main.ts", "const b = new W()\nb.use()\nconsole.log(b)"),
        ("/sdk/inject.ts", "export { W } from './w'"),
        ("/sdk/w.ts", "export class W {\n  use(): number { return 1 }\n  _emitTouchStart(): number { return 2 }\n  alsoDead(): number { return 3 }\n}"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect::<HashMap<_, _>>();
    let out = bundle(Input {
        files,
        entry: "/main.ts".into(), scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify: false,
        fuse: false,
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: vec!["_emitTouchStart".into()],
        reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None,
    });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    assert!(out.code.contains("_emitTouchStart"), "exact-named keep method survives:\n{}", out.code);
    assert!(!out.code.contains("alsoDead"), "other unused method still dropped:\n{}", out.code);
}

#[test]
fn m0_missing_entry_errors() {
    let files = [("/a.ts", "export const x = 1")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let out = bundle(Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: false, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None });
    assert!(out.error.as_deref().unwrap_or_default().contains("Entrypoint not found"));
}

// Relinking an import-local that appears as a shorthand object property (`{ user }`) must not
// rename the *key* — only the value side. Regression: an icon map `{ user, calendar, ... }` of
// default svg imports collapsed into duplicate `__chisel_default` keys.
#[test]
fn m1_shorthand_prop_key_survives_relink() {
    let code = ok(&[
        (
            "/main.ts",
            "import user from './user'\nimport { cal as calendar } from './cal'\nconst m = { user, calendar }\nconsole.log(m[Object.keys(m)[0]])",
        ),
        ("/user.ts", "const v = 'USER_SVG'\nexport default v"),
        ("/cal.ts", "export const cal = 'CAL_SVG'"),
    ]);
    assert!(code.contains("user:"), "shorthand key `user` was renamed away:\n{code}");
    assert!(code.contains("calendar:"), "shorthand key `calendar` was renamed away:\n{code}");
    assert!(!code.contains("__chisel_default:"), "origin binding name leaked into an object key:\n{code}");
}

// ---- attached statements: SDK statics survive without becoming unconditional side effects ------

/// The SDK pattern that motivated this: a callable factory plus ambient statics attached after the
/// declaration. Under a plain `sideEffects: false` drop these vanish silently and `UIPager.push`
/// is `undefined` at runtime, in bundled builds only.
const PAGER_SDK: &str = "
export const UIPager = (...a) => ({ tabs: a })
const stack = []
export const activate = (p) => stack.push(p)
Object.defineProperty(UIPager, 'current', { get: () => stack[stack.length - 1] ?? null })
UIPager.push = (s) => { stack[stack.length - 1]?.push(s) }
UIPager.pop = () => { stack[stack.length - 1]?.pop() }
";

#[test]
fn attach_sdk_statics_ride_along_with_their_binding() {
    let code = ok_inject(
        &[
            ("/__sdk/pager.ts", PAGER_SDK),
            ("/__sdk/inject.ts", "export { UIPager, activate } from './pager.ts'"),
            ("/main.ts", "UIPager.push(1)\nconsole.log(UIPager.current)"),
        ],
        &["/__sdk/inject.ts"],
    );
    assert!(code.contains("UIPager.push ="), "static assignment dropped:\n{code}");
    assert!(code.contains("UIPager.pop ="), "static assignment dropped:\n{code}");
    assert!(code.contains("defineProperty"), "accessor attach dropped:\n{code}");
    // and they must land AFTER the declaration they attach to, or the bundle throws on init.
    let decl = code.find("const UIPager").expect("declaration missing");
    assert!(decl < code.find("UIPager.push =").unwrap(), "attached stmt emitted before its decl:\n{code}");
}

#[test]
fn attach_does_not_resurrect_an_unreached_binding() {
    // main never mentions UIPager → the binding and everything attached to it must still vanish.
    let code = ok_inject(
        &[
            ("/__sdk/pager.ts", PAGER_SDK),
            ("/__sdk/inject.ts", "export { UIPager, activate } from './pager.ts'"),
            ("/main.ts", "console.log('hi')"),
        ],
        &["/__sdk/inject.ts"],
    );
    assert!(!code.contains("UIPager"), "attached stmts resurrected a dead binding:\n{code}");
    assert!(!code.contains("defineProperty"), "attached stmts resurrected a dead binding:\n{code}");
}

#[test]
fn attach_holds_back_its_references_until_the_anchor_is_reached() {
    // `helper` is referenced ONLY by a statement attached to the unused `Widget`. Attaching must not
    // seed roots eagerly, or `helper` (and its whole cone) gets pulled into every bundle.
    let code = ok_inject(
        &[
            (
                "/__sdk/w.ts",
                "export const helper = () => 'HELPER_BODY'\nexport const Widget = () => 1\nWidget.make = () => helper()\nexport const other = () => 2",
            ),
            ("/__sdk/inject.ts", "export { helper, Widget, other } from './w.ts'"),
            ("/main.ts", "console.log(other())"),
        ],
        &["/__sdk/inject.ts"],
    );
    assert!(!code.contains("HELPER_BODY"), "attached stmt eagerly pulled its refs:\n{code}");
    assert!(!code.contains("Widget"), "unused anchor kept:\n{code}");
}

#[test]
fn attach_is_narrow_a_bare_call_is_still_dropped() {
    // Only *mutation of the binding* attaches. A call that merely passes it somewhere stays a plain
    // SDK side effect (dropped) — otherwise `sideEffects: false` would mean nothing.
    let code = ok_inject(
        &[
            (
                "/__sdk/r.ts",
                "export const registry = new Map()\nexport const thing = () => 1\nregistry.set('SENTINEL_SIDE_EFFECT', thing)",
            ),
            ("/__sdk/inject.ts", "export { registry, thing } from './r.ts'"),
            ("/main.ts", "console.log(thing(), registry)"),
        ],
        &["/__sdk/inject.ts"],
    );
    assert!(!code.contains("SENTINEL_SIDE_EFFECT"), "a bare call should stay dropped in the SDK:\n{code}");
}

#[test]
fn attach_works_for_a_class_anchor_and_keeps_user_side_effects_untouched() {
    let code = ok_inject(
        &[
            ("/__sdk/c.ts", "export class Widget { run() { return 1 } }\nWidget.CLASS_STATIC = 7"),
            ("/__sdk/inject.ts", "export { Widget } from './c.ts'"),
            ("/main.ts", "const w = new Widget()\nconsole.log(w.run(), Widget.CLASS_STATIC)"),
        ],
        &["/__sdk/inject.ts"],
    );
    assert!(code.contains("CLASS_STATIC"), "class-anchored static dropped:\n{code}");
}

// ---- top-level await: the entry's waits, any other module's is a compile error ----------------

// The entry module's top-level `await` is the body of an async function (`tests/tla.rs`); any
// other module's is an error at its place.
#[test]
fn top_level_await_in_the_entry_bundles() {
    let code = ok(&[("/main.ts", "const a = 1\nconst r = await Promise.resolve(2)\nfor await (const x of [r]) console.log(a, x)")]);
    assert!(code.contains("async ()=>") || code.contains("async () =>"), "{code}");
}

#[test]
fn top_level_await_in_an_imported_module_is_an_error() {
    let out = run(
        &[
            ("/main.ts", "import { v } from './cfg'\nconsole.log(v)"),
            ("/cfg.ts", "export const v = await Promise.resolve(1)\n"),
        ],
        false,
    );
    let err = out.error.expect("top-level await in a dependency must fail the bundle");
    assert!(err.starts_with("/cfg.ts:1:18: top-level await"), "unexpected message: {err}");
    let out = run(&[("/main.ts", "import './cfg'\n"), ("/cfg.ts", "for await (const x of [1]) console.log(x)\n")], false);
    assert!(out.error.as_deref().unwrap_or("").starts_with("/cfg.ts:1:1: top-level await"), "{:?}", out.error);
}

#[test]
fn await_inside_async_functions_still_bundles() {
    let code = ok(&[(
        "/main.ts",
        "const main = async () => { const r = await Promise.resolve(1); for await (const x of [r]) console.log(x) }\nmain()",
    )]);
    assert!(code.contains("await"), "await inside the async body must survive:\n{code}");
}

// ---- M10: members named by object-literal keys / destructuring ----------------------------------

#[test]
fn m10_object_literal_key_keeps_setter() {
    // `Object.assign(inst, { friction })` reaches the `friction` setter by name with no `.friction`
    // member read anywhere in the bundle. The accessor pair must survive (keyed or shorthand); a
    // same-named key does NOT resurrect a plain method (a write would overwrite it anyway), and an
    // unrelated method still drops.
    let code = ok_inject(
        &[
            (
                "/main.ts",
                "const b = new Body()\nconst mass = 2\nconfigure(b, { friction: 0.02, mass, spin: 1 })\nconsole.log(b, { dead: 1 })",
            ),
            ("/sdk/inject.ts", "export { Body, configure } from './body'"),
            (
                "/sdk/body.ts",
                "export class Body {\n  _f = 0.6\n  _m = 1\n  get friction(): number { return this._f }\n  set friction(v: number) { this._f = v }\n  set mass(v: number) { this._m = v }\n  spin(): number { return 1 }\n  dead(): number { return 2 }\n}\nexport function configure(inst: object, opts: object): void { Object.assign(inst, opts) }",
            ),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(code.contains("set friction"), "literal key must keep the setter:\n{code}");
    assert!(code.contains("get friction"), "…and its getter half:\n{code}");
    assert!(code.contains("set mass"), "shorthand key must keep the setter too:\n{code}");
    assert!(!code.contains("spin()"), "a literal key is not a call — a plain method is still dropped:\n{code}");
    assert!(!code.contains("dead()"), "unrelated method dropped:\n{code}");
}

#[test]
fn m10_destructuring_reads_members_by_name() {
    let code = ok_inject(
        &[
            ("/main.ts", "const b = new Body()\nconst { velocity, spin: s, mass = 1 } = b\nconsole.log(velocity, s, mass)"),
            ("/sdk/inject.ts", "export { Body } from './body'"),
            (
                "/sdk/body.ts",
                "export class Body {\n  get velocity(): number { return 1 }\n  get mass(): number { return 4 }\n  spin(): number { return 2 }\n  dead(): number { return 3 }\n}",
            ),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(code.contains("get velocity"), "destructured getter kept:\n{code}");
    assert!(code.contains("get mass"), "destructured-with-default getter kept:\n{code}");
    assert!(code.contains("spin()"), "destructured (renamed) method kept:\n{code}");
    assert!(!code.contains("dead()"), "unrelated method dropped:\n{code}");
}

// ---- M11: component writes on SDK-owned vectors (native owners, `values.rs`) ----------------------

const COMP_SDK: &str = "export class Ctl {\n  _id = 1\n  static _comps = [\"velocity\"]\n  get velocity(): number[] { return [1, 2, 3] }\n  get grounded(): boolean { return true }\n  _writeComp(prop: string, axis: string, v: number): void { console.log(prop, axis, v) }\n  dead(): number { return 0 }\n}";

#[test]
fn m11_component_write_lowers_to_owner_accessors() {
    // A native owner lists the props its hooks answer: `c.velocity.y = 7` on a known `Ctl` is its
    // generated accessor `velocity$y`, which calls `_writeComp`; compound ops and `++` (as a value
    // too) are the accessor's; a plain record and an unlisted getter of the same class are
    // untouched; the getter stays (the accessors without a read hook read through it); the
    // `static _comps` list never ships.
    let code = ok_inject(
        &[
            (
                "/main.ts",
                "const c = new Ctl()\nc.velocity.y = 7\nc.velocity.x += 3\nc.velocity.z++\nconst rec = { pos: { x: 0 } }\nrec.pos.x = 1\nc.grounded.x = 1\nconst old = c.velocity.y++\nconsole.log(c, rec, old)",
            ),
            ("/sdk/inject.ts", "export { Ctl } from './ctl'"),
            ("/sdk/ctl.ts", COMP_SDK),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(code.contains("c.velocity$y = 7"), "plain write routed:\n{code}");
    assert!(code.contains("c.velocity$x += 3"), "`+=` routed:\n{code}");
    assert!(code.contains("c.velocity$z++"), "`++` routed:\n{code}");
    assert!(code.contains("const old = c.velocity$y++"), "postfix `++` as a value, the accessor's:\n{code}");
    assert!(code.contains("rec.pos.x = 1"), "a plain record untouched:\n{code}");
    assert!(code.contains("c.grounded.x = 1"), "unlisted getter of the owner class untouched:\n{code}");
    assert!(code.contains("get velocity()"), "the getter kept:\n{code}");
    assert!(code.contains("set velocity$y(v)") && code.contains("_writeComp(\"velocity\", \"y\", v)"), "the accessors call the hook:\n{code}");
    assert!(!code.contains("_comps"), "the compile-time list is stripped from the bundle:\n{code}");
    assert!(!code.contains("dead()"), "DCE still active:\n{code}");
}

#[test]
fn m11_hook_without_list_is_a_diagnostic() {
    // A class that declares `_writeComp` but no `static _comps` routes nothing and says so.
    let sdk = COMP_SDK.replace("  static _comps = [\"velocity\"]\n", "");
    let out = run_inject(
        &[
            ("/main.ts", "const c = new Ctl()\nc.velocity.y = 7\nconsole.log(c)"),
            ("/sdk/inject.ts", "export { Ctl } from './ctl'"),
            ("/sdk/ctl.ts", sdk.as_str()),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(out.error.is_none(), "error: {:?}", out.error);
    assert!(out.diagnostics.iter().any(|d| d.contains("Ctl") && d.contains("_comps")), "diagnostic expected: {:?}", out.diagnostics);
    assert!(out.code.contains("c.velocity.y = 7"), "nothing routed without the list:\n{}", out.code);
}

#[test]
fn m11_unknown_owner_goes_through_the_helpers() {
    // An owner the bundler cannot see the class of: the owner's accessor where the object has it
    // (`"velocity$y" in o`), what the source says on anything else.
    let code = ok_inject(
        &[
            ("/main.ts", "function f(o: any) { o.velocity.y = 7; return o.velocity.x }\nconsole.log(f(new Ctl()), f({ velocity: { x: 1, y: 2 } }))"),
            ("/sdk/inject.ts", "export { Ctl } from './ctl'"),
            ("/sdk/ctl.ts", COMP_SDK),
        ],
        &["/sdk/inject.ts"],
    );
    assert!(code.contains("\"velocity$y\" in o ? o.velocity$y = 7 : o.velocity.y = 7"), "write through the owner's accessor where the object has it:\n{code}");
    assert!(code.contains("\"velocity$x\" in o ? o.velocity$x : o.velocity.x"), "read likewise:\n{code}");
    assert!(code.contains("get velocity$x()") && code.contains("set velocity$y(v)"), "the accessors named:\n{code}");
}

// ---- M12: object facades — an object literal's properties are members ---------------------------

const FACADE_SDK: &str = "import { fuse } from './motion'\nexport const device = {\n  get language(): string { return 'ru' },\n  get width(): number { return 320 },\n  motion: { start(): number { return fuse() }, get attitude(): number { return fuse() * 2 } },\n  vibrate(): void { console.log('bzz') },\n  get strength(): number { return this.width },\n  set strength(v: number) { console.log(v) },\n}";
const MOTION_SDK: &str = "export function fuse(): number { return 42 }";

fn facade(main: &str) -> String {
    ok_inject(
        &[("/main.ts", main), ("/sdk/inject.ts", "export { device } from './device'"), ("/sdk/device.ts", FACADE_SDK), ("/sdk/motion.ts", MOTION_SDK)],
        &["/sdk/inject.ts"],
    )
}

#[test]
fn m12_facade_properties_are_units() {
    // `device.language` alone: no sensor api, no vibrate, no width — and nothing only they pulled.
    let c = facade("console.log(device.language)");
    assert!(c.contains("get language"), "the read property survives:\n{c}");
    assert!(!c.contains("motion"), "an unread nested api is dropped:\n{c}");
    assert!(!c.contains("function fuse"), "…and what only it referenced:\n{c}");
    assert!(!c.contains("vibrate"), "an unread method is dropped:\n{c}");
    assert!(!c.contains("get width"), "an unread getter is dropped:\n{c}");
}

#[test]
fn m12_facade_this_and_accessor_pairs() {
    let c = facade("device.strength = 2");
    assert!(c.contains("set strength") && c.contains("get strength"), "a getter + setter pair is one member:\n{c}");
    assert!(c.contains("get width"), "`this.width` inside a kept member keeps `width` (name presence):\n{c}");
    assert!(!c.contains("motion"), "still no motion:\n{c}");
}

#[test]
fn m12_facade_escapes_keep_it_whole() {
    for main in [
        "console.log(Object.keys(device))",
        "console.log(device['lang' + 'uage'])",
        "console.log(device.nope)",
        "const d = device\nconsole.log(d.language)",
    ] {
        let c = facade(main);
        assert!(c.contains("motion") && c.contains("vibrate") && c.contains("function fuse"), "{main}: must keep every property:\n{c}");
    }
}

#[test]
fn m12_facade_in_user_code_and_class_name_presence() {
    // A user facade gets the same treatment, and a property read on a facade still counts as name
    // presence for same-named class instance members — the class rule is unchanged.
    let c = ok(&[(
        "/main.ts",
        "class K { language(): string { return 'k' }\n  other(): string { return 'o' } }\nconst api = { language(): string { return 'a' }, other(): string { return 'b' } }\nconsole.log(api.language(), new K())",
    )]);
    assert!(c.contains("return 'a'"), "the read user property survives:\n{c}");
    assert!(!c.contains("return 'b'"), "an unread user property is dropped:\n{c}");
    assert!(c.contains("return 'k'"), "a class method named by the facade read stays live:\n{c}");
    assert!(!c.contains("return 'o'"), "an unread class method is still dropped:\n{c}");
}

#[test]
fn m12_facade_with_impure_value_or_spread_stays_whole() {
    let c = ok(&[("/main.ts", "const cfg = { a: Date.now(), b(): number { return 1 } }\nconst more = { ...cfg, c: 2 }\nconsole.log(cfg.b(), more.c)")]);
    assert!(c.contains("Date.now()"), "a literal with an impure value is not split:\n{c}");
    assert!(c.contains("...cfg"), "a literal with a spread is not split:\n{c}");
}

// ---- M13: name tables and key gates — what a run-time string selects -----------------------------

const NAMES_SDK: &str = r#"
const slide = (side: string): string => 'slide ' + side
const CATALOG: Record<string, () => string> = {
  push: () => 'the push pair',
  pop: () => 'the pop pair',
  'slide-from-left': () => slide('left'),
  'slide-from-right': () => slide('right'),
  fade: () => 'the fade',
}
const BACK: Record<string, string> = { push: 'pop', pop: 'push', 'slide-from-left': 'slide-from-right', 'slide-from-right': 'slide-from-left', fade: 'fade' }
const play = (name: string): string => {
  const make = CATALOG[name]
  return make ? make() + ' / back: ' + (BACK[name] ?? 'none') : 'none'
}
export const idOf = (t: string | undefined, unset: number): number => (t === undefined ? unset : play(t).length)
const idOfNothing = (_t: string | undefined, unset: number): number => unset
export const open = (options?: { transition?: string }): number => idOf(options?.transition, 0)
export const navigate = (name?: string): string => play(name ?? 'push')
export const stack = (list: string[]): number => { list.push('x'); return list.pop()!.length }
export const whole = (): string[] => Object.keys(CATALOG)
"#;

fn names(main: &str, with_names: bool) -> String {
    let files = [("/main.ts", main), ("/sdk/inject.ts", "export { open, navigate, stack, whole } from './nav'"), ("/sdk/nav.ts", NAMES_SDK)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<HashMap<_, _>>();
    let names = with_names.then(|| {
        serde_json::from_value(serde_json::json!({
            "tables": [{ "module": "/sdk/nav.ts", "name": "CATALOG" }, { "module": "/sdk/nav.ts", "name": "BACK" }],
            "gates": [{ "module": "/sdk/nav.ts", "name": "idOf", "key": "transition", "otherwise": "idOfNothing" }],
        }))
        .unwrap()
    });
    let out = bundle(Input {
        files,
        entry: "/main.ts".into(), scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify: false,
        fuse: false,
        number_hints: false, values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names, comptime: Default::default(), host: None,
    });
    assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
    out.code
}

#[test]
fn m13_a_table_keeps_the_members_a_string_names() {
    // `fade` is named; its way back is itself. Nothing names a slide or the stacked pair.
    let c = names("console.log(open({ transition: 'fade' }))", true);
    assert!(c.contains("the fade"), "the named member is gone:\n{c}");
    assert!(!c.contains("the push pair") && !c.contains("the pop pair"), "an unnamed member stayed:\n{c}");
    assert!(!c.contains("slide-from-left") && !c.contains("'slide '"), "an unnamed member (and its helper) stayed:\n{c}");
    // without `names` the same code carries the tables whole
    let whole = names("console.log(open({ transition: 'fade' }))", false);
    assert!(whole.contains("the push pair") && whole.contains("slide-from-left"), "the plain facade lost members:\n{whole}");
}

#[test]
fn m13_a_members_value_names_the_next_member() {
    // the SDK's own default: `navigate()` plays "push", whose way back is "pop"
    let c = names("console.log(navigate())", true);
    assert!(c.contains("the push pair") && c.contains("the pop pair"), "push did not carry pop:\n{c}");
    assert!(!c.contains("the fade") && !c.contains("slide-from"), "an unnamed member stayed:\n{c}");
}

#[test]
fn m13_a_member_name_is_not_a_string() {
    // `.push(…)` / `.pop()` are array calls — the facade rule (name presence) does not reach a table
    let c = names("console.log(stack(['a']), open({ transition: 'fade' }))", true);
    assert!(!c.contains("the push pair") && !c.contains("the pop pair"), "a member call kept a table member:\n{c}");
}

#[test]
fn m13_a_string_in_unreached_code_names_nothing() {
    // `navigate` (with its "push" default) is not called
    let c = names("console.log(open({ transition: 'fade' }))", true);
    assert!(!c.contains("the push pair"), "unreached SDK code named a member:\n{c}");
}

#[test]
fn m13_a_built_string_keeps_what_its_literal_part_begins_or_ends() {
    let c = names("const side = Math.random() > 0.5 ? 'left' : 'right'\nconsole.log(open({ transition: `slide-from-${side}` }))", true);
    assert!(c.contains("slide-from-left") && c.contains("slide-from-right"), "a template's members are gone:\n{c}");
    assert!(!c.contains("the fade") && !c.contains("the push pair"), "an unrelated member stayed:\n{c}");
    let c = names("const k = Math.random() > 0.5 ? 'pu' : 'po'\nconsole.log(open({ transition: k + 'sh' }))", true);
    assert!(c.contains("the push pair"), "a concatenation's member is gone:\n{c}");
    assert!(!c.contains("the fade"), "an unrelated member stayed:\n{c}");
}

#[test]
fn m13_any_other_use_of_a_table_keeps_it_whole() {
    let c = names("console.log(whole())", true);
    for member in ["the push pair", "the pop pair", "slide-from-left", "the fade"] {
        assert!(c.contains(member), "an escaped table lost {member}:\n{c}");
    }
}

#[test]
fn m13_a_gate_nobody_opens_leaves_the_stand_in() {
    // no reachable code writes `transition`: `open` calls the stand-in, the tables never come in
    let c = names("console.log(open())", true);
    assert!(c.contains("idOfNothing"), "the stand-in is not referenced:\n{c}");
    assert!(!c.contains("play") && !c.contains("CATALOG") && !c.contains("the fade"), "the gated code stayed:\n{c}");
    assert!(!c.contains("idOf("), "a reference to the gated function stayed:\n{c}");
    // without `names` the function is itself
    let plain = names("console.log(open())", false);
    assert!(plain.contains("idOf(") && plain.contains("CATALOG"), "the plain bundle lost the function:\n{plain}");
}

#[test]
fn m13_a_written_key_opens_the_gate() {
    for main in [
        "console.log(open({ transition: 'fade' }))",
        "const transition = 'fade'\nconsole.log(open({ transition }))",
        "const o: { transition?: string } = {}\no.transition = 'fade'\nconsole.log(open(o))",
        "class Options { transition = 'fade' }\nconsole.log(open(new Options()))",
        "const o: Record<string, string> = {}\no['transition'] = 'fade'\nconsole.log(open(o))",
    ] {
        let c = names(main, true);
        assert!(c.contains("idOf(") && c.contains("the fade"), "the gate stayed closed for:\n{main}\n---\n{c}");
        assert!(!c.contains("idOfNothing"), "the stand-in stayed for:\n{main}\n---\n{c}");
    }
    // a READ of the key is not a write (the SDK reads `options?.transition` itself)
    let c = names("const o: { transition?: string } = {}\nconsole.log(o.transition, open(o))", true);
    assert!(c.contains("idOfNothing"), "a read opened the gate:\n{c}");
}

// ---- code from text is a compile error (a host on tsundere has no compiler at run time) --------

#[test]
fn code_from_text_is_an_error_with_every_position() {
    let out = run(
        &[
            ("/main.ts", "import { make } from './lib'\nconst a = eval('1 + 1')\nconsole.log(a, make())"),
            ("/lib.ts", "export function make(): unknown {\n  return [new Function('return 1'), (Function)('a', 'return a')]\n}"),
        ],
        false,
    );
    let err = out.error.expect("code from text must be rejected");
    assert!(out.code.is_empty());
    assert!(err.contains("/main.ts:2:11: eval() is not supported"), "{err}");
    assert!(err.contains("/lib.ts:2:11: new Function() is not supported"), "{err}");
    assert!(err.contains("/lib.ts:2:37: Function() is not supported"), "{err}");
    assert_eq!(err.lines().count(), 3, "{err}");
}

#[test]
fn code_from_text_only_counts_where_it_ships_and_is_the_global() {
    // Unreached code (a dependency's unused function, an unused method) is not shipped.
    let code = ok(&[
        ("/main.ts", "import { used, Box } from './lib'\nconsole.log(used(), new Box().get())"),
        (
            "/lib.ts",
            "export function used(): number { return 1 }\nexport function unused(): unknown { return eval('2') }\nexport class Box {\n  get(): number { return 3 }\n  compile(): unknown { return new Function('return 4') }\n}",
        ),
    ]);
    assert!(!code.contains("eval") && !code.contains("Function("), "unreached code must be dropped:\n{code}");

    // A local binding of the name, a method, and the name as a value are ordinary code.
    ok(&[(
        "/main.ts",
        "class Function { constructor(public body: string) {} }\nconst f = new Function('x')\nconst o = { eval(s: string): string { return s } }\nconsole.log(f.body, o.eval('y'))",
    )]);
    ok(&[("/main.ts", "const g = (x: unknown): boolean => x instanceof Function\nconsole.log(g(1), typeof eval)")]);
}

// A class keeps its name through the minifier (`keep_classnames`, `keep_class_names`): `Class.name`
// is what the program wrote on every engine, which a stack and the scene editor read. Functions and
// variables are still renamed.
#[test]
fn minify_keeps_class_names() {
    let out = run(
        &[(
            "/main.ts",
            "class PlayerController { tick(): number { return 1 } }\nconst Shape = class Circle {}\nfunction helperWithALongName(n: number): number { return n * 2 }\nconsole.log(new PlayerController().tick(), PlayerController.name, Shape.name, helperWithALongName(2), helperWithALongName(3))",
        )],
        true,
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(out.code.contains("class PlayerController"), "{}", out.code);
    assert!(out.code.contains("class Circle"), "{}", out.code);
    assert!(!out.code.contains("helperWithALongName"), "a function is still renamed:\n{}", out.code);
}

// The back end gets the tree the bundle is printed from, with the functions' real names: by the
// span of each function's node, which the minifier keeps, the name a stack should show.
#[test]
fn the_back_end_gets_the_tree_and_the_real_names() {
    use chisel_core::{Hooks, Tree};
    use swc_core::ecma::ast::{ArrowExpr, Constructor, Function};
    use swc_core::ecma::visit::{Visit, VisitWith};
    struct Starts(Vec<swc_core::common::BytePos>);
    impl Visit for Starts {
        fn visit_function(&mut self, f: &Function) {
            self.0.push(f.span.lo);
            f.visit_children_with(self);
        }
        fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
            self.0.push(a.span.lo);
            a.visit_children_with(self);
        }
        fn visit_constructor(&mut self, c: &Constructor) {
            self.0.push(c.span.lo);
            c.visit_children_with(self);
        }
    }
    let player = "export class Player {\n  hp = 3;\n  constructor(public name: string) {}\n  get alive(): boolean { return this.hp > 0 }\n  update(dt: number): void { this.hp -= dt; if (!this.alive) throw new Error(this.name) }\n  onHit = (n: number) => { this.hp -= n }\n}\n";
    let main = "import { Player } from './player'\nfunction runGame(p: Player, steps: number) { for (let i = 0; i < steps; i++) p.update(1) }\nconst device = { language(): string { return 'en' }, scale: (x: number) => x * 2 }\nconst p = new Player(device.language())\np.onHit(device.scale(1))\nrunGame(p, 1)\nrunGame(p, 2)\nconsole.log(device)\n";
    let files = [("/main.ts", main), ("/player.ts", player)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    let input = Input { files, entry: "/main.ts".into(), scan: false, inject: vec![], format: Format::Esm, minify: true, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None };
    let mut seen: Option<Vec<String>> = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            tree: Some(&mut |tree: Tree| {
                // Every function of the tree is one the modules wrote: its span survived the minifier.
                let mut starts = Starts(Vec::new());
                tree.module.visit_with(&mut starts);
                assert!(!starts.0.is_empty() && starts.0.iter().all(|lo| !lo.is_dummy()));
                seen = Some(starts.0.iter().filter_map(|lo| tree.names.get(lo).cloned()).collect());
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(!out.code.contains("runGame"), "{}", out.code);
    let seen = seen.expect("the back end saw the tree");
    for name in ["runGame", "Player.constructor", "get Player.alive", "Player.update", "Player.onHit", "device.language", "device.scale"] {
        assert!(seen.iter().any(|n| n == name), "{name} in {seen:?}");
    }
}
