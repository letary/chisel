//! The gates nobody wrote (`chisel_core::types::imply`): a typed place converts what flows into
//! it, so a module declares `f64` / `i32` and writes no `f64(...)` / `i32(...)`. The engine's check
//! names each conversion, chisel writes the gate's call into the module before linking, and from
//! there the program is the one with its gates written: no type is dropped in the tree, and node,
//! the engine's text and its bytecode file (`TSUN_DEV`: the engine's `tsun-dev` binary) print the
//! same.

use std::collections::HashMap;
use std::process::Command;

use chisel_core::{Hooks, Input, Tree};
use tsundere_vm::bundler as engine;

const PRELUDE: &str = "export type f64 = number\nexport type i32 = number\nexport function f64(x: number): number { return +x }\nexport function i32(x: number): number { return x | 0 }\n";

/// A walk in the style a game is written in: `f64` on the fields, on a few locals, no gate. It
/// reads a field of another object, a plain object's property, an `any`, `a || b`, puts int32
/// arithmetic into an `i32` and adds to one.
const WALK: &str = "class Leg {
  err: f64 = 0
  constructor(err: f64) { this.err = err }
}
const CFG = { reach: 1.5 }
function walk(legs: Leg[], n: i32, o: any): f64 {
  let air: i32 = 0
  let worst: f64 = 0
  for (let i: i32 = 0; i < n; i++) {
    const leg = legs[i]
    const e: f64 = leg.err
    const k: i32 = i * 2 + 1
    air += k
    worst = Math.max(worst, e)
  }
  const r: f64 = CFG.reach
  const s: f64 = o.s
  const pick: f64 = o.none || r
  let big: i32 = 2147483647
  big += n
  return worst + air + r + s + pick + big
}
console.log(walk([new Leg(2), new Leg(5)], 2, { s: \"4\" }))
";

fn build(prelude: &str) -> (String, Vec<u8>, engine::TableReport) {
    let files: HashMap<String, String> = [("/main.ts", WALK), ("/prelude.ts", prelude)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], minify: true, ..Default::default() };
    let mut made = None;
    let out = chisel_core::bundle(
        input,
        Hooks {
            check: Some(&chisel_tsundere::check),
            tree: Some(&mut |tree: Tree| {
                let table = chisel_tsundere::table(tree.types);
                made = Some(engine::bytecode_tree(tree.module, tree.cm, tree.names, &table, &engine::Options { debug: false, ..Default::default() }).unwrap());
            }),
            ..Default::default()
        },
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    let (file, used) = made.expect("the back end saw the tree");
    tsundere_vm::file::verify(&file).unwrap();
    (out.code, file, used)
}

#[test]
fn the_gates_a_module_left_out_are_written_in() {
    let (code, file, used) = build(PRELUDE);
    // Every declared type holds in the tree: the flows came with their gates.
    assert_eq!(used.dropped, [], "{code}");
    assert!(used.kept >= 9, "{} kept\n{code}", used.kept);
    // 5 + 4 + 1.5 + 4 + 1.5, and 2147483647 + 2 wrapped.
    let want = "-2147483631\n";
    let dir = std::env::temp_dir();
    let js = dir.join(format!("chisel-implied-{}.mjs", std::process::id()));
    let tsb = dir.join(format!("chisel-implied-{}.tsb", std::process::id()));
    std::fs::write(&js, &code).unwrap();
    std::fs::write(&tsb, &file).unwrap();
    let mut runs = Vec::new();
    if let Ok(o) = Command::new("node").arg(&js).output() {
        runs.push(("node", o));
    }
    if let Ok(tsun) = std::env::var("TSUN_DEV") {
        runs.push(("the text", Command::new(&tsun).arg("run").arg(&js).output().unwrap()));
        runs.push(("the bytecode", Command::new(&tsun).arg("run").arg(&tsb).output().unwrap()));
    }
    for (what, o) in runs {
        assert!(o.status.success(), "{what} failed: {}\n{code}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8(o.stdout).unwrap().replace("\r\n", "\n"), want, "{what}:\n{code}");
    }
    let _ = (std::fs::remove_file(js), std::fs::remove_file(tsb));
}

/// An SDK with no `i32` gate: the `f64` gates are written, an `i32` flow is left as it is and the
/// engine drops the types it reaches. Never a name the bundle does not have.
#[test]
fn a_gate_the_sdk_lacks_is_not_written() {
    let prelude = "export type f64 = number\nexport type i32 = number\nexport function f64(x: number): number { return +x }\n";
    let (code, _, used) = build(prelude);
    assert!(!used.dropped.is_empty(), "{code}");
    if let Ok(o) = Command::new("node").arg("--input-type=module").arg("-e").arg(&code).output() {
        assert!(o.status.success(), "{}\n{code}", String::from_utf8_lossy(&o.stderr));
    }
}

/// A method with typed parameters the bundler writes out at its call (`inline.rs`): the entry
/// converted the argument, so the body takes it through the gate, and the caller's typed result
/// still meets a typed value. (Without the gate the engine found a dynamic value in a typed
/// result, could blame no entry for it, and dropped every type of the bundle.)
#[test]
fn an_inlined_method_keeps_its_parameters_conversion() {
    let main = "class T {
  v: Float64Array = new Float64Array(4)
  k: f64 = 2
  seen: unknown[] = []
  free(vi: f64, d: f64): f64 { return vi + d + this.k }
  note(x: unknown): void { for (let j = 0; j < 1; j++) this.seen.push(x) }
  accel(n: i32): f64 {
    const v = this.v
    let s = 0
    for (let i: i32 = 0; i < n; i++) {
      const vi = v[i]
      this.note(vi)
      let a = this.free(vi, 2)
      a = Math.min(a, this.free(vi, 3))
      s += a
    }
    return s
  }
}
const t = new T()
t.v[1] = 5
console.log(t.accel(4), t.accel(2))
";
    for fuse in [false, true] {
        let files: HashMap<String, String> = [("/main.ts", main), ("/prelude.ts", PRELUDE)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let input = Input { files, entry: "/main.ts".into(), inject: vec!["/prelude.ts".into()], minify: true, fuse, ..Default::default() };
        let mut made = None;
        let out = chisel_core::bundle(
            input,
            Hooks {
                check: Some(&chisel_tsundere::check),
                tree: Some(&mut |tree: Tree| {
                    let table = chisel_tsundere::table(tree.types);
                    made = Some(engine::bytecode_tree(tree.module, tree.cm, tree.names, &table, &engine::Options { debug: false, ..Default::default() }).unwrap());
                }),
                ..Default::default()
            },
        );
        assert!(out.error.is_none(), "{:?}", out.error);
        let (file, used) = made.unwrap();
        assert_eq!(used.dropped, [], "fuse {fuse}:\n{}", out.code);
        assert!(used.kept >= 3, "fuse {fuse}: {} kept\n{}", used.kept, out.code);
        // (0 + 5 + 0 + 0) + 4 * (2 + 2); 5 + 2 * 4.
        let want = "21 13\n";
        let dir = std::env::temp_dir();
        let js = dir.join(format!("chisel-inl-{}-{fuse}.mjs", std::process::id()));
        let tsb = dir.join(format!("chisel-inl-{}-{fuse}.tsb", std::process::id()));
        std::fs::write(&js, &out.code).unwrap();
        std::fs::write(&tsb, &file).unwrap();
        let mut runs = Vec::new();
        if let Ok(o) = Command::new("node").arg(&js).output() {
            runs.push(("node", o));
        }
        if let Ok(tsun) = std::env::var("TSUN_DEV") {
            runs.push(("the text", Command::new(&tsun).arg("run").arg(&js).output().unwrap()));
            runs.push(("the bytecode", Command::new(&tsun).arg("run").arg(&tsb).output().unwrap()));
        }
        for (what, o) in runs {
            assert!(o.status.success(), "{what} (fuse {fuse}) failed: {}\n{}", String::from_utf8_lossy(&o.stderr), out.code);
            assert_eq!(String::from_utf8(o.stdout).unwrap().replace("\r\n", "\n"), want, "{what}, fuse {fuse}:\n{}", out.code);
        }
        let _ = (std::fs::remove_file(js), std::fs::remove_file(tsb));
    }
}
