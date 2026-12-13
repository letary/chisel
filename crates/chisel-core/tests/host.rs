//! Host imports (`host.rs`): `import { … } from "host:<bridge>"` named by the request's `host`
//! table, deduplicated, renamed, re-exported, tree-shaken and minified as bindings; their JS
//! lowering run on node against a fake global (present and absent); presence tests folded by
//! level; code that calls a bridge on its global is the code as written; the constant arguments
//! of the members the table marks `args`.

use std::collections::HashMap;

use chisel_core::host::Host;
use chisel_core::{Hooks, Input, Output, Resolved, Tree};

use crate::common;

fn files(list: &[(&str, &str)]) -> HashMap<String, String> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// The test's bridges: `gl` at level 2 (`getLayer` came in at 2, `motionSample` is optional,
/// `backend` a data property) and `nav`, which a host may lack (`min: 0`).
fn table(min: u32) -> Host {
    serde_json::from_value(serde_json::json!({
        "bridges": {
            "gl": { "global": "_creator", "min": min, "members": {
                "setPosition": { "params": ["u32", "f32", "f32", "f32"], "result": "void" },
                "getLayer": { "since": 2, "params": ["u32"], "result": "u32" },
                "findNode": { "params": ["u32"], "result": "string?" },
                "motionSample": { "optional": true, "result": "Float32Array?" },
                "backend": { "property": true },
                "delete": {}
            } },
            "nav": { "global": "_creatorNav", "members": { "load": { "params": ["u32"], "result": "u32" }, "ready": { "optional": true } } }
        }
    }))
    .unwrap()
}

fn build(list: &[(&str, &str)], host: Option<Host>, minify: bool) -> Output {
    common::bundle(Input { files: files(list), entry: "/main.ts".into(), minify, host, ..Default::default() })
}

fn ok(out: &Output) -> &str {
    assert!(out.error.is_none(), "{:?}", out.error);
    &out.code
}

/// A host for node: `_creator` (unless `gl` is false) and `_creatorNav` (with `nav`), each call
/// noted; after the bundle, the calls are printed.
fn run(code: &str, gl: bool, nav: bool) -> Option<String> {
    let mut prelude = String::from("globalThis.__calls = [];\nconst __note = (name) => (...a) => { __calls.push(name + '(' + a.join(',') + ')'); return name + a[0]; };\n");
    if gl {
        prelude += "globalThis._creator = { backend: 'webgl', setPosition: __note('setPosition'), getLayer: __note('getLayer'), findNode: __note('findNode'), delete: __note('delete') };\n";
    }
    if nav {
        prelude += "globalThis._creatorNav = { load: __note('load') };\n";
    }
    common::node(&format!("{prelude}{code}\nconsole.log('calls: ' + __calls.join(' '));\n"))
}

// ---- B: the imports in the module graph ------------------------------------------------------

/// One read per member for the whole bundle, whatever the modules call it; a member nothing
/// reaches is not read; a re-export passes a member on.
#[test]
fn imports_are_one_binding_each_renamed_and_re_exported() {
    let list = [
        ("/main.ts", "import { setPosition } from \"host:gl\"\nimport { place, layer } from \"./a\"\nsetPosition(1, 2, 3, 4)\nplace(5)\nconsole.log(layer(3))\n"),
        ("/a.ts", "import { setPosition as move, findNode } from \"host:gl\"\nexport { getLayer as layer } from \"host:gl\"\nexport function place(id: number) { move(id, 0, 0, 0) }\nexport function unused() { return findNode(1) }\n"),
    ];
    for minify in [false, true] {
        let out = build(&list, Some(table(2)), minify);
        let code = ok(&out);
        assert_eq!(code.matches(".setPosition").count(), 1, "{code}");
        assert_eq!(code.matches(".getLayer").count(), 1, "{code}");
        assert!(!code.contains("findNode"), "an import nothing reaches is dropped: {code}");
        assert!(!code.contains("import"), "{code}");
        let host = &out.host["gl"];
        assert_eq!(host.imports, ["getLayer", "setPosition"]);
        assert!(!host.global);
        assert_eq!(run(code, true, false).unwrap(), "getLayer3\ncalls: setPosition(1,2,3,4) setPosition(5,0,0,0) getLayer(3)\n");
        // A bridge's module is no file.
        assert_eq!(out.modules.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), ["/a.ts", "/main.ts"]);
    }
    // Minified, the locals are the minifier's.
    let code = build(&list, Some(table(2)), true).code;
    assert!(!code.contains("setPosition(") && !code.contains("move("), "{code}");
}

