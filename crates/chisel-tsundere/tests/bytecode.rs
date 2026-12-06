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
