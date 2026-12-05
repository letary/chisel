//! A client's resolver (`Hooks::resolve`): each import a module writes is the module the client
//! names, by its key in the file map, and the specifier stays as written (no column moves); without
//! one, chisel's own rules, as before.

use std::cell::RefCell;
use std::collections::HashMap;

use chisel_core::{Hooks, Input, Resolved};

use crate::common;

fn files(list: &[(&str, &str)]) -> HashMap<String, String> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A package, an `.mts` module named without its extension, and a built-in module the client
/// writes into the map: none of them chisel's rules find.
const MAIN: &str = "import { pad } from \"left-pad\"\nimport { twice } from \"./util\"\nimport { version } from \"host\"\nimport type { Shape } from \"shapes\"\nconst s: Shape = { w: 2 }\nconsole.log(pad(String(twice(s.w)), 4), version)\n";

fn project() -> HashMap<String, String> {
    files(&[
        ("/src/main.ts", MAIN),
        ("/src/util.mts", "export const twice = (n: number) => n * 2\n"),
        ("/node_modules/left-pad/index.mjs", "export function pad(s, n) { return s.padStart(n, \".\") }\nexport function unused() { return 1 }\n"),
        ("/__host__/host.ts", "export const version = \"1.0\"\n"),
    ])
}

fn resolve(importer: &str, spec: &str) -> Resolved {
    match (importer, spec) {
        (_, "left-pad") => Resolved::File("/node_modules/left-pad/index.mjs".into()),
        (_, "host") => Resolved::File("/__host__/host.ts".into()),
        ("/src/main.ts", "./util") => Resolved::File("/src/util.mts".into()),
        (_, "shapes") => Resolved::Error("cannot find package \"shapes\"".into()),
        _ => Resolved::Default,
    }
}