/// A member name a binding cannot have (`delete`) is imported by another local, and a module's
/// own binding of a member's name does not clash with the import.
#[test]
fn a_member_s_binding_does_not_clash() {
    let list = [
        ("/main.ts", "import { delete as del, setPosition as move } from \"host:gl\"\nimport { setPosition } from \"./b\"\ndel(1)\nmove(2, 0, 0, 0)\nsetPosition()\n"),
        ("/b.ts", "export function setPosition() { console.log(\"mine\") }\n"),
    ];
    for minify in [false, true] {
        let code = build(&list, Some(table(2)), minify).code;
        assert_eq!(run(&code, true, false).unwrap(), "mine\ncalls: delete(1) setPosition(2,0,0,0)\n", "{code}");
    }
}

/// Every misuse is an error of the build at its place, all of them, structured.
#[test]
fn errors_are_at_their_places() {
    let main = "import { setPos } from \"host:gl\"\nimport { load } from \"host:gpu\"\nimport { backend } from \"host:gl\"\nimport gl from \"host:gl\"\nimport * as all from \"host:gl\"\nexport * from \"host:gl\"\nconsole.log(setPos, load, backend, gl, all)\n";
    let out = build(&[("/main.ts", main)], Some(table(2)), false);
    let e = out.error.expect("the build fails");
    let lines: Vec<&str> = e.lines().collect();
    assert_eq!(
        lines,
        [
            "/main.ts:1:10: the host bridge \"gl\" has no member \"setPos\"",
            "/main.ts:2:22: there is no host bridge \"gpu\" (the `host` table names gl, nav)",
            "/main.ts:3:10: \"backend\" of the host bridge \"gl\" is a data property, read on its global (`_creator.backend`): it is not imported",
            "/main.ts:4:8: a host import names its members (`import { … } from \"host:gl\"`): the bridge has no default export",
            "/main.ts:5:8: a host import names its members (`import { … } from \"host:gl\"`), not the bridge as a namespace",
            "/main.ts:6:15: a host bridge passes on its members by name (`export { … } from \"host:gl\"`), not all of them",
        ],
        "{e}"
    );
    assert_eq!(out.errors.len(), 6);
    assert_eq!((out.errors[0].path.as_deref(), out.errors[0].line, out.errors[0].col), (Some("/main.ts"), Some(1), Some(10)));
    // Without a table, a host import has nothing to name.
    let out = build(&[("/main.ts", "import { setPosition } from \"host:gl\"\nsetPosition(1)\n")], None, false);
    assert_eq!(out.error.as_deref(), Some("/main.ts:1:29: \"host:gl\" is a host import, and the request has no `host` table naming its bridge"));
    // The table's own errors.
    let mut bad = table(2);
    bad.bridges.get_mut("nav").unwrap().global = "_creator".into();
    bad.bridges.get_mut("gl").unwrap().members.get_mut("findNode").unwrap().since = 0;
    let e = build(&[("/main.ts", "1\n")], Some(bad), false).error.unwrap();
    assert!(e.contains("has `since: 0`") && e.contains("have one global, `_creator`"), "{e}");
}

