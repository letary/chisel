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