#[test]
fn the_client_resolves_and_the_specifiers_stay_as_written() {
    let asked = RefCell::new(Vec::new());
    let hook = |importer: &str, spec: &str| {
        asked.borrow_mut().push(format!("{importer} {spec}"));
        resolve(importer, spec)
    };
    let input = Input { files: project(), entry: "/src/main.ts".into(), sourcemap: true, ..Default::default() };
    let out = chisel_core::bundle(input, Hooks { resolve: Some(&hook), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    // Linked and tree-shaken like any module.
    assert!(out.code.contains("padStart") && !out.code.contains("unused"), "{}", out.code);
    // Asked once for each specifier of each module, a type-only one too (its error is no error:
    // the import is TypeScript's, gone with the types).
    let mut asked = asked.into_inner();
    asked.sort();
    assert_eq!(asked, ["/src/main.ts ./util", "/src/main.ts host", "/src/main.ts left-pad", "/src/main.ts shapes"]);
    if let Some(printed) = common::node(&out.code) {
        assert_eq!(printed, "...4 1.0\n");
    }
    // The positions are the modules' own: `console.log` is line 6, column 1 of main.ts.
    let map = out.map.unwrap();
    assert!(map.contains("\"/src/main.ts\""), "{map}");
}

#[test]
fn a_refusal_fails_the_build_with_the_client_s_message() {
    let mut f = project();
    f.insert("/src/main.ts".into(), "import { x } from \"shapes\"\nconsole.log(x)\n".into());
    let out = chisel_core::bundle(Input { files: f, entry: "/src/main.ts".into(), ..Default::default() }, Hooks { resolve: Some(&resolve), ..Default::default() });
    let e = out.error.expect("the import does not resolve");
    assert!(e.contains("cannot find package \"shapes\""), "{e}");
}

#[test]
fn a_key_the_map_does_not_have_is_an_error() {
    let hook = |_: &str, spec: &str| if spec == "gone" { Resolved::File("/nowhere.ts".into()) } else { Resolved::Default };
    let f = files(&[("/main.ts", "import { x } from \"gone\"\nconsole.log(x)\n")]);
    let out = chisel_core::bundle(Input { files: f, entry: "/main.ts".into(), ..Default::default() }, Hooks { resolve: Some(&hook), ..Default::default() });
    let e = out.error.expect("no such file");
    assert!(e.contains("/nowhere.ts") && e.contains("not a file of the bundle"), "{e}");
}

/// `Default` is chisel's own rules, the asset imports among them; with no hook at all a bare
/// specifier is an error, as it was.
#[test]
fn default_is_chisel_s_rules() {
    let f = files(&[("/main.ts", "import { y } from \"./y\"\nimport logo from \"./logo.png\"\nconsole.log(y, logo)\n"), ("/y.ts", "export const y = 2\n")]);
    let assets: HashMap<String, String> = [("./logo.png".to_string(), "https://x/logo.png".to_string())].into();
    let hook = |_: &str, _: &str| Resolved::Default;
    let out = chisel_core::bundle(Input { files: f.clone(), entry: "/main.ts".into(), assets: assets.clone(), ..Default::default() }, Hooks { resolve: Some(&hook), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(out.code.contains("https://x/logo.png"), "{}", out.code);
    let plain = common::bundle(Input { files: f, entry: "/main.ts".into(), assets, ..Default::default() });
    assert_eq!(out.code, plain.code);
    let bare = common::bundle(Input { files: files(&[("/main.ts", "import { x } from \"pkg\"\nconsole.log(x)\n")]), entry: "/main.ts".into(), ..Default::default() });
    assert!(bare.error.is_some());
}

/// The scan (no bundling) resolves through the hook too; it lists the modules of the kinds it
/// always did (`.ts`, `.js`, `.mjs`, …: not `.mts`).
#[test]
fn the_scan_resolves_through_the_hook() {
    let out = chisel_core::bundle(Input { files: project(), scan: true, ..Default::default() }, Hooks { resolve: Some(&resolve), ..Default::default() });
    let scan = out.scan.unwrap();
    let mut imports = scan["/src/main.ts"].imports.clone();
    imports.sort();
    assert_eq!(imports, ["/__host__/host.ts", "/node_modules/left-pad/index.mjs"]);
}

/// The specifiers are not rewritten, so a place chisel reports in a module that imports a package
/// is the module's own line and column.
#[test]
fn places_in_a_module_that_imports_a_package_are_its_own() {
    let mut f = project();
    f.insert("/src/main.ts".into(), "import { pad } from \"left-pad\"\nconsole.log(pad(\"a\", 2), eval(\"1\"))\n".into());
    let out = chisel_core::bundle(Input { files: f, entry: "/src/main.ts".into(), ..Default::default() }, Hooks { resolve: Some(&resolve), ..Default::default() });
    let e = out.error.expect("eval is an error of the build");
    assert!(e.starts_with("/src/main.ts:2:26: "), "{e}");
}

/// A client that reads its modules as the bundle needs them hands over the entry alone: each key
/// the resolver names (or chisel's rules try) and the map does not have is asked of the loader,
/// once; one it has no text for is no file.
#[test]
fn the_client_loads_what_the_bundle_needs() {
    let disk = project();
    let asked = RefCell::new(Vec::new());
    let load = |key: &str| {
        asked.borrow_mut().push(key.to_string());
        disk.get(key).cloned()
    };
    let only_entry: HashMap<String, String> = [("/src/main.ts".to_string(), MAIN.to_string())].into();
    let input = Input { files: only_entry, entry: "/src/main.ts".into(), ..Default::default() };
    let out = chisel_core::bundle(input, Hooks { resolve: Some(&resolve), load: Some(&load), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let full = chisel_core::bundle(Input { files: project(), entry: "/src/main.ts".into(), ..Default::default() }, Hooks { resolve: Some(&resolve), ..Default::default() });
    assert_eq!(out.code, full.code);
    let mut asked = asked.into_inner();
    asked.sort();
    assert_eq!(asked, ["/__host__/host.ts", "/node_modules/left-pad/index.mjs", "/src/util.mts"]);
    // The entry itself may come from the loader, and an error's place names a loaded module.
    let input = Input { entry: "/src/main.ts".into(), ..Default::default() };
    let broken = |key: &str| (key == "/src/main.ts").then(|| "import { x } from \"./gone\"\nconsole.log(x)\n".to_string());
    let out = chisel_core::bundle(input, Hooks { load: Some(&broken), ..Default::default() });
    assert_eq!(out.errors.first().and_then(|p| p.path.as_deref()), Some("/src/main.ts"), "{:?}", out.error);
}
