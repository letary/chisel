//! The bytecode back end as a client outside this crate calls it (a runner that bundles and runs a
//! program): `bytecode_with` and its options, the debug section left out, and `table`, the
//! declared types as the engine takes them, for a caller that calls the engine itself.

use chisel_core::{Hooks, Input, Tree};
use chisel_tsundere::Options;

const MAIN: &str = "function area(w: f64, h: f64): f64 { return w * h }\nconsole.log(area(2, 3))\n";
const PRELUDE: &str = "export type f64 = number\nexport function f64(x: number): number { return +x }\n";

fn has(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

#[test]
fn a_file_without_its_debug_section() {
    let files = [("/main.ts", MAIN), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], ..Default::default() };
    let mut made = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let full = chisel_tsundere::bytecode_with(tree, &Options::default()).unwrap();
                let bare = chisel_tsundere::bytecode_with(tree, &Options { debug: false }).unwrap();
                let table = chisel_tsundere::table(tree.types);
                let direct = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &tsundere_vm::bundler::Options { debug: false, ..Default::default() }).unwrap();
                made = Some((full, bare, direct.0, direct.1));
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let (full, bare, direct, used) = made.unwrap();
    assert!(tsundere_vm::file::is_bytecode(&bare) && full.starts_with(&bare) && bare.len() < full.len());
    assert!(has(&full, "/main.ts") && !has(&bare, "/main.ts"));
    assert_eq!(bare, direct);
    // `w`, `h` and the result of `area`: the table typed the file.
    assert_eq!((used.kept, used.dropped.len()), (3, 0), "{:?}", used.dropped);
}

/// `...xs: f64[]`: the annotation is on the rest pattern, not on its name. It is a hint of the
/// binding as any other parameter's is, so the element read is a guarded one and flows into the
/// typed `s`; without it the check refuses the program (`s` is f64, but this value is dynamic).
#[test]
fn a_rest_parameter_declared_a_dense_array_is_a_hint() {
    let main = "function total(...xs: f64[]) {\n  let s: f64 = 0\n  for (let i: i32 = 0; i < xs.length; i++) s = s + xs[i]\n  return s\n}\nconsole.log(total(1, 2, 3.5), total())\n";
    let prelude = "export type f64 = number\nexport type i32 = number\n";
    let files = [("/main.ts", main), ("/prelude.ts", prelude)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], ..Default::default() };
    let mut made = false;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| made = chisel_tsundere::bytecode_with(tree, &Options::default()).is_ok()),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(made);
}

/// A gate (`f64(x)`) and a typed function are small functions too, and stay calls: the engine
/// knows them by their declarations (the gate's call is what converts, the typed function's call
/// is direct), so written out at a call they would take the declared types with them.
#[test]
fn a_gate_and_a_typed_function_stay_calls() {
    let main = "function half(x: f64): f64 { return x / 2 }\nfunction f(v: unknown): f64 {\n  const n: f64 = f64(v)\n  return half(n) + half(n * 2)\n}\nconsole.log(f(3))\n";
    let files = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], fuse: true, ..Default::default() };
    let mut used = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                used = Some(tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &Default::default()).unwrap().1);
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let used = used.unwrap();
    // `x` and the result of `half`, the result of `f`, `n`: every one typed, the gate called.
    assert_eq!((used.kept, used.dropped.len(), used.gates), (4, 0, 1), "{:?}", used.dropped);
}

