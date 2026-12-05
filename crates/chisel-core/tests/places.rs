//! Every message of a build names its place: `path:line:col: message` in the text (`error`,
//! `diagnostics`), the line and the column 1-based, of the module as written, the column in
//! characters; and the same structured (`errors`, `warnings`). A syntax error is SWC's own message.

use std::collections::HashMap;

use chisel_core::{Input, Output, Problem};

mod common;

fn build(files: &[(&str, &str)]) -> Output {
    let files: HashMap<String, String> = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    common::bundle(Input { files, entry: "/main.ts".into(), ..Default::default() })
}

/// The build's one error, and its structured form.
fn error(files: &[(&str, &str)]) -> (String, Problem) {
    let out = build(files);
    let e = out.error.expect("the build fails");
    assert_eq!(out.errors.len(), 1, "{e}\n{:?}", out.errors);
    (e, out.errors[0].clone())
}

fn at(p: &Problem) -> (&str, usize, usize) {
    (p.path.as_deref().unwrap_or(""), p.line.unwrap_or(0), p.col.unwrap_or(0))
}

#[test]
fn a_syntax_error_is_at_its_place_with_swc_s_message() {
    let (e, p) = error(&[("/main.ts", "import { f } from \"./f\"\nconsole.log(f())\n"), ("/f.ts", "export function f() {\n  return 1 +\n}\n")]);
    assert_eq!(at(&p), ("/f.ts", 3, 1), "{e}");
    assert!(e.starts_with("/f.ts:3:1: ") && !e.contains("Error(") && !e.contains("kind"), "{e}");
    assert_eq!(e, format!("/f.ts:3:1: {}", p.message));
    // A tab counts one column, as an editor counts it.
    let (e, p) = error(&[("/main.ts", "\tconst x = )\n")]);
    assert_eq!(at(&p), ("/main.ts", 1, 12), "{e}");
}

#[test]
fn an_import_that_does_not_resolve_is_at_its_specifier() {
    let (e, p) = error(&[("/main.ts", "const a = 1\nimport { b } from \"./nope\"\nconsole.log(a, b)\n")]);
    assert_eq!(at(&p), ("/main.ts", 2, 19), "{e}");
    assert!(p.message.starts_with("cannot find module \"./nope\": no /nope, /nope.ts"), "{e}");
    let (e, p) = error(&[("/main.ts", "export * from \"./lib\"\nimport \"pkg\"\n"), ("/lib.ts", "export const x = 1\n")]);
    assert_eq!(at(&p), ("/main.ts", 2, 8), "{e}");
    assert!(p.message.starts_with("cannot find module \"pkg\": a bare specifier"), "{e}");
    let (e, p) = error(&[("/main.ts", "import { x } from \"./lib\"\nconsole.log(x)\n"), ("/lib.ts", "export { y as x } from \"../up/far\"\n")]);
    assert_eq!(at(&p), ("/lib.ts", 1, 24), "{e}");
}

#[test]
fn an_export_that_does_not_exist_is_at_the_import() {
    let (e, p) = error(&[("/main.ts", "import { a, missing } from \"./m\"\nconsole.log(a, missing)\n"), ("/m.ts", "export const a = 1\n")]);
    assert_eq!(at(&p), ("/main.ts", 1, 13), "{e}");
    assert_eq!(p.message, "/m.ts has no export \"missing\"");
    // `export *` passes no `default` on.
    let (e, p) = error(&[("/main.ts", "import d from \"./hub\"\nconsole.log(d)\n"), ("/hub.ts", "export * from \"./m\"\n"), ("/m.ts", "export default 1\n")]);
    assert_eq!(at(&p), ("/main.ts", 1, 8), "{e}");
    assert_eq!(p.message, "/hub.ts has no export \"default\"");
}

#[test]
fn re_exports_in_a_circle_are_at_the_import() {
    let (e, p) = error(&[("/main.ts", "import { x } from \"./a\"\nconsole.log(x)\n"), ("/a.ts", "export { x } from \"./b\"\n"), ("/b.ts", "export { x } from \"./a\"\n")]);
    assert_eq!(at(&p), ("/main.ts", 1, 10), "{e}");
    assert!(p.message.contains("leads back to itself"), "{e}");
}

#[test]
fn a_missing_asset_is_at_its_import() {
    let (e, p) = error(&[("/main.ts", "\nimport logo from \"./logo.png\"\nconsole.log(logo)\n")]);
    assert_eq!(at(&p), ("/main.ts", 2, 18), "{e}");
    assert!(p.message.starts_with("asset not found: ./logo.png"), "{e}");
}

/// Several messages, one a line: each its own, structured; an indented line with no place goes on
/// the one before it; a path with a colon in it is a path of the map.
#[test]
fn messages_structured() {
    let text = "/C:/src/a.ts:3:7: the first: it has a colon\n    at f (/C:/src/a.ts:1:1)\n/b.ts:10:2: the second\nEntrypoint not found: /x.ts\n";
    let ps = chisel_core::problems(text, ["/C:/src/a.ts", "/b.ts"]);
    assert_eq!(ps.len(), 3, "{ps:?}");
    assert_eq!((ps[0].path.as_deref(), ps[0].line, ps[0].col), (Some("/C:/src/a.ts"), Some(3), Some(7)));
    assert_eq!(ps[0].message, "the first: it has a colon\n    at f (/C:/src/a.ts:1:1)");
    assert_eq!((ps[1].path.as_deref(), ps[1].line, ps[1].col, ps[1].message.as_str()), (Some("/b.ts"), Some(10), Some(2), "the second"));
    assert_eq!((ps[2].path.as_deref(), ps[2].message.as_str()), (None, "Entrypoint not found: /x.ts"));
    // On the wire: the fields of a place, none for a message without one, no list when empty.
    let out = build(&[("/main.ts", "import { q } from \"./q\"\nconsole.log(q)\n")]);
    let json = serde_json::to_value(&out).unwrap();
    assert_eq!(json["errors"][0]["path"], "/main.ts");
    assert_eq!(json["errors"][0]["line"], 1);
    assert_eq!(json["errors"][0]["col"], 19);
    assert!(json.get("warnings").is_none(), "{json}");
    let ok = serde_json::to_value(build(&[("/main.ts", "console.log(1)\n")])).unwrap();
    assert!(ok.get("errors").is_none() && ok.get("warnings").is_none(), "{ok}");
}
