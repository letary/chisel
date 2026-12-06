//! Compile-time evaluation without an engine (`comptime.rs`): the wrappers go and nothing is
//! evaluated, the program the same; an evaluator's data written back (a stand-in evaluator here,
//! the engine's in crates/chisel-tsundere/tests/comptime.rs); an evaluator that cannot run folds
//! nothing and says so.

use crate::common;

use std::cell::Cell;
use std::collections::HashMap;

use chisel_core::comptime::{Data, Failure, Options, Sandbox};
use chisel_core::{Format, Hooks, Input, Output};

const COMPTIME: &str = "const emitSymbol: unique symbol = Symbol(\"comptime.emit\");\nexport const comptime = Object.assign(<F,>(f: F): F => f, { emit: emitSymbol } as { readonly emit: typeof emitSymbol });\n";
const INJECT: &str = "export { comptime } from \"./comptime\";\n";
const MAIN: &str = "class B { n = 1; [comptime.emit]() { return { n: this.n }; } }\n\
const make = comptime((n: number) => { const b = new B(); b.n = n; return b; });\n\
const pair = comptime((a: number, b: number) => [a, b]);\n\
const later = comptime(() => pair(1, 2))();\n\
function f(x: number) { return [make(x).n, pair(3, 4), pair(3, 4), pair(x, 1), make(5).n]; }\n\
console.log(JSON.stringify([f(2), later]));\n";

fn input(minify: bool, options: Options) -> Input {
    let files: HashMap<String, String> = [("/main.ts", MAIN), ("/sdk/comptime.ts", COMPTIME), ("/sdk/inject.ts", INJECT)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Input { files, entry: "/main.ts".into(), scan: false, inject: vec!["/sdk/inject.ts".into()], format: Format::Esm, minify, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: options, host: None }
}

fn run(code: &str) -> Option<String> {
    let path = std::env::temp_dir().join(format!("chisel-comptime-core-{}-{}.mjs", std::process::id(), code.len()));
    std::fs::write(&path, code).unwrap();
    let out = std::process::Command::new("node").arg(&path).output();
    let _ = std::fs::remove_file(&path);
    let out = out.ok()?;
    assert!(out.status.success(), "{}\n{code}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8(out.stdout).unwrap())
}

#[test]
fn without_an_evaluator_the_wrappers_go_and_nothing_is_evaluated() {
    for minify in [false, true] {
        let out = common::bundle(input(minify, Options::default()));
        assert!(out.error.is_none() && out.diagnostics.is_empty(), "{:?} {:?}", out.error, out.diagnostics);
        // No wrapper, no marker, no build-only method; every call still a call.
        assert!(!out.code.contains("comptime") && !out.code.contains("Symbol("), "{}", out.code);
        if !minify {
            assert!(out.code.contains("pair(3, 4)") && out.code.contains("(()=>pair(1, 2))()") && !out.code.contains("[emit"), "{}", out.code);
        }
        if let Some(text) = run(&out.code) {
            assert_eq!(text, "[[2,[3,4],[3,4],[2,1],5],[1,2]]\n");
        }
    }
}

/// A stand-in for the engine: `[i, -0]` for the `i`-th expression (the evaluator sees each
/// distinct one once).
fn stand_in(sb: &Sandbox, calls: &Cell<usize>) -> Result<Vec<Result<Data, Failure>>, String> {
    calls.set(calls.get() + 1);
    assert!(sb.count >= 1);
    // The program is one, with the prelude and the runtime the evaluator relies on.
    let mut text = Vec::new();
    {
        let cm: swc_core::common::sync::Lrc<swc_core::common::SourceMap> = Default::default();
        let mut e = swc_core::ecma::codegen::Emitter { cfg: Default::default(), cm: cm.clone(), comments: None, wr: swc_core::ecma::codegen::text_writer::JsWriter::new(cm, "\n", &mut text, None) };
        e.emit_module(sb.module).unwrap();
    }
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("__chisel_tick(") && text.contains("globalThis.__chisel_comptime"), "{text}");
    Ok((0..sb.count).map(|i| Ok(Data::Array(vec![Data::Number(i as f64), Data::Number(-0.0)]))).collect())
}

#[test]
fn an_evaluator_s_values_are_written_back_once_a_module() {
    let calls = Cell::new(0);
    let eval = |sb: &Sandbox| stand_in(sb, &calls);
    let out: Output = chisel_core::bundle(input(false, Options::default()), Hooks { comptime: Some(&eval), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(calls.get(), 1);
    // Three distinct expressions (`later`'s, `pair(3, 4)` twice, `make(5).n`): `later` holds its
    // own, `pair(3, 4)` is one binding for both calls.
    assert_eq!(out.code.matches("const __chisel_ct").count(), 2, "{}", out.code);
    assert!(out.code.contains("-0"), "{}", out.code);
    assert!(out.code.contains("pair(x, 1)") && out.code.contains("make(x).n"), "{}", out.code);
}

#[test]
fn an_evaluator_that_cannot_run_folds_nothing_and_says_so() {
    let eval = |_: &Sandbox| -> Result<Vec<Result<Data, Failure>>, String> { Err("no engine for it in this process".into()) };
    let out = chisel_core::bundle(input(false, Options::default()), Hooks { comptime: Some(&eval), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.diagnostics, vec!["comptime: nothing was evaluated at build: no engine for it in this process".to_string()]);
    let plain = common::bundle(input(false, Options::default()));
    assert_eq!(out.code, plain.code);
}

#[test]
fn switched_off_nothing_is_asked() {
    let calls = Cell::new(0);
    let eval = |sb: &Sandbox| stand_in(sb, &calls);
    let out = chisel_core::bundle(input(false, Options { evaluate: false, ..Default::default() }), Hooks { comptime: Some(&eval), ..Default::default() });
    assert_eq!(calls.get(), 0);
    assert_eq!(out.code, common::bundle(input(false, Options::default())).code);
}