/// `number` on a field of an ordinary class, a property of an interface and a parameter reaches
/// the engine as a hint: the arithmetic on them is typed code (`MulF`, `SubF`), each read
/// converted.
#[test]
fn a_number_is_a_hint_for_the_engine() {
    let main = "interface Hit { amount: number }\nclass Body {\n  hp: number = 100\n  speed = 3\n  step(dt: number, h: Hit) { this.hp = this.hp - dt * this.speed - h.amount * 2 }\n}\nconst b = new Body()\nb.step(0.5, { amount: 1 })\nconsole.log(b.hp)\n";
    let files = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], number_hints: true, ..Default::default() };
    let mut text = String::new();
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                assert!(!tree.types.declared(), "a number alone asks for no check");
                let table = chisel_tsundere::table(tree.types);
                let (bytes, _) = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &Default::default()).unwrap();
                text = tsundere_vm::file::disassemble(&bytes).unwrap_or_default();
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    // Each property is read and converted by one instruction; the parameter by a gate.
    assert!(text.contains("MulF") && text.contains("SubF") && text.matches("GetPropN").count() >= 3 && text.contains("ToF64"), "{text}");
    // Off unless the build asks: the same program is generic code.
    let files = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], ..Default::default() };
    let mut plain = String::new();
    let out = chisel_core::bundle(
        input,
        Hooks {
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                let (bytes, _) = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &Default::default()).unwrap();
                plain = tsundere_vm::file::disassemble(&bytes).unwrap_or_default();
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(!plain.contains("MulF") && !plain.contains("ToF64"), "{plain}");
}

/// A property of an interface or an object literal type declared `f64` / `i32` and not optional
/// reaches the engine as a typed number (`Hint::TypedNumber`, the engine's `Hint::Typed`): its read
/// off a predicted object is a typed field's (`GetFieldNF` / `GetFieldNW`), and a literal passed
/// for the type is made in its typed layout, an `i32` taking 2.9 as 2 (the engine's
/// docs/objects.md, "Literal layouts"). An optional one (`r?: f64`, `f64 | undefined`) is a
/// number's hint, as `number` is (`GetPropN`), and only with `number_hints`; the typed ones are
/// types, kept without.
#[test]
fn a_property_declared_f64_or_i32_is_a_typed_number() {
    use chisel_core::types::{Hint, NumType};
    let prelude = "export type f64 = number\nexport type i32 = number\n";
    let main = "interface Body { x: f64; n: i32; r?: f64; u: f64 | undefined; w: number }\n\
function step(b: Body, dt: number): number {\n  return b.x * dt + b.n * 2 + b.w * 3\n}\n\
function area(s: { w: f64; h: i32 }): number {\n  return s.w * s.h\n}\n\
console.log(step({ x: 1.5, n: 2.9, u: undefined, w: 4 }, 2), area({ w: 0.5, h: 3.7 }))\n";
    let build = |number_hints: bool| {
        let files = [("/main.ts", main), ("/prelude.ts", prelude)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], number_hints, ..Default::default() };
        let mut made = None;
        let out = chisel_core::bundle(
            input,
            Hooks {
                check: Some(&chisel_tsundere::check),
                tree: Some(&mut |tree: Tree| {
                    let objects: Vec<Hint> = tree.types.hints.values().filter(|h| matches!(h, Hint::Object(_))).cloned().collect();
                    let table = chisel_tsundere::table(tree.types);
                    let (bytes, used) = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &Default::default()).unwrap();
                    let text = tsundere_vm::file::disassemble(&bytes).unwrap_or_default();
                    made = Some((objects, tree.types.declared(), text, used, chisel_tsundere::bytecode_with(tree, &Options { debug: false }).unwrap()));
                }),
                ..Default::default()
            },
        );
        assert!(out.error.is_none(), "{:?}", out.error);
        made.unwrap()
    };
    let typed = |n: &str, k| (n.to_string(), Hint::TypedNumber(k));
    let number = |n: &str| (n.to_string(), Hint::Number);
    let (objects, declared, text, used, file) = build(true);
    let body = Hint::Object(vec![typed("x", NumType::F64), typed("n", NumType::I32), number("r"), number("u"), number("w")]);
    let rect = Hint::Object(vec![typed("w", NumType::F64), typed("h", NumType::I32)]);
    assert!(objects.contains(&body) && objects.contains(&rect), "{objects:?}");
    // A property's `f64` / `i32` is a declared type: the modules are checked.
    assert!(declared);
    assert!(used.dropped.is_empty(), "{:?}", used.dropped);
    let count = |lines: &[&str], op: &str| lines.iter().filter(|l| l.split_whitespace().nth(1) == Some(op)).count();
    let (step, area) = (function(&text, "step"), function(&text, "area"));
    assert_eq!((count(&step, "GetFieldNF"), count(&step, "GetFieldNW"), count(&step, "GetPropN")), (1, 1, 1), "{}", step.join("\n"));
    assert_eq!((count(&area, "GetFieldNF"), count(&area, "GetFieldNW")), (1, 1), "{}", area.join("\n"));
    // The literals passed for the types are made in their typed layouts.
    assert!(text.contains("typed {x: F64, n: I32, u, w}") && text.contains("typed {w: F64, h: I32}"), "{text}");
    tsundere_vm::file::verify(&file).unwrap();
    if let Ok(tsun) = std::env::var("TSUN_DEV") {
        let path = std::env::temp_dir().join(format!("chisel-props-{}.tsb", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let run = std::process::Command::new(tsun).arg("run").arg(&path).output().unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        // `n` and `h` are int32s: 1.5 * 2 + 2 * 2 + 4 * 3, 0.5 * 3 (node prints 20.8 1.85).
        assert_eq!(String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"), "19 1.5\n");
    }
    // Without `number_hints` the numbers' hints are gone, the typed numbers stay: `area` reads both
    // typed, `step` its `n` (`b.x * dt` is generic code there: `dt` is a `number`, no hint now).
    let (objects, _, text, _, _) = build(false);
    assert!(objects.contains(&Hint::Object(vec![typed("x", NumType::F64), typed("n", NumType::I32)])) && objects.contains(&rect), "{objects:?}");
    let (step, area) = (function(&text, "step"), function(&text, "area"));
    assert_eq!((count(&area, "GetFieldNF"), count(&area, "GetFieldNW")), (1, 1), "{}", area.join("\n"));
    assert_eq!((count(&step, "GetFieldNW"), count(&step, "GetPropN")), (1, 0), "{}", step.join("\n"));
}

/// The instructions of the function `f` in a disassembly.
fn function<'a>(text: &'a str, f: &str) -> Vec<&'a str> {
    text.lines().skip_while(|l| !l.contains(&format!(" {f} "))).skip(1).take_while(|l| !l.starts_with("fn ")).collect()
}

