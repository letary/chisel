//! The vocabulary contract (`Input.vocab`, `vocab.rs`): the passes key on the names the SDK declares
//! and use ONLY them; without a manifest no pass keys on an SDK's name and a program is bundled as
//! the plain code it is; a newer schema and an older one than this chisel reads are hard errors; a
//! group a manifest lacks is off.

use std::collections::HashMap;

use chisel_core::{Format, Input, Output};
use common::bundle;
use serde_json::{json, Value};

use crate::common;

/// A miniature SDK carrying both the real names and the renamed ones the tests switch to.
const SDK: &str = r#"
export const UIColumn = (...args: any[]) => ({ args })
export const UIText = (t: any) => ({ t })
export const __UIColumn = (children: any) => ({ children })
export const Col = (...args: any[]) => ({ args })
export const rawCol = (children: any) => ({ children })
export class Vec3 {
  constructor(public x = 0, public y = 0, public z = 0) {}
  dot(v: Vec3) { return this.x * v.x + this.y * v.y + this.z * v.z }
  inner(v: Vec3) { return this.x * v.x + this.y * v.y + this.z * v.z }
}
export class Vec {
  constructor(public x = 0, public y = 0) {}
  dot(v: Vec) { return this.x * v.x + this.y * v.y }
}
const toMs = (v: any): number => typeof v === 'number' ? v : v.t
const formatImpl = (ms: number, p: string): string => ms + p
const timeAgoImpl = (ms: number, l: any, now: number): string => (now - ms) + 'ago'
export class DateValue {
  constructor(public t: number) {}
  isBefore(o: any): boolean { return this.t < toMs(o) }
  isAfter(o: any): boolean { return this.t > toMs(o) }
}
export const date = (v: any): DateValue => new DateValue(toMs(v))
"#;

fn run(main: &str, vocab: Option<Value>) -> Output {
    run_with_assets(main, vocab, Default::default())
}

