//! `Output.modules`: the modules a bundle is made of, in the order the linker put their code in it,
//! a JSON module marked; what a client watches, or counts, without asking for the bundle's tree.

use std::collections::HashMap;

use chisel_core::{BundledModule, Hooks, Input, Output};

use crate::common;

fn files(list: &[(&str, &str)]) -> HashMap<String, String> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn paths(out: &Output) -> Vec<&str> {
    out.modules.iter().map(|m| m.path.as_str()).collect()
}

const PROJECT: &[(&str, &str)] = &[
    ("/main.ts", "import { greet } from \"./util\"\nimport type { Shape } from \"./types\"\nimport \"./unused\"\nconst s: Shape = { w: 2 }\nconsole.log(greet(s.w))\n"),
    ("/util.ts", "import data from \"./data.json\"\nexport const greet = (n: number) => data.greeting + n\n"),
    ("/data.json", "{ \"greeting\": \"hi \" }"),
    ("/types.ts", "export interface Shape { w: number }\n"),
    ("/unused.ts", "export const never = 1\n"),
    ("/sdk.ts", "export const VERSION = 1\n"),
];

/// Each module once, a module's code after the code of those it reads; the JSON module marked; a
/// module all of whose code is dropped listed, a module only types are imported from not.
#[test]
fn the_modules_of_a_bundle_in_its_order() {
    let out = common::bundle(Input { files: files(PROJECT), entry: "/main.ts".into(), inject: vec!["/sdk.ts".into()], ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(!out.code.contains("never") && !out.code.contains("VERSION"), "{}", out.code);
    // (A module imported for its side effects alone, which no module reads, may come after its
    // importer: docs/how-it-works.md, "Module order".)
    assert_eq!(paths(&out), ["/sdk.ts", "/data.json", "/util.ts", "/main.ts", "/unused.ts"]);
    assert_eq!(out.modules[1], BundledModule { path: "/data.json".into(), json: true });
    assert!(out.modules.iter().filter(|m| m.json).count() == 1);
    // On the wire: `{ path, json? }`.
    let json = serde_json::to_value(&out).unwrap();
    assert_eq!(json["modules"][1], serde_json::json!({ "path": "/data.json", "json": true }));
    assert_eq!(json["modules"][3], serde_json::json!({ "path": "/main.ts" }));
}

/// The same list, minified, as a source map or not, whatever the passes: the order is the linker's.
#[test]
fn the_list_does_not_depend_on_the_options() {
    let plain = common::bundle(Input { files: files(PROJECT), entry: "/main.ts".into(), inject: vec!["/sdk.ts".into()], ..Default::default() });
    let other = common::bundle(Input { files: files(PROJECT), entry: "/main.ts".into(), inject: vec!["/sdk.ts".into()], minify: true, sourcemap: true, fuse: true, ..Default::default() });
    assert_eq!(plain.modules, other.modules);
}

/// The entry that awaits at its top level runs last, and is last.
#[test]
fn an_entry_that_awaits_is_last() {
    let out = common::bundle(Input {
        files: files(&[("/main.ts", "import { a } from \"./a\"\nconsole.log(await Promise.resolve(a))\n"), ("/a.ts", "export const a = 1\n")]),
        entry: "/main.ts".into(),
        ..Default::default()
    });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(paths(&out), ["/a.ts", "/main.ts"]);
}

/// A client that reads its modules as the bundle needs them learns from the list which ones went
/// in (the loader is also asked for a module only types are imported from, which does not).
#[test]
fn a_loader_s_modules_are_listed() {
    let disk = files(PROJECT);
    let load = |key: &str| disk.get(key).cloned();
    let input = Input { files: files(&[("/main.ts", PROJECT[0].1)]), entry: "/main.ts".into(), ..Default::default() };
    let out = chisel_core::bundle(input, Hooks { load: Some(&load), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let mut listed = paths(&out);
    listed.sort();
    assert_eq!(listed, ["/data.json", "/main.ts", "/unused.ts", "/util.ts"]);
}

/// A build that fails, and a scan, list none (and the wire has no field).
#[test]
fn a_failed_build_lists_none() {
    let out = common::bundle(Input { files: files(&[("/main.ts", "import { x } from \"./gone\"\nconsole.log(x)\n")]), entry: "/main.ts".into(), ..Default::default() });
    assert!(out.error.is_some() && out.modules.is_empty());
    assert!(serde_json::to_value(&out).unwrap().get("modules").is_none());
    let scan = common::bundle(Input { files: files(PROJECT), scan: true, ..Default::default() });
    assert!(scan.modules.is_empty());
}
