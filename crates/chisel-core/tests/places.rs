//! Every message of a build names its place: `path:line:col: message` in the text (`error`,
//! `diagnostics`), the line and the column 1-based, of the module as written, the column in
//! characters; and the same structured (`errors`, `warnings`). A syntax error says so, then SWC's
//! own message, and its structured form has the kind a client tests.

use std::collections::HashMap;

use chisel_core::{Input, Output, Problem, ProblemKind};

use crate::common;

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
    assert!(e.starts_with("/f.ts:3:1: syntax error: ") && e.len() > "/f.ts:3:1: syntax error: ".len() && !e.contains("Error(") && !e.contains("kind"), "{e}");
    assert_eq!(e, format!("/f.ts:3:1: {}", p.message));
    assert_eq!(p.kind(), Some(ProblemKind::Syntax));
    // A tab counts one column, as an editor counts it.
    let (e, p) = error(&[("/main.ts", "\tconst x = )\n")]);
    assert_eq!(at(&p), ("/main.ts", 1, 12), "{e}");
    assert_eq!(p.kind(), Some(ProblemKind::Syntax));
}

/// The kind is on the wire too, `"syntax"`; a message with no label has none.
#[test]
fn a_syntax_error_s_kind_is_on_the_wire() {
    let out = build(&[("/main.ts", "const x = (1\n")]);
    let json = serde_json::to_value(&out).unwrap();
    assert_eq!(json["errors"][0]["kind"], "syntax", "{json}");
    assert!(json["errors"][0]["message"].as_str().unwrap().starts_with("syntax error: "), "{json}");
    let out = build(&[("/main.ts", "import { q } from \"./q\"\nconsole.log(q)\n")]);
    assert_eq!(out.errors[0].kind(), None);
    let json = serde_json::to_value(&out).unwrap();
    assert!(json["errors"][0].get("kind").is_none(), "{json}");
    // The scan's error of a file is the same message.
    let files: HashMap<String, String> = [("/a.ts".to_string(), "export const = 1\n".to_string())].into();
    let scan = common::bundle(Input { files, scan: true, ..Default::default() }).scan.unwrap();
    assert!(scan["/a.ts"].error.as_deref().unwrap().starts_with("/a.ts:1:14: syntax error: "), "{:?}", scan["/a.ts"].error);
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

/// The places of a failed build's errors, in the order reported; the text is the same, one a line.
fn places(out: &Output) -> Vec<(&str, usize, usize)> {
    let e = out.error.as_deref().expect("the build fails");
    assert_eq!(e.lines().count(), out.errors.len(), "{e}");
    out.errors.iter().map(at).collect()
}

/// Every import that does not resolve is reported, not the first alone: in a module in the order it
/// writes them, and the module's other errors among them by their places.
#[test]
fn every_unresolved_import_is_reported_in_source_order() {
    let out = build(&[
        ("/main.ts", "import { a } from \"./a\"\nimport { x } from \"./gone\"\nexport * from \"pkg\"\nimport \"./also-gone\"\nexport { y } from \"../far\"\nconsole.log(a, x)\n"),
        ("/a.ts", "export const a = 1\nimport logo from \"./logo.png\"\nexport const v = await Promise.resolve(logo)\n"),
    ]);
    assert_eq!(places(&out), [("/main.ts", 2, 19), ("/main.ts", 3, 15), ("/main.ts", 4, 8), ("/main.ts", 5, 19), ("/a.ts", 2, 18), ("/a.ts", 3, 18)], "{:?}", out.error);
    assert!(out.errors[1].message.starts_with("cannot find module \"pkg\": a bare specifier"), "{:?}", out.errors[1]);
    assert!(out.errors[4].message.starts_with("asset not found: ./logo.png"), "{:?}", out.errors[4]);
    assert!(out.errors[5].message.starts_with("top-level await"), "{:?}", out.errors[5]);
}

/// Every module that does not parse is reported, in the order the graph discovers the modules (a
/// depth-first walk from the entry, each module's imports in the order it writes them; then the
/// inject entries), whatever the order they are read in; a module's own errors come before those of
/// the modules it imports.
#[test]
fn every_syntax_error_is_reported_in_the_graph_s_order() {
    let files = [
        ("/main.ts", "import { a } from \"./a\"\nimport { b } from \"./b\"\nimport { n } from \"./nope\"\nimport { c } from \"./c\"\nconsole.log(a, b, c, n)\n"),
        ("/a.ts", "export { a } from \"./deep\"\n"),
        ("/deep.ts", "export const a = (\n"),
        ("/b.ts", "export const b = 1 +\n"),
        ("/c.ts", "export const c = {\n"),
        ("/sdk.ts", "export const s = ]\n"),
    ];
    let input = Input { files: files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), entry: "/main.ts".into(), inject: vec!["/sdk.ts".into()], ..Default::default() };
    let out = common::bundle(input);
    let got: Vec<&str> = places(&out).into_iter().map(|(p, _, _)| p).collect();
    assert_eq!(got, ["/main.ts", "/deep.ts", "/b.ts", "/c.ts", "/sdk.ts"], "{:?}", out.error);
    assert!(out.errors[1..].iter().all(|p| p.kind() == Some(ProblemKind::Syntax)), "{:?}", out.errors);
    assert_eq!(out.errors[0].kind(), None);
}

/// Every name a module does not export is reported, in the same order.
#[test]
fn every_missing_export_is_reported_in_the_graph_s_order() {
    let out = build(&[
        ("/main.ts", "import { a } from \"./a\"\nimport { b } from \"./b\"\nimport { x, y } from \"./m\"\nconsole.log(a, b, x, y)\n"),
        ("/a.ts", "import { p } from \"./m\"\nexport const a = p\n"),
        ("/b.ts", "import { q } from \"./m\"\nexport const b = q\n"),
        ("/m.ts", "export const z = 1\n"),
    ]);
    assert_eq!(places(&out), [("/main.ts", 3, 10), ("/main.ts", 3, 13), ("/a.ts", 1, 10), ("/b.ts", 1, 10)], "{:?}", out.error);
}

/// At most 50 errors, then how many more, a line with no place.
#[test]
fn errors_past_fifty_are_counted() {
    let main: String = (0..60).map(|i| format!("import \"./gone{i}\"\n")).collect();
    let out = build(&[("/main.ts", &main)]);
    assert_eq!(out.errors.len(), 51, "{:?}", out.error);
    assert_eq!(at(&out.errors[49]), ("/main.ts", 50, 8));
    assert_eq!(out.errors[50], Problem { path: None, line: None, col: None, message: "and 10 more errors".into() });
    assert!(out.error.unwrap().ends_with("\nand 10 more errors"));
}
