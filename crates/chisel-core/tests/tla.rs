//! Top-level `await` in the entry module: its code is the body of an async function the bundle
//! calls after every other module's code, as ES runs a module nothing imports. Each program is
//! bundled (readable and minified) and run on node, and prints what node prints for the same
//! modules unbundled (on QuickJS and JavaScriptCore too where they are given).

use std::collections::HashMap;

use chisel_core::Input;

use crate::common;

fn bundle(files: &[(&str, &str)], minify: bool) -> chisel_core::Output {
    let map: HashMap<String, String> = files.iter().map(|(k, v)| (format!("/{k}"), v.to_string())).collect();
    common::bundle(Input { files: map, entry: "/main.mjs".into(), minify, ..Default::default() })
}

fn same_as_node(files: &[(&str, &str)]) {
    let want = common::node_files(files, "main.mjs");
    for minify in [false, true] {
        let out = bundle(files, minify);
        assert!(out.error.is_none(), "{:?}", out.error);
        let Some(want) = &want else { continue };
        assert_eq!(&common::node(&out.code).unwrap(), want, "minify {minify}:\n{}", out.code);
        for (engine, got) in common::other_engines(&out.code) {
            assert_eq!(&got, want, "{engine}, minify {minify}:\n{}", out.code);
        }
    }
}

/// The entry waits for its promises, in the order of its statements and of the promise jobs; the
/// modules it imports run first, their effects too (a module imported for its effects alone, which
/// chisel's order would otherwise put after its importer).
#[test]
fn the_entry_awaits() {
    same_as_node(&[
        (
            "main.mjs",
            "import \"./setup.mjs\"\nimport { load, log } from \"./lib.mjs\"\n\
log(\"main start\")\nPromise.resolve().then(() => log(\"a job queued first\"))\n\
const data = await load(3)\nlog(\"loaded\", data.join())\n\
for await (const x of (async function* () { yield 1; yield 2 })()) log(\"item\", x)\n\
function late() { return \"a function declared below its use\" }\nlog(late())\nconst later = await 1\nlog(\"later\", later)\n\
let n = 0\nwhile (n < 3) n += await Promise.resolve(1)\nlog(\"n\", n)\n",
        ),
        ("setup.mjs", "globalThis.trace = []\nconsole.log(\"setup\")\n"),
        ("lib.mjs", "export function log(...a) { console.log(...a) }\nexport async function load(k) { const out = []; for (let i = 0; i < k; i++) out.push(await Promise.resolve(i)); return out }\n"),
    ]);
}

/// A rejection the entry does not catch ends it where ES's would; one it catches does not.
#[test]
fn the_entry_catches_what_it_awaits() {
    same_as_node(&[("main.mjs", "try { await Promise.reject(new Error(\"no\")) } catch (e) { console.log(\"caught\", e.message) }\nconsole.log(\"after\")\n")]);
}

/// The bundle of an entry that awaits needs no module around it: run as a plain script (what a
/// host evaluates), it runs.
#[test]
fn the_bundle_is_a_script() {
    let out = bundle(&[("main.mjs", "const v = await Promise.resolve(41)\nconsole.log(v + 1)\n")], true);
    assert!(out.error.is_none(), "{:?}", out.error);
    if let Some(got) = common::node_files(&[("main.cjs", &out.code)], "main.cjs") {
        assert_eq!(got, "42\n");
    }
}

/// A module that imports the entry that awaits (a cycle through it) is an error: the entry's
/// bindings are an async function's.
#[test]
fn a_module_that_imports_the_entry_is_an_error() {
    let out = bundle(&[("main.mjs", "import { f } from \"./a.mjs\"\nexport const x = await 1\nconsole.log(f())\n"), ("a.mjs", "import { x } from \"./main.mjs\"\nexport const f = () => x\n")], false);
    let e = out.error.expect("a cycle through the entry that awaits");
    assert!(e.starts_with("/a.mjs: imports /main.mjs, the entry module, which awaits at its top level"), "{e}");
}