/// The whole chain, source to bytecode: an object the inliner writes out as its fields leaves
/// locals the engine types as the fields were (`inline::field_local`,
/// `TypeTable::field_locals`). Integer literals in a struct's `f64` fields used to make every
/// operation after them generic.
#[test]
fn a_struct_written_out_as_locals_is_typed_arithmetic() {
    let main = "class Vec3 implements Struct {\n  x: f64; y: f64; z: f64\n  constructor(x: number, y: number, z: number) { this.x = x; this.y = y; this.z = z }\n  cross(o: Vec3): Vec3 { return new Vec3(this.y * o.z - this.z * o.y, this.z * o.x - this.x * o.z, this.x * o.y - this.y * o.x) }\n  scale(k: f64): Vec3 { return new Vec3(this.x * k, this.y * k, this.z * k) }\n  dot(o: Vec3): f64 { return this.x * o.x + this.y * o.y + this.z * o.z }\n}\nfunction shade(k: f64, n: any): f64 {\n  const forward = new Vec3(0, 0, 1), up = new Vec3(0, 1, 0)\n  const right = forward.cross(up).scale(k)\n  const loose = new Vec3(n.a, n.b, 1)\n  return right.dot(new Vec3(1, 2, 3)) + right.x + loose.dot(right)\n}\nconsole.log(shade(0.5, { a: 1, b: 2 }))\n";
    let files = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], fuse: true, ..Default::default() };
    let mut text = String::new();
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                let (bytes, _) = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &Default::default()).unwrap();
                text = tsundere_vm::file::disassemble(&bytes).unwrap_or_default();
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    // The objects are gone from `shade`: no `new`, its vectors are locals.
    assert!(out.code.contains("function shade") && !out.code[out.code.find("function shade").unwrap()..].contains("new Vec3"), "{}", out.code);
    let shade: Vec<&str> = text.lines().skip_while(|l| !l.contains(" shade ")).skip(1).take_while(|l| !l.starts_with("fn ")).collect();
    let count = |ops: &[&str]| shade.iter().filter(|l| l.split_whitespace().nth(1).is_some_and(|op| ops.contains(&op))).count();
    let generic = count(&["Add", "Sub", "Mul", "Div", "AddK", "SubK", "MulK", "DivK", "Neg"]);
    let typed = count(&["AddF", "SubF", "MulF", "DivF", "AddKF", "SubKF", "MulKF", "DivKF"]);
    assert_eq!(generic, 0, "generic arithmetic in shade:\n{}", shade.join("\n"));
    assert!(typed >= 8, "{}", shade.join("\n"));
    // What is no number by the compiler's own knowledge (`n.a`) is converted where it is written.
    assert!(count(&["ToF64"]) >= 2, "{}", shade.join("\n"));
}

