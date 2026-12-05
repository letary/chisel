//! JSON modules: a `.json` file of the map whose text is JSON is imported as its parsed value (the
//! default export, as ES's JSON modules); a `.json` key whose text is a module (what the LeCodes
//! SDK hands over: `export default { … }`) is that module; a `.json` path the map does not have is
//! an asset, and the asset macro stays the asset's URL.

use std::collections::HashMap;

use chisel_core::{Input, Output};

use crate::common;

fn build(files: &[(&str, &str)], minify: bool) -> Output {
    let files: HashMap<String, String> = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    common::bundle(Input { files, entry: "/main.ts".into(), minify, ..Default::default() })
}

/// JSON that a literal would read otherwise: `__proto__` (an own property, not the prototype), `-0`,
/// escapes, a line separator, a number past `f64`'s integers and one past its range.
const DATA: &str = "\u{feff}{\n  \"name\": \"chisel\",\n  \"__proto__\": { \"polluted\": true },\n  \"nested\": { \"__proto__\": null, \"list\": [1, -0, 2.5e-3, 12345678901234567890, 1e400] },\n  \"text\": \"tab\\there \\u00e9 \\ud83d\\ude00 \\u2028 \\/\",\n  \"empty\": {}, \"none\": null, \"yes\": true\n}\n";

const SHOW: &str = "console.log(JSON.stringify(data), Object.keys(data).join(), Object.getPrototypeOf(data) === Object.prototype, Object.prototype.hasOwnProperty.call(data, \"__proto__\"), data.polluted, JSON.stringify(data.__proto__), Object.is(data.nested.list[1], -0), data.nested.list[4], Object.getPrototypeOf(data.nested) === Object.prototype)\n";

#[test]
fn a_json_module_is_its_parsed_value() {
    let main = format!("import data from \"./data.json\"\n{SHOW}");
    // What `JSON.parse` gives the same text, on node.
    let reference = format!("const data = JSON.parse({})\n{SHOW}", serde_json::to_string(DATA.trim_start_matches('\u{feff}')).unwrap());
    let want = common::node(&reference);
    for minify in [false, true] {
        let out = build(&[("/main.ts", &main), ("/data.json", DATA)], minify);
        assert!(out.error.is_none(), "{:?}", out.error);
        if let (Some(want), Some(got)) = (&want, common::node(&out.code)) {
            assert_eq!(&got, want, "minify {minify}:\n{}", out.code);
        }
    }
    // Any JSON value: an array, a string, a number.
    let out = build(&[("/main.ts", "import a from \"./a.json\"\nimport s from \"./s.json\"\nimport n from \"./n.json\"\nconsole.log(a.length, s, n)\n"), ("/a.json", "[1, [2], {\"x\": 3}]"), ("/s.json", "\"str\""), ("/n.json", "-12.5")], false);
    assert!(out.error.is_none(), "{:?}", out.error);
    if let Some(got) = common::node(&out.code) {
        assert_eq!(got, "3 str -12.5\n");
    }
}

/// The JSON module has its default export alone; its value is tree-shaken like any binding's.
#[test]
fn a_json_module_has_a_default_export_alone() {
    let out = build(&[("/main.ts", "import { name } from \"./data.json\"\nconsole.log(name)\n"), ("/data.json", "{\"name\": 1}")], false);
    assert!(out.error.expect("no named export").contains("/data.json has no export \"name\""));
    let out = build(&[("/main.ts", "import data from \"./data.json\"\nconsole.log(1)\n"), ("/data.json", "{\"unused\": 1}")], false);
    assert!(!out.code.contains("unused"), "{}", out.code);
}

/// A `.json` key whose text is a module is that module, as before (the LeCodes SDK translates its
/// JSON files to `export default <value>`); text that is neither JSON nor a module is JSON's error
/// at its place.
#[test]
fn a_json_path_with_a_module_s_text_is_that_module() {
    let out = build(&[("/main.ts", "import data from \"./data.json\"\nconsole.log(data.a)\n"), ("/data.json", "export default {\"a\": 1}")], false);
    assert!(out.error.is_none(), "{:?}", out.error);
    if let Some(got) = common::node(&out.code) {
        assert_eq!(got, "1\n");
    }
    let out = build(&[("/main.ts", "import data from \"./data.json\"\nconsole.log(data)\n"), ("/data.json", "{\n  \"a\": 1,\n  \"b\": oops\n}")], false);
    let e = out.error.expect("not JSON");
    assert_eq!(e, "/data.json:3:8: syntax error: not JSON: expected value");
    assert_eq!(out.errors[0].kind(), Some(chisel_core::ProblemKind::Syntax));
}

/// A `.json` import the map has no file for is an asset (its URL from `assets`), and the asset
/// macro is the asset's URL whether or not the map has the file: both as before.
#[test]
fn a_json_asset_stays_an_asset() {
    let assets: HashMap<String, String> = [("./remote.json".to_string(), "https://cdn/remote.json".to_string()), ("./data.json".to_string(), "https://cdn/data.json".to_string())].into();
    let files: HashMap<String, String> = [("/main.ts", "import remote from \"./remote.json\"\nconsole.log(remote, asset(\"./data.json\"))\n"), ("/data.json", "{\"a\": 1}")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let out = common::bundle(Input { files, entry: "/main.ts".into(), assets, vocab: common::sdk_vocab(), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(out.code.contains("\"https://cdn/remote.json\"") && out.code.contains("\"https://cdn/data.json\""), "{}", out.code);
}