fn run_with_assets(main: &str, vocab: Option<Value>, assets: HashMap<String, String>) -> Output {
    let files = [("/main.ts", main), ("/sdk/inject.ts", SDK)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<HashMap<_, _>>();
    bundle(Input {
        files,
        entry: "/main.ts".into(),
        scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify: false,
        fuse: true,
        number_hints: false, values: true,
        assets,
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false,
        flatten_ui: true,
        vocab,
        names: None, comptime: Default::default(), host: None,
    })
}

fn ok(main: &str, vocab: Option<Value>) -> String {
    let out = run(main, vocab);
    assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
    out.code
}

fn has(code: &str, needle: &str) -> bool {
    let squish = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    squish(code).contains(&squish(needle))
}

const UI_MAIN: &str = "console.log(UIColumn([UIText('a')]), Col([UIText('b')]))";
const VEC_MAIN: &str = "console.log(new Vec3(1, 2, 3).dot(new Vec3(4, 5, 6)), new Vec3(1, 2, 3).inner(new Vec3(4, 5, 6)), new Vec(1, 2).dot(new Vec(3, 4)))";
const DATE_MAIN: &str = "console.log(date(1).isBefore(date(2)), date(1).isAfter(date(2)))";

/// The fixture with `ui` renamed: `Col` is the only factory, `rawCol` its raw builder.
fn renamed_ui() -> Value {
    let mut v = common::sdk_vocab().unwrap();
    v["ui"]["factories"] = json!(["Col"]);
    v["ui"]["raw"] = json!({ "Col": "rawCol" });
    v
}

#[test]
fn the_fixture_is_a_complete_manifest_of_this_schema() {
    let v = common::sdk_vocab().unwrap();
    assert_eq!(v["schema"].as_u64(), Some(chisel_core::vocab::SCHEMA), "fixtures/vocab.json is not this chisel's schema");
    for group in ["ui", "signals", "fusion", "compWrite", "assets", "types", "comptime", "aspects"] {
        assert!(v.get(group).is_some(), "fixtures/vocab.json lacks `{group}` — the tests would run on a default");
    }
    chisel_core::vocab::Vocab::from_input(Some(&v)).expect("the fixture parses");
}

/// Without a manifest no pass keys on an SDK's name: the UI factories, the date chain, a class
/// named `Vec3` (no struct class: it implements no `Struct`) stay the calls they are, with fusion
/// on. The UI rewrites asked for with no manifest are an error (an SDK that predates the manifest).
#[test]
fn without_a_manifest_no_sdk_name_is_keyed_on() {
    let plain = |main: &str| {
        let files = [("/main.ts", main), ("/sdk/inject.ts", SDK)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        let out = bundle(Input { files, entry: "/main.ts".into(), inject: vec!["/sdk/inject.ts".into()], fuse: true, ..Default::default() });
        assert!(out.error.is_none(), "{:?}", out.error);
        out.code
    };
    let code = plain(UI_MAIN);
    assert!(has(&code, "UIColumn([UIText('a')])") && !code.contains("__UIColumn"), "a default factory was touched:\n{code}");
    let code = plain(VEC_MAIN);
    assert!(code.contains(".dot(new Vec3") && code.contains(".inner("), "a class named Vec3 was inlined:\n{code}");
    let code = plain(DATE_MAIN);
    assert!(code.contains(".isBefore(") && code.contains(".isAfter("), "a date chain was lowered:\n{code}");
    let err = run(UI_MAIN, None).error.expect("flatten_ui without a manifest must fail");
    assert!(err.contains("pass the SDK's manifest"), "{err}");
}

#[test]
fn a_manifest_is_used_alone() {
    // The renamed factory is lowered through the manifest's raw builder; the default one is not
    // touched at all (not even spliced).
    let code = ok(UI_MAIN, Some(renamed_ui()));
    assert!(has(&code, "rawCol([UIText('b')])"), "the manifest's factory was not lowered:\n{code}");
    assert!(has(&code, "UIColumn([UIText('a')])") && !code.contains("__UIColumn"), "a default name was used:\n{code}");

    // A struct class is one that implements `types.struct`, which neither class of this SDK does.
    let code = ok(VEC_MAIN, common::sdk_vocab());
    assert!(code.contains(".dot(new Vec3") && code.contains(".inner("), "a schema-2 manifest inlined a class that is no struct:\n{code}");
}

/// A manifest older than this chisel reads (schemas 1 and 2 named the fusions and helpers chisel
/// no longer has) is an error that says to upgrade the SDK, not a bundle without them.
#[test]
fn an_older_schema_is_a_hard_error() {
    for old in [1, 2] {
        let mut v = common::sdk_vocab().unwrap();
        v["schema"] = json!(old);
        let err = run(UI_MAIN, Some(v)).error.expect("an older schema must fail");
        assert!(err.contains("upgrade the SDK") && err.contains(&format!("schema {old}")), "{err}");
    }
}

#[test]
fn the_struct_marker_follows_the_manifest() {
    // The marker makes a field declared with the class a value its owner holds (flat fields).
    let sdk_main = "class P implements Marked {\n  x: f64 = 0\n  constructor(x: f64) { this.x = x }\n}\nclass Ship { pos: P = new P(1) }\nconsole.log(new Ship().pos.x)";
    let code = ok(sdk_main, common::sdk_vocab());
    assert!(!code.contains("pos$x"), "a class that implements another name made a value:\n{code}");
    let mut v = common::sdk_vocab().unwrap();
    v["types"]["struct"] = json!("Marked");
    let code = ok(sdk_main, Some(v));
    assert!(code.contains("pos$x"), "the manifest's marker was not followed:\n{code}");
}

#[test]
fn a_newer_schema_is_a_hard_error() {
    let mut v = common::sdk_vocab().unwrap();
    v["schema"] = json!(chisel_core::vocab::SCHEMA + 1);
    let err = run(UI_MAIN, Some(v)).error.expect("a newer schema must fail");
    assert!(err.contains("upgrade @letary/chisel"), "no upgrade hint: {err}");
    assert!(err.contains(&format!("schema {}", chisel_core::vocab::SCHEMA + 1)), "the schema is not named: {err}");
}

#[test]
fn a_manifest_without_a_schema_is_an_error() {
    let mut v = common::sdk_vocab().unwrap();
    v.as_object_mut().unwrap().remove("schema");
    let err = run(UI_MAIN, Some(v)).error.expect("a manifest without `schema` must fail");
    assert!(err.contains("missing `schema`"), "{err}");
}

#[test]
fn a_schema_that_is_not_an_integer_is_named() {
    for bad in [json!("2"), json!(2.5), json!(-1)] {
        let mut v = common::sdk_vocab().unwrap();
        v["schema"] = bad.clone();
        let err = run(UI_MAIN, Some(v)).error.expect("a non-integer schema must fail");
        assert!(err.contains("must be a non-negative integer") && err.contains(&bad.to_string()), "{bad}: {err}");
    }
}

#[test]
fn the_asset_macro_follows_the_manifest() {
    let assets = HashMap::from([("./logo.png".to_string(), "https://cdn.example/logo.png".to_string())]);
    let main = "console.log(asset('./logo.png'), res('./logo.png'))";
    let code = run_with_assets(main, common::sdk_vocab(), assets.clone()).code;
    assert!(code.contains("\"https://cdn.example/logo.png\"") && code.contains("res('./logo.png')"), "the manifest's macro was not lowered alone:\n{code}");

    let mut v = common::sdk_vocab().unwrap();
    v["assets"]["macro"] = json!("res");
    let code = run_with_assets(main, Some(v), assets).code;
    assert!(code.contains("asset('./logo.png')") && code.contains("\"https://cdn.example/logo.png\""), "the renamed macro was not followed:\n{code}");
}

#[test]
fn a_role_mapped_to_nothing_is_off() {
    let code = ok(DATE_MAIN, common::sdk_vocab());
    assert!(!code.contains(".isBefore(") && !code.contains(".isAfter("), "the date roles were not lowered:\n{code}");
    let mut v = common::sdk_vocab().unwrap();
    v["fusion"]["date"]["methods"]["isBefore"] = json!("");
    let code = ok(DATE_MAIN, Some(v));
    assert!(code.contains(".isBefore(") && !code.contains(".isAfter("), "a role mapped to \"\" still lowered:\n{code}");
}

/// A group a manifest leaves out is off: its `ui` renamed and no `fusion`, the manifest's factory
/// is lowered and the date chain stays the calls it is.
#[test]
fn a_missing_group_is_off() {
    let mut v = renamed_ui();
    v.as_object_mut().unwrap().remove("fusion");
    let code = ok(&format!("{UI_MAIN}\n{DATE_MAIN}"), Some(v));
    assert!(has(&code, "rawCol([UIText('b')])"), "the manifest's ui group was not used:\n{code}");
    assert!(code.contains(".isBefore(") && code.contains(".isAfter("), "the missing fusion group lowered:\n{code}");
}

/// A program of its own names, given as globals (an inject entry, as a runner's prelude gives
/// them): a `Vec3`, an `asset` function, a `date` with `add` / `format`, a `UIText`, a class with
/// `static _comps` and `_writeComp`, `f64` and `comptime` too. With no manifest it is bundled as
/// the plain code it is: run on node, it prints what the same code prints as one module, readable
/// and minified, fusion and owned values on. (With the SDK's manifest the same names are the SDK's:
/// the asset macro and the native owner's writes change what it prints.)
#[test]
fn a_program_with_sdk_shaped_names_of_its_own_runs_as_written() {
    let prelude = "export class Vec3 {\n  constructor(public x = 0, public y = 0, public z = 0) {}\n  add(v: Vec3): Vec3 { return new Vec3(this.x + v.x, this.y + v.y, this.z + v.z) }\n}\n\
export function asset(path: string): string { return \"asset:\" + path }\n\
export class DateValue {\n  constructor(public t: number) {}\n  add(n: number, unit: string): DateValue { return new DateValue(this.t + n * (unit === \"day\" ? 10 : 1)) }\n  format(p: string): string { return p + this.t }\n}\n\
export const date = (t: number): DateValue => new DateValue(t)\nexport const toMs = (v: DateValue): number => v.t\nexport const formatImpl = (ms: number, p: string): string => \"fused\" + ms\nexport const timeAgoImpl = (ms: number): string => \"ago\" + ms\n\
export const UIText = (...parts: unknown[]): string => parts.join(\"|\")\nexport const UIColumn = (...children: unknown[]): string => \"[\" + children.join(\",\") + \"]\"\n\
export function f64(x: number): number { return +x }\nexport const comptime = <F>(f: F): F => f\n";
    let main = "class Body {\n  static _comps = [\"velocity\"]\n  v = [1, 2, 3]\n  writes = 0\n  get velocity() { return { x: this.v[0], y: this.v[1], z: this.v[2] } }\n  _writeComp(_p: string, a: string, x: number) { this.writes += 100 }\n}\n\
const b = new Body()\nb.velocity.y = 7\nconsole.log(b.velocity.y, b.writes, String(Body._comps))\n\
console.log(asset(\"./logo.png\"), date(1).add(2, \"day\").format(\"t=\"), UIColumn(UIText(\"a\", \"b\"), UIText(`${1 + 1}`)))\n\
const v = new Vec3(1, 2, 3).add(new Vec3(1, 1, 1))\nconst half = comptime((x: number) => x / 2)\nconst k: f64 = f64(half(5))\nconsole.log(v.x, v.y, v.z, k)\n";
    let want = "2 0 velocity\nasset:./logo.png t=21 [a|b,2]\n2 3 4 2.5\n";
    let files = |main: &str| [("/main.ts", main), ("/prelude.ts", prelude)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    for minify in [false, true] {
        let input = Input { files: files(main), entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], minify, fuse: true, ..Default::default() };
        let out = bundle(input);
        assert!(out.error.is_none(), "{:?}", out.error);
        if let Some(got) = common::node(&out.code) {
            assert_eq!(got, want, "minify {minify}:\n{}", out.code);
        }
    }
    // The same code as one module, on node, is what it prints.
    let one = Input { files: [("/one.ts".to_string(), format!("{prelude}\n{main}"))].into(), entry: "/one.ts".into(), values: false, ..Default::default() };
    let out = bundle(one);
    assert!(out.error.is_none(), "{:?}", out.error);
    if let Some(got) = common::node(&out.code) {
        assert_eq!(got, want, "{}", out.code);
    }
    // With the SDK's manifest the names are the SDK's: `asset("./logo.png")` is a URL, `b.velocity.y`
    // is the owner's write.
    let input = Input { files: files(main), entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], fuse: true, vocab: common::sdk_vocab(), assets: [("./logo.png".to_string(), "https://x/logo.png".to_string())].into(), ..Default::default() };
    let out = bundle(input);
    assert!(out.error.is_none(), "{:?}", out.error);
    if let Some(got) = common::node(&out.code) {
        assert_ne!(got, want, "{}", out.code);
        assert!(got.contains("https://x/logo.png") && got.starts_with("2 100 "), "{got}");
    }
}

#[test]
fn an_unknown_field_is_an_error() {
    let mut v = common::sdk_vocab().unwrap();
    v["ui"]["chian"] = json!(["style"]);
    let err = run(UI_MAIN, Some(v)).error.expect("an unknown field must fail");
    assert!(err.contains("chian"), "the field is not named: {err}");
}
