//! Namespace imports and exports (`import * as ns`, `export * as ns from`, `export * from`): each
//! program is bundled (readable and minified) and run on node, and what it prints is what node
//! prints for the same modules unbundled; on QuickJS and JavaScriptCore too where they are given
//! (`CHISEL_TEST_QJS`, `CHISEL_TEST_BUN`, as `tests/values.rs`).

use std::collections::HashMap;

use chisel_core::Input;

use crate::common;

fn bundle(files: &[(&str, &str)], minify: bool) -> String {
    let map: HashMap<String, String> = files.iter().map(|(k, v)| (format!("/{k}"), v.to_string())).collect();
    let out = common::bundle(Input { files: map, entry: "/main.mjs".into(), minify, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    out.code
}

/// The program prints on node what its modules print unbundled, readable and minified; the
/// readable bundle.
fn same_as_node(files: &[(&str, &str)]) -> String {
    let readable = bundle(files, false);
    let Some(want) = common::node_files(files, "main.mjs") else { return readable };
    for (minify, code) in [(false, readable.clone()), (true, bundle(files, true))] {
        let got = common::node(&code).unwrap();
        assert_eq!(got, want, "minify {minify}:\n{code}");
        for (engine, got) in common::other_engines(&code) {
            assert_eq!(got, want, "{engine}, minify {minify}:\n{code}");
        }
    }
    readable
}

const COUNTER: &str = "export let count = 0\nexport function inc() { count++ }\nexport const label = \"counter\"\nexport function unusedExport() { return \"never called\" }\nexport default function named() { return \"the default\" }\n";

#[test]
fn members_read_by_name_are_the_bindings_and_live() {
    let code = same_as_node(&[
        ("main.mjs", "import * as m from \"./counter.mjs\"\nconsole.log(m.count, m.label)\nm.inc()\nm[\"inc\"]()\nconsole.log(m.count, m.default())\n"),
        ("counter.mjs", COUNTER),
    ]);
    // Read by name, nothing needs the namespace object, and what no name reads is shaken out.
    assert!(!code.contains("__chisel_ns") && !code.contains("unusedExport") && !code.contains("never called"), "{code}");
}

#[test]
fn a_namespace_that_escapes_is_a_namespace_object() {
    let code = same_as_node(&[
        (
            "main.mjs",
            "import * as m from \"./counter.mjs\"\nimport * as k from \"./keys.mjs\"\n\
const o = m\nconsole.log(o.count)\nm.inc()\nconsole.log(o.count, m.count, o.default())\n\
const keys = (ns) => Object.keys(ns).join(\",\")\nconsole.log(keys(m), keys(k), JSON.stringify(k))\n\
for (const key in k) console.log(key, k[key])\n\
console.log(Object.prototype.toString.call(k), k[Symbol.toStringTag], Object.getPrototypeOf(k), Object.isExtensible(k), \"b\" in k, \"z\" in k, k.z)\n\
console.log(Object.getOwnPropertySymbols(k).length, Object.prototype.propertyIsEnumerable.call(k, Symbol.toStringTag), Object.keys({ ...k }).join())\n\
const pick = (name) => k[name]\nconsole.log(pick(\"B\"), pick(\"é\"), pick(\"default\"))\nconsole.log(m === o, { m }.m === m)\n",
        ),
        ("counter.mjs", COUNTER),
        ("keys.mjs", "export const b = 1, a = 2, B = 3, _ = 4, $ = 5, é = 6, a1 = 7, A = 8\nexport { b as \"key with space\" }\n"),
    ]);
    assert!(code.contains("__chisel_ns"), "{code}");
}

#[test]
fn writes_through_a_namespace_fail() {
    same_as_node(&[
        (
            "main.mjs",
            "import * as m from \"./counter.mjs\"\n\
const tries = [() => { m.count = 5 }, () => { m.count++ }, () => { delete m.count }, () => { m.extra = 1 }, () => { [m.count] = [1] }, () => { Object.defineProperty(m, \"count\", { value: 1 }) }]\n\
for (const t of tries) { try { t(); console.log(\"no error\") } catch (e) { console.log(e.constructor.name) } }\nconsole.log(m.count)\n",
        ),
        ("counter.mjs", COUNTER),
    ]);
}

#[test]
fn nested_namespaces_and_star_exports() {
    let code = same_as_node(&[
        (
            "main.mjs",
            "import * as hub from \"./hub.mjs\"\nimport { counter, keys } from \"./hub.mjs\"\nimport def, * as all from \"./all.mjs\"\n\
console.log(hub.counter.label, hub.keys.a, counter.count, keys.b)\nhub.counter.inc()\nconsole.log(counter.count, hub.counter.count)\n\
console.log(Object.keys(hub).join(), Object.keys(all).join(), \"default\" in all, all.default, def)\n\
console.log(Object.keys(hub.keys).length, all.label)\n",
        ),
        ("hub.mjs", "export * as counter from \"./counter.mjs\"\nimport * as keys from \"./keys.mjs\"\nexport { keys }\n"),
        ("all.mjs", "export * from \"./counter.mjs\"\nexport * from \"./keys.mjs\"\nexport default 42\n"),
        ("counter.mjs", COUNTER),
        ("keys.mjs", "export const b = 1, a = 2\nexport default \"keys' own\"\n"),
    ]);
    // `Object.keys(all)` needs every export of the modules `all` passes on.
    assert!(code.contains("unusedExport"), "{code}");
}

/// A cycle through namespaces: each module's namespace object exists before either module runs
/// (ES: from the linking), so a module may hold the other's before it has run, and read it later.
/// (Which of the two runs first is chisel's module order, which a cycle may make other than ES's:
/// docs/how-it-works.md, "Module order".)
#[test]
fn circular_imports_through_namespaces() {
    same_as_node(&[
        ("main.mjs", "import { fa, bns } from \"./a.mjs\"\nimport * as b from \"./b.mjs\"\nconsole.log(fa(), b.fb(), Object.keys(b.self).join(), b.self.x, Object.keys(bns).join(), bns.y)\n"),
        ("a.mjs", "import * as b from \"./b.mjs\"\nexport const x = \"a.x\"\nexport function fa() { return \"fa:\" + b.y + \":\" + Object.keys(b).join() }\nexport const bns = b\n"),
        ("b.mjs", "import * as a from \"./a.mjs\"\nexport const y = \"b.y\"\nexport function fb() { return a.x + \"/\" + a.fa().length }\nexport const self = a\n"),
    ]);
}

/// An inject entry's namespace is a global namespace: read by name like an import's.
#[test]
fn an_inject_entry_s_namespace() {
    let files: HashMap<String, String> = [
        ("/main.ts", "console.log(math.add(1, 2), Object.keys(math).join())\n"),
        ("/sdk/inject.ts", "export * as math from \"./math\"\n"),
        ("/sdk/math.ts", "export const add = (a: number, b: number) => a + b\nexport const sub = (a: number, b: number) => a - b\n"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let out = common::bundle(Input { files, entry: "/main.ts".into(), inject: vec!["/sdk/inject.ts".into()], ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    if let Some(printed) = common::node(&out.code) {
        assert_eq!(printed, "3 add,sub\n");
    }
}
