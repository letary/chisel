//! Owned values (`chisel_core::values`) on the tsundere engine: every program of chisel-core's
//! `tests/values_programs.rs` bundled with the pass (with the back end's check and evaluator,
//! minified and readable, with the struct inliner and without) and run as text, as its bytecode
//! file and as that file compiled (`TSUN_DEV`: the engine's `tsun-dev` binary, `TSUN_DEV_JIT`: one
//! built with its JIT; a run whose binary is not given is skipped). Each prints what it prints on
//! node with the pass, and, where the rule changes nothing, without it. The file verifies.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::{Format, Input};

#[path = "../../chisel-core/tests/values_programs.rs"]
mod programs;

use programs::{Want, PROGRAMS, SHAPES, SHOW};

const VEC: &str = include_str!("../../../fixtures/math-sdk/vec.ts");
const QUAT: &str = include_str!("../../../fixtures/math-sdk/quat.ts");
const MAT4: &str = include_str!("../../../fixtures/math-sdk/mat4.ts");
const TYPED: &str = include_str!("../../../fixtures/math-sdk/typed.ts");
const INJECT: &str = include_str!("../../../fixtures/math-sdk/inject.ts");

fn input(main: &str, values: bool, fuse: bool, minify: bool) -> Input {
    let files: HashMap<String, String> = [("/main.ts", main), ("/sdk/inject.ts", INJECT), ("/sdk/vec.ts", VEC), ("/sdk/quat.ts", QUAT), ("/sdk/mat4.ts", MAT4), ("/sdk/typed.ts", TYPED)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Input {
        files,
        entry: "/main.ts".into(),
        scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify,
        fuse,
        number_hints: false, values,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false,
        flatten_ui: false,
        vocab: Some(serde_json::from_str(include_str!("../../../fixtures/vocab.json")).unwrap()),
        names: None,
        comptime: Default::default(), host: None,
    }
}

static N: AtomicUsize = AtomicUsize::new(0);

fn run(cmd: &mut Command, what: &str) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{what} failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

fn file(ext: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("chisel-values-tsun-{}-{}.{ext}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn every_program_prints_the_same_on_the_engine() {
    let tsun = std::env::var("TSUN_DEV").ok();
    let jit = std::env::var("TSUN_DEV_JIT").ok();
    if tsun.is_none() && jit.is_none() {
        eprintln!("TSUN_DEV / TSUN_DEV_JIT not given: the engine's runs are skipped");
    }
    for (name, main, want) in PROGRAMS {
        let main = format!("{SHOW}{SHAPES}{main}");
        let node = |code: &str| run(Command::new("node").arg(file("mjs", code.as_bytes())), "node");
        let reference = match want {
            Want::Same => {
                let before = chisel_tsundere::bundle(input(&main, false, false, false), false).0;
                assert!(before.error.is_none(), "{name}: {:?}", before.error);
                node(&before.code)
            }
            Want::Rule(w) => w.to_string(),
        };
        for (fuse, minify) in [(false, true), (true, true), (true, false)] {
            let (out, tsb) = chisel_tsundere::bundle(input(&main, true, fuse, minify), true);
            assert!(out.error.is_none(), "{name}: {:?}", out.error);
            let tsb = tsb.unwrap_or_else(|| panic!("{name}: no bytecode file: {:?}", out.diagnostics));
            assert_eq!(node(&out.code), reference, "{name}: node, fuse {fuse}, minify {minify}\n{}", out.code);
            let (js, tb) = (file("js", out.code.as_bytes()), file("tsb", &tsb));
            if let Some(t) = &tsun {
                run(Command::new(t).arg("verify").arg(&tb), "verify");
                assert_eq!(run(Command::new(t).arg("run").arg(&js), "the text"), reference, "{name}: text, fuse {fuse}, minify {minify}\n{}", out.code);
                assert_eq!(run(Command::new(t).arg("run").arg(&tb), "the bytecode"), reference, "{name}: bytecode, fuse {fuse}, minify {minify}\n{}", out.code);
            }
            if let Some(j) = &jit {
                assert_eq!(run(Command::new(j).arg("run").arg(&tb), "the JIT"), reference, "{name}: JIT, fuse {fuse}, minify {minify}\n{}", out.code);
            }
            let _ = std::fs::remove_file(js);
            let _ = std::fs::remove_file(tb);
        }
    }
}