/// A host import is never the client's to resolve, nor the scan's.
#[test]
fn the_resolver_is_not_asked() {
    let resolve = |_: &str, spec: &str| -> Resolved {
        assert!(!spec.starts_with("host:"), "asked for {spec}");
        Resolved::Default
    };
    let input = Input { files: files(&[("/main.ts", "import { setPosition } from \"host:gl\"\nsetPosition(1, 2, 3, 4)\n")]), entry: "/main.ts".into(), host: Some(table(2)), ..Default::default() };
    let out = chisel_core::bundle(input, Hooks { resolve: Some(&resolve), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let scan = chisel_core::bundle(Input { files: files(&[("/main.ts", "import { setPosition } from \"host:gl\"\n")]), scan: true, ..Default::default() }, Hooks { resolve: Some(&resolve), ..Default::default() });
    assert_eq!(scan.scan.unwrap()["/main.ts"].imports, Vec::<String>::new());
}

/// The back end gets the tree with the import declarations as written (`host:gl`, the local the
/// minifier chose) and the table of what each import is; the text has their lowering.
#[test]
fn the_tree_has_the_declarations() {
    let main = "import { setPosition, getLayer } from \"host:gl\"\nsetPosition(1, 2, 3, 4)\nif (getLayer) getLayer(1)\n";
    let mut seen = None;
    let input = Input { files: files(&[("/main.ts", main)]), entry: "/main.ts".into(), minify: true, host: Some(table(1)), ..Default::default() };
    let out = chisel_core::bundle(
        input,
        Hooks {
            tree: Some(&mut |tree: Tree| {
                use swc_core::ecma::ast::*;
                let ModuleItem::ModuleDecl(ModuleDecl::Import(i)) = &tree.module.body[0] else { panic!("no import first") };
                let names: Vec<String> = i
                    .specifiers
                    .iter()
                    .map(|s| match s {
                        ImportSpecifier::Named(n) => format!("{}:{}", n.imported.as_ref().map(|m| match m { ModuleExportName::Ident(id) => id.sym.to_string(), ModuleExportName::Str(s) => s.value.as_str().unwrap().to_string() }).unwrap_or_else(|| n.local.sym.to_string()), n.local.sym),
                        _ => unreachable!(),
                    })
                    .collect();
                seen = Some((i.src.value.as_str().unwrap().to_string(), names, tree.host.to_vec()));
            }),
            ..Default::default()
        },
    );
    let code = ok(&out);
    let (src, names, imports) = seen.unwrap();
    assert_eq!(src, "host:gl");
    assert!(names[0].starts_with("getLayer:") && names[1].starts_with("setPosition:") && names.len() == 2, "{names:?}");
    // The minifier named the locals, and the text reads them so.
    let local = names[1].split(':').nth(1).unwrap();
    assert!(code.contains(&format!("{local}=$0?.setPosition")), "{code}");
    assert_eq!(imports.iter().map(|i| (i.member.as_str(), i.required())).collect::<Vec<_>>(), [("getLayer", false), ("setPosition", true)]);
    assert_eq!(imports[1].params.as_ref().unwrap().iter().map(|t| String::from(*t)).collect::<Vec<_>>(), ["u32", "f32", "f32", "f32"]);
}

// ---- C: the JS lowering ------------------------------------------------------------------------

/// The imports are read once, at load; a bundle whose bridge is absent loads, tests false, and
/// fails where it calls.
#[test]
fn an_absent_bridge_fails_only_where_it_calls() {
    let main = "import { load, ready } from \"host:nav\"\nimport { setPosition } from \"host:gl\"\nsetPosition(1, 0, 0, 0)\nconsole.log(ready ? \"ready\" : \"no ready\")\nif (typeof _creatorNav !== \"undefined\") console.log(load(3))\ntry { load(4) } catch (e) { console.log((e as Error).constructor.name) }\n";
    for minify in [false, true] {
        let code = build(&[("/main.ts", main)], Some(table(2)), minify).code;
        assert_eq!(run(&code, true, false).unwrap(), "no ready\nTypeError\ncalls: setPosition(1,0,0,0)\n", "{code}");
        assert_eq!(run(&code, true, true).unwrap(), "no ready\nload3\ncalls: setPosition(1,0,0,0) load(3) load(4)\n", "{code}");
    }
}

// ---- D: presence tests folded by level --------------------------------------------------------

const SHAPES: &str = "import { findNode, getLayer, motionSample } from \"host:gl\"
if (findNode) console.log(\"if\"); else console.log(\"DEAD-if\")
console.log(findNode ? \"cond\" : \"DEAD-cond\")
console.log(findNode?.(1))
console.log(typeof findNode === \"function\" ? \"typeof\" : \"DEAD-typeof\")
console.log(typeof findNode !== \"undefined\" ? \"typeof-u\" : \"DEAD-typeof-u\")
console.log(\"undefined\" == typeof findNode ? \"DEAD-typeof-r\" : \"typeof-r\")
if (!findNode) console.log(\"DEAD-not\")
console.log(!findNode || findNode(2))
console.log(findNode && findNode(3))
const f = findNode || (() => \"DEAD-or\")
const g = findNode ?? (() => \"DEAD-nullish\")
console.log(f(4), g(5))
console.log(findNode != null ? \"null\" : \"DEAD-null\", findNode === undefined ? \"DEAD-undef\" : \"undef\")
if (getLayer) console.log(\"layer\", getLayer(6)); else console.log(\"no layer\")
console.log(motionSample ? motionSample() : \"no sample\")
console.log(getLayer?.(7) ?? \"no layer 7\")
";

/// Each shape of a presence test of a present import folds, its dead branch gone; a test of a
/// member above the minimum or optional stays; the program does what it did.
#[test]
fn presence_tests_fold_by_level() {
    for minify in [false, true] {
        // `findNode` (since 1) is present at min 1 and 2; `getLayer` (since 2) at min 2 only.
        let low = build(&[("/main.ts", SHAPES)], Some(table(1)), minify);
        let low = ok(&low);
        assert!(!low.contains("DEAD"), "{low}");
        assert!(low.contains("no layer") && low.contains("no sample"), "{low}");
        assert_eq!(low.matches("?.(").count(), 1, "`getLayer?.(7)` alone: {low}");
        let high = build(&[("/main.ts", SHAPES)], Some(table(2)), minify);
        let high = ok(&high);
        // (`?? "no layer 7"` tests the call's result, which stays.)
        assert!(!high.contains("no layer\"") && high.contains("no layer 7") && high.contains("no sample"), "{high}");
        assert!(!high.contains("?.("), "{high}");
        // Nothing known (min 0): every test stays, and all three run as before.
        let none = build(&[("/main.ts", SHAPES)], Some(table(0)), minify);
        let none = ok(&none);
        assert!(none.contains("DEAD-if"), "{none}");
        let expect = "if\ncond\nfindNode1\ntypeof\ntypeof-u\ntypeof-r\nfindNode2\nfindNode3\nfindNode4 findNode5\nnull undef\nlayer getLayer6\nno sample\ngetLayer7\n";
        let calls = "calls: findNode(1) findNode(2) findNode(3) findNode(4) findNode(5) getLayer(6) getLayer(7)\n";
        for code in [low, high, none] {
            assert_eq!(run(code, true, false).unwrap(), format!("{expect}{calls}"), "{code}");
        }
    }
}

/// The folding sees a member through a re-export; a test of a member on the global is as written.
#[test]
fn folding_follows_re_exports() {
    let list = [
        ("/main.ts", "import { node } from \"./a\"\nif (node) console.log(node(1)); else console.log(\"DEAD-a\")\nconsole.log(_creator.findNode ? \"g\" : \"no g\")\n"),
        ("/a.ts", "export { findNode as node } from \"host:gl\"\n"),
    ];
    let code = build(&list, Some(table(1)), false).code;
    assert!(!code.contains("DEAD") && code.contains("no g"), "{code}");
    assert_eq!(run(&code, true, false).unwrap(), "findNode1\ng\ncalls: findNode(1)\n");
}

// ---- E: code on the globals ---------------------------------------------------------------------

/// A program that calls the bridges on their globals, in every static form.
const GLOBALS: &str = "const log: string[] = []
_creator.setPosition(1, 2, 3, 4)
if (_creator.getLayer) log.push(\"layer \" + _creator.getLayer(7))
log.push(String(_creator.findNode ? _creator.findNode(5) : \"none\"))
log.push(String(_creator.findNode?.(6)))
log.push(String(typeof _creator.findNode === \"function\"))
log.push(String(_creator.motionSample?.() ?? \"no sample\"))
log.push(_creator.backend)
const f = _creator.setPosition
f(9, 9, 9, 9)
const args = [5, 6, 7, 8] as const
_creator.setPosition(...args)
_creator[\"findNode\"](8)
const bound = _creator.findNode.bind(null, 10)
log.push(bound())
log.push(typeof _creatorNav !== \"undefined\" ? \"nav \" + _creatorNav.load(1) : \"no nav\")
console.log(log.join(\"|\"))
";

/// With a table and no host import, the code is the code without one, and the answer says the
/// bundle reads the globals itself; no warning.
#[test]
fn a_table_alone_changes_no_code() {
    for minify in [false, true] {
        let plain = build(&[("/main.ts", GLOBALS)], None, minify);
        let with = build(&[("/main.ts", GLOBALS)], Some(table(2)), minify);
        assert_eq!(ok(&plain), ok(&with));
        assert!(with.host["gl"].imports.is_empty() && with.host["gl"].global && with.host["nav"].global);
        assert!(with.diagnostics.is_empty(), "{:?}", with.diagnostics);
    }
}

/// An import of a member the table does not name is an error at its place.
#[test]
fn an_unknown_import_is_an_error() {
    let out = build(&[("/main.ts", "import { extra } from \"host:gl\"\nextra(1)\n")], Some(table(2)), false);
    assert_eq!(out.error.as_deref(), Some("/main.ts:1:10: the host bridge \"gl\" has no member \"extra\""));
}

// ---- F: the constant arguments of the members marked `args` -------------------------------------

/// A table with marked members: `fetch.local` (present at min 1), `gl.builtinMaterial` (present)
/// and `gl.probe` (optional, so its tests stay); `fetch.remote` and `gl.createScene` unmarked. With
/// `marks` false, the same table with no mark.
fn marked(marks: bool) -> Host {
    serde_json::from_value(serde_json::json!({
        "bridges": {
            "fetch": { "global": "_creatorFetch", "min": 1, "members": {
                "local": { "params": ["string"], "result": "i32", "args": marks },
                "remote": {}
            } },
            "gl": { "global": "_creator", "min": 1, "members": {
                "builtinMaterial": { "result": "any?", "args": marks },
                "probe": { "optional": true, "args": marks },
                "createScene": {}
            } }
        }
    }))
    .unwrap()
}

/// The JSON of what a build reports of a marked member (`null`: nothing).
fn args_of(out: &Output, bridge: &str, member: &str) -> serde_json::Value {
    assert!(out.error.is_none(), "{:?}", out.error);
    out.host.get(bridge).and_then(|b| b.args.get(member)).map_or(serde_json::Value::Null, |a| serde_json::to_value(a).unwrap())
}

fn marked_build(list: &[(&str, &str)], minify: bool) -> Output {
    build(list, Some(marked(true)), minify)
}

/// Calls by imports, a renamed one and a re-export, a `?.()` call: each distinct list of constants
/// once, in order, whatever output is made (readable, minified, a back end's tree); with no mark,
/// the same code and the same report but `args`.
#[test]
fn the_constant_arguments_of_a_marked_member_are_reported() {
    let list = [
        ("/main.ts", "import { local } from \"host:fetch\"\nimport { material, fetchLocal, boot } from \"./sdk\"\nimport { probe } from \"host:gl\"\nlocal(\"b.glb\")\nlocal('a.glb')\nlocal(\"b.glb\")\nfetchLocal?.(`c.png`)\nboot()\nconsole.log(material(\"lit\"), material(\"unlit\", -2, true, null, 0.5), material(\"lit\"), material(), probe?.(\"p\"))\n"),
        ("/sdk.ts", "import { local as read } from \"host:fetch\"\nexport { builtinMaterial as material } from \"host:gl\"\nexport { local as fetchLocal } from \"host:fetch\"\nexport function boot() { read(\"boot.bin\") }\n"),
    ];
    let mut seen = Vec::new();
    for minify in [false, true] {
        let out = marked_build(&list, minify);
        assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [["a.glb"], ["b.glb"], ["boot.bin"], ["c.png"]] }));
        assert_eq!(args_of(&out, "gl", "builtinMaterial"), serde_json::json!({ "calls": [[], ["lit"], ["unlit", -2, true, null, 0.5]] }));
        // `probe` is optional: its `?.()` stays, and is a call.
        assert_eq!(args_of(&out, "gl", "probe"), serde_json::json!({ "calls": [["p"]] }));
        assert!(ok(&out).contains("?.("), "{}", out.code);
        // An integer is one on the wire.
        let wire = serde_json::to_string(&out.host["gl"]).unwrap();
        assert!(wire.contains("[\"unlit\",-2,true,null,0.5]"), "{wire}");
        // With no mark: the same code, the same report but `args`, and no `args` on the wire.
        let plain = build(&list, Some(marked(false)), minify);
        assert_eq!(ok(&plain), out.code);
        let mut host = out.host.clone();
        host.values_mut().for_each(|b| b.args.clear());
        assert_eq!(plain.host, host);
        assert!(!serde_json::to_string(&plain.host).unwrap().contains("args"));
        // A back end that compiles the tree changes nothing of it.
        let input = Input { files: files(&list), entry: "/main.ts".into(), minify, host: Some(marked(true)), ..Default::default() };
        let mut trees = 0;
        let with_tree = chisel_core::bundle(input, Hooks { tree: Some(&mut |_: Tree| trees += 1), ..Default::default() });
        assert_eq!(trees, 1);
        assert_eq!(with_tree.host, out.host);
        seen.push(out.host);
    }
    // Readable or minified: one report.
    assert_eq!(seen[0], seen[1]);
}

/// Every use that is no call of constants makes the member `dynamic`; the constant calls are still
/// listed. A `const` is not followed, nor is any expression computed.
#[test]
fn a_use_that_is_no_call_of_constants_is_dynamic() {
    let uses = [
        "const f = local\nconsole.log(f)",
        "console.log(local)",
        "console.log({ local })",
        "const names = [\"a\"]\nlocal(...names)",
        "local(...[\"a\"])",
        "const n = \"x.glb\"\nlocal(n)",
        "local(\"a\" + \"b\")",
        "const v = 1\nlocal(`${v}.glb`)",
        "console.log(local.call(null, \"x\"))",
        "console.log(local.bind(null))",
        "console.log(new (local as any)(\"x\"))",
        "console.log(local || null)",
        "console.log(local ?? null)",
        "console.log((local as any)`x`)",
        "console.log((0, local)(\"x\"))",
        "console.log(local(undefined))",
        "console.log(local(1n as any))",
        "console.log(local(1e999))",
        "console.log(_creatorFetch.local)",
    ];
    for u in uses {
        for minify in [false, true] {
            let main = format!("import {{ local }} from \"host:fetch\"\nlocal(\"k\")\n{u}\n");
            let out = marked_build(&[("/main.ts", &main)], minify);
            assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [["k"]], "dynamic": true }), "{u}");
        }
    }
    // Used only so: no constant list, and `dynamic`.
    let out = marked_build(&[("/main.ts", "import { local } from \"host:fetch\"\nconst names = [\"a\"]\nconsole.log(names.map(local))\n")], false);
    assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [], "dynamic": true }));
}

/// A test of a member's presence is no use of its value: `if`, `?:`, `!`, `&&`, `typeof`,
/// comparisons, `void`, and `&&` / `||` / `??` inside a test.
#[test]
fn a_presence_test_is_not_dynamic() {
    let main = "import { probe } from \"host:gl\"
if (probe) probe(\"a\")
console.log(probe ? probe(\"b\") : 0)
console.log(typeof probe === \"function\" && probe(\"c\"))
console.log(!probe || probe(\"d\"))
console.log(probe != null, probe === undefined, void probe)
if (probe || Math.random() > 2) console.log(\"either\")
if (!(probe ?? null)) console.log(\"none\")
";
    for minify in [false, true] {
        let out = marked_build(&[("/main.ts", main)], minify);
        assert_eq!(args_of(&out, "gl", "probe"), serde_json::json!({ "calls": [["a"], ["b"], ["c"], ["d"]] }));
    }
}

/// A call the tree-shaking drops is not reported: a function nothing calls, a method nothing
/// names, a branch a `define` rules out; a `define`d value is a constant. A member whose only calls
/// are dropped is not reported at all (nor imported).
#[test]
fn a_call_the_tree_shaking_drops_is_not_reported() {
    let main = "import { local } from \"host:fetch\"
import { builtinMaterial } from \"host:gl\"
function unused() { return local(\"dead.glb\") }
class Loader { load() { return local(\"method.glb\") } skip() { return local(\"dead-method.glb\") } }
console.log(new Loader().load())
if (DEV) local(\"dev.glb\")
local(LEVEL)
export function never() { return builtinMaterial(\"never\") }
";
    for minify in [false, true] {
        let input = Input {
            files: files(&[("/main.ts", main)]),
            entry: "/main.ts".into(),
            minify,
            host: Some(marked(true)),
            define: [("DEV".to_string(), "false".to_string()), ("LEVEL".to_string(), "3".to_string())].into(),
            ..Default::default()
        };
        let out = common::bundle(input);
        assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [[3], ["method.glb"]] }));
        assert!(!out.code.contains("dead") && !out.code.contains("dev.glb"), "{}", out.code);
        assert!(!out.host.contains_key("gl"), "{:?}", out.host);
    }
}

/// The bridge's global taken as a value, or read by a computed member: any marked member of the
/// bridge may be called through it, so each is `dynamic`, called or not. A test of the whole
/// bridge is not; another bridge is not touched.
#[test]
fn the_global_taken_as_a_value_makes_every_marked_member_dynamic() {
    for main in [
        "_creator.builtinMaterial(\"lit\")\nconst g = _creator\nconsole.log(g)\n",
        "_creator.builtinMaterial(\"lit\")\nconst name = \"createScene\"\nconsole.log((_creator as any)[name]())\n",
        "import { builtinMaterial } from \"host:gl\"\nbuiltinMaterial(\"lit\")\nconsole.log(\"probe\" in _creator)\n",
    ] {
        let main = format!("{main}if (typeof _creatorFetch !== \"undefined\" && _creatorFetch) _creatorFetch.local(\"a\")\n");
        let out = marked_build(&[("/main.ts", &main)], false);
        assert_eq!(args_of(&out, "gl", "builtinMaterial"), serde_json::json!({ "calls": [["lit"]], "dynamic": true }), "{main}");
        assert_eq!(args_of(&out, "gl", "probe"), serde_json::json!({ "calls": [], "dynamic": true }), "{main}");
        assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [["a"]] }), "{main}");
    }
}

/// A member the table does not name, read and called on the global, names its member: it is no
/// use of the global as a value, and the marked members' report is the one of the program without
/// it.
#[test]
fn an_unknown_member_makes_no_marked_member_dynamic() {
    let rest = "_creator.builtinMaterial(\"lit\")\n_creator.probe?.(\"p\")\nif (_creator.probe) _creatorFetch.local(\"a\")\n";
    let unknown = format!("{rest}console.log(_creator.extra(\"x\"), _creator.extra ? 1 : 2, typeof _creator[\"extra\"], _creator.extra?.(_creator.builtinMaterial(\"unlit\")))\n");
    let known = format!("{rest}console.log(_creator.builtinMaterial(\"unlit\"))\n");
    for minify in [false, true] {
        let out = marked_build(&[("/main.ts", &unknown)], minify);
        assert_eq!(args_of(&out, "gl", "builtinMaterial"), serde_json::json!({ "calls": [["lit"], ["unlit"]] }));
        assert_eq!(args_of(&out, "gl", "probe"), serde_json::json!({ "calls": [["p"]] }));
        assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [["a"]] }));
        let plain = marked_build(&[("/main.ts", &known)], minify);
        assert_eq!(out.host, plain.host);
    }
}

/// A call on the global is a call all the same, a member the bundle writes too. The write calls
/// nothing.
#[test]
fn a_call_on_the_global_is_reported() {
    let written = "_creatorFetch.local = (n: string) => n.length\nconsole.log(_creatorFetch.local(\"w.glb\"), _creatorFetch.local(`v.glb`))\n";
    let out = marked_build(&[("/main.ts", written)], false);
    assert_eq!(args_of(&out, "fetch", "local"), serde_json::json!({ "calls": [["v.glb"], ["w.glb"]] }));
    assert!(out.host["fetch"].imports.is_empty() && out.host["fetch"].global, "{:?}", out.host);
    let plain = "console.log(_creator.builtinMaterial(\"lit\"), _creator?.builtinMaterial(\"unlit\"))\nconst f = _creator.builtinMaterial\nconsole.log(f)\n";
    let out = marked_build(&[("/main.ts", plain)], false);
    assert_eq!(args_of(&out, "gl", "builtinMaterial"), serde_json::json!({ "calls": [["lit"], ["unlit"]], "dynamic": true }));
    assert!(ok(&out).contains("_creator.builtinMaterial(\"lit\")"), "{}", out.code);
}

/// `args` is for a function: on a data property it is an error of the table.
#[test]
fn args_on_a_property_is_an_error() {
    let mut t = marked(true);
    t.bridges.get_mut("gl").unwrap().members.get_mut("createScene").unwrap().property = true;
    t.bridges.get_mut("gl").unwrap().members.get_mut("createScene").unwrap().args = true;
    let e = build(&[("/main.ts", "1\n")], Some(t), false).error.unwrap();
    assert_eq!(e, "host: the member \"createScene\" of \"gl\" is a property and has `args`: a property is read, not called");
}

/// The lowering is the script's top, inside the IIFE wrapper too; the source map still maps.
#[test]
fn the_lowering_in_an_iife_with_a_map() {
    let main = "import { findNode } from \"host:gl\"\nconsole.log(findNode(1))\n";
    for minify in [false, true] {
        let out = common::bundle(Input { files: files(&[("/main.ts", main)]), entry: "/main.ts".into(), minify, sourcemap: true, format: chisel_core::Format::Iife, host: Some(table(1)), ..Default::default() });
        let code = ok(&out);
        assert!(code.starts_with("(()=>{const "), "{code}");
        assert!(out.map.as_deref().is_some_and(|m| m.contains("/main.ts")), "{:?}", out.map);
        assert_eq!(run(code, true, false).unwrap(), "findNode1\ncalls: findNode(1)\n");
    }
}