/// A place declared an array of anything (or a tuple) reaches the engine as a hint of its
/// `length`: the usual loop's bound is read as an int32 and compared so, with no other declaration.
#[test]
fn an_array_s_length_is_an_int32_for_the_engine() {
    let main = "class Enemy { hp = 1 }\nfunction alive(list: Enemy[], extra: readonly [Enemy, Enemy]): number {\n  let n = 0\n  for (let i = 0; i < list.length; i++) if (list[i].hp > 0) n++\n  for (let j = 0; j < extra.length; j++) if (extra[j].hp > 0) n++\n  return n\n}\nconst a = new Enemy()\nconsole.log(alive([a, a], [a, a]), alive([], [a, a]))\n";
    let files = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], ..Default::default() };
    let mut text = String::new();
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                let (bytes, _) = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &table, &Default::default()).unwrap();
                text = tsundere_vm::file::disassemble(&bytes).unwrap_or_default();
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let alive: Vec<&str> = text.lines().skip_while(|l| !l.contains(" alive ")).skip(1).take_while(|l| !l.starts_with("fn ")).collect();
    let count = |op: &str| alive.iter().filter(|l| l.split_whitespace().nth(1) == Some(op)).count();
    assert_eq!((count("GetLenW"), count("JLtW"), count("JLt")), (2, 2, 0), "{}", alive.join("\n"));
}

/// The table with what chisel inferred (`chisel_core::infer`) taken out: the annotations' alone.
fn written(t: &chisel_core::types::Types) -> chisel_core::types::Types {
    let mut w = t.clone();
    for at in t.inferred.keys() {
        w.hints.remove(at);
        w.predicted.remove(at);
        w.hint_results.remove(at);
        w.predicted_results.remove(at);
    }
    for (pos, name) in t.inferred_fields.keys() {
        if let Some(f) = w.fields.get_mut(pos) {
            f.retain(|(n, _)| n != name);
        }
    }
    w.fields.retain(|_, f| !f.is_empty());
    w
}

