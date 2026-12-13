//! The npm package (`npm/chisel`) against the binary: the fields its types declare are the ones the
//! binary reads and writes, and `compile` runs the binary, an answer for a build and a rejection for
//! a run that gives none.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use chisel_core::{BundledModule, Input, Output, Problem};
use serde::de::{self, Deserializer, Visitor};

fn package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm/chisel")
}

/// The field names of `interface <name>` in the package's `index.d.ts`, one a line.
fn declared(name: &str) -> BTreeSet<String> {
    let src = std::fs::read_to_string(package().join("index.d.ts")).unwrap();
    let start = src.find(&format!("export interface {name} {{")).unwrap_or_else(|| panic!("no interface {name}"));
    let body = &src[start..];
    let body = &body[..body.find("\n}").unwrap()];
    body.lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.starts_with("/**") && !l.starts_with('*') && !l.starts_with("//"))
        .filter_map(|l| l.split_once(':').map(|(f, _)| f.trim_end_matches('?').trim().to_string()))
        .collect()
}

/// The fields serde reads for `T`: a deserializer that records what `deserialize_struct` is given.
fn read_fields<T: for<'de> serde::Deserialize<'de>>() -> BTreeSet<String> {
    struct Probe<'a>(&'a mut &'static [&'static str]);
    impl<'de> Deserializer<'de> for Probe<'_> {
        type Error = de::value::Error;
        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
            Err(de::Error::custom("not a struct"))
        }
        fn deserialize_struct<V: Visitor<'de>>(self, _: &'static str, fields: &'static [&'static str], _: V) -> Result<V::Value, Self::Error> {
            *self.0 = fields;
            Err(de::Error::custom("the fields are read"))
        }
        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
        }
    }
    let mut fields: &'static [&'static str] = &[];
    let _ = T::deserialize(Probe(&mut fields));
    assert!(!fields.is_empty(), "no fields read");
    fields.iter().map(|f| f.to_string()).collect()
}

#[test]
fn the_request_type_is_the_binarys() {
    let mut read = read_fields::<Input>();
    // What the binary takes out of the request before the rest is an `Input` (lib.rs, `run`).
    read.extend(["bytecode", "resolved"].map(String::from));
    assert_eq!(declared("CompileRequest"), read, "index.d.ts's CompileRequest against the binary's request");
}

#[test]
fn the_answer_type_is_the_binarys() {
    // An answer with every field there, to see their names on the wire.
    let problem = Problem { path: Some("/main.ts".into()), line: Some(1), col: Some(1), message: "m".into() };
    let out = Output {
        code: String::new(),
        map: Some("{}".into()),
        diagnostics: vec![],
        error: Some("e".into()),
        errors: vec![problem.clone()],
        warnings: vec![problem],
        modules: vec![BundledModule { path: "/main.ts".into(), json: false }],
        host: [("gl".to_string(), Default::default())].into_iter().collect(),
        scan: Some(Default::default()),
    };
    let wire = serde_json::to_value(&out).unwrap();
    let mut written: BTreeSet<String> = wire.as_object().unwrap().keys().cloned().collect();
    // What the binary adds to the answer (lib.rs, `run`).
    written.insert("bytecode".into());
    assert_eq!(declared("CompileAnswer"), written, "index.d.ts's CompileAnswer against the binary's answer");
}

#[test]
fn compile_runs_the_binary() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node is not on the PATH: compile() not run");
        return;
    }
    let index = serde_json::to_string(&package().join("index.js")).unwrap();
    let binary = serde_json::to_string(env!("CARGO_BIN_EXE_chisel")).unwrap();
    let script = format!(
        r#"
const {{ compile }} = require({index})
const binary = {binary}
;(async () => {{
  const built = await compile({{ files: {{ "/main.ts": "import {{ f }} from './f'\nconsole.log(f())", "/f.ts": "export const f = () => 42" }}, entry: "/main.ts" }}, {{ binary }})
  const failed = await compile({{ files: {{ "/main.ts": "import './missing'" }}, entry: "/main.ts" }}, {{ binary }})
  const bad = await compile({{ files: 5 }}, {{ binary }}).then(() => "answered", (e) => e.message)
  const none = await compile({{ files: {{}} }}, {{ binary: binary + ".none" }}).then(() => "answered", () => "rejected")
  const asked = await compile({{ files: {{ "/main.ts": "console.log(1)" }}, entry: "/main.ts", bytecode: true }}, {{ binary }})
  const named = await compile({{ files: {{ "/main.ts": "" }}, entry: "/main.ts", bytecode: "app.js" }}, {{ binary }}).then(() => "answered", (e) => e.message)
  console.log(JSON.stringify({{ code: built.code, failed: failed.error, bad, none, asked: asked.code, named }}))
}})()
"#
    );
    let dir = std::env::temp_dir().join(format!("chisel-npm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("compile.cjs");
    std::fs::write(&path, script).unwrap();
    let out = Command::new("node").arg(&path).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "node: {}", String::from_utf8_lossy(&out.stderr));
    let got: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();

    assert!(got["code"].as_str().unwrap().contains("console.log"), "a build is its bundle: {got}");
    assert!(got["failed"].as_str().unwrap().contains("./missing"), "a build that fails is an answer with its error: {got}");
    assert!(got["bad"].as_str().unwrap().starts_with("chisel: invalid input json"), "a request chisel cannot read rejects: {got}");
    assert_eq!(got["none"], "rejected", "no binary rejects: {got}");
    // `bytecode` is a switch; a binary without the back end answers with the bundle alone.
    assert!(got["asked"].as_str().unwrap().contains("console.log"), "bytecode: true is a bundle's request: {got}");
    assert_eq!(got["named"], "chisel: invalid input json: `bytecode` is true or false", "{got}");
}