/// What chisel infers of the places nobody annotated (a loop's element, a callback's parameter,
/// a field typed by its initialiser, a binding read off a chain of fields) reaches the engine as
/// the annotations' hints do: the engine takes them, the file verifies, and the program prints
/// what its text prints (with `TSUN_DEV`, the engine's `tsun-dev` binary: the run is skipped
/// without it).
#[test]
fn what_chisel_infers_reaches_the_engine() {
    let main = "class P {\n  tag = \"p\"\n  constructor(public x: number, public y: number) {}\n}\nclass Body {\n  name = \"b\"\n  pos = new P(1, 2)\n  step(k: number) { this.pos.x += k }\n}\nclass World { bodies: Body[] = [] }\nconst w = new World()\nfor (let i = 0; i < 3; i++) w.bodies.push(new Body())\nlet sum = 0\nfor (const b of w.bodies) {\n  b.step(2)\n  const p = b.pos\n  sum += p.x * p.y\n}\nw.bodies.forEach((b, i) => { sum += b.pos.y * i })\nconsole.log(sum, w.bodies.length, w.bodies[0].pos.tag)\n";
    let files = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], minify: true, number_hints: true, ..Default::default() };
    let mut made = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let opts = tsundere_vm::bundler::Options { debug: false, ..Default::default() };
                let with = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &chisel_tsundere::table(tree.types), &opts).unwrap();
                let without = tsundere_vm::bundler::bytecode_tree(tree.module, tree.cm, tree.names, &chisel_tsundere::table(&written(tree.types)), &opts).unwrap();
                made = Some((tree.types.inferred.len() + tree.types.inferred_fields.len(), with, without));
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let (inferred, (file, with), (_, without)) = made.unwrap();
    assert!(inferred >= 4, "{inferred}");
    assert!(with.hints > without.hints, "{with:?}\n{without:?}");
    assert!(with.dropped.is_empty(), "{:?}", with.dropped);
    tsundere_vm::file::verify(&file).unwrap();
    if let Ok(tsun) = std::env::var("TSUN_DEV") {
        let path = std::env::temp_dir().join(format!("chisel-infer-{}.tsb", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let run = std::process::Command::new(tsun).arg("run").arg(&path).output().unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"), "24 3 p\n");
    }
}

/// An ordinary class's fields declared `f64` / `i32` reach the engine as its typed fields
/// (`TypeTable::field_types`): a contract as in a TypeScript source, every store converting (an
/// `i32` field takes 1.9 as 1: the engine's docs/language.md, "Typed fields"). One without an
/// initialiser fails the check at its place, as it fails a source's compile.
#[test]
fn an_ordinary_class_s_typed_fields_are_contracts() {
    let prelude = "export type f64 = number\nexport type i32 = number\n";
    let main = "class Body {\n  hp: f64 = 100\n  n: i32 = 0\n  name = \"b\"\n  hit(k: number) { this.hp = this.hp - k; this.n = this.n + 1 }\n}\nconst b = new Body()\nb.hit(2.5)\n;(b as any).n = 1.9\nconsole.log(b.hp, b.n)\n";
    let input = |main: &str| {
        let files = [("/main.ts", main), ("/prelude.ts", prelude)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], minify: true, ..Default::default() }
    };
    let mut made = None;
    let out = chisel_core::bundle(
        input(main),
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                let typed: Vec<Vec<(String, tsundere_vm::bundler::NumType)>> = table.field_types.values().cloned().collect();
                made = Some((typed, chisel_tsundere::bytecode_with(tree, &Options { debug: false }).unwrap()));
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let (typed, file) = made.unwrap();
    use tsundere_vm::bundler::NumType::{F64, I32};
    assert_eq!(typed, vec![vec![("hp".to_string(), F64), ("n".to_string(), I32)]]);
    tsundere_vm::file::verify(&file).unwrap();
    if let Ok(tsun) = std::env::var("TSUN_DEV") {
        let path = std::env::temp_dir().join(format!("chisel-fields-{}.tsb", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let run = std::process::Command::new(tsun).arg("run").arg(&path).output().unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"), "97.5 1\n");
    }
    // Declared without an initialiser: the module's error, at the field.
    let bad = "class Bad {\n  x: f64\n  constructor() { this.x = 1 }\n}\nconsole.log(new Bad().x)\n";
    let out = chisel_core::bundle(input(bad), Hooks { check: Some(&chisel_tsundere::check), ..Default::default() });
    let e = out.error.expect("the check fails the build");
    assert!(e.starts_with("/main.ts:2:3: the field `x` is declared f64: a typed field has an initialiser"), "{e}");
}
