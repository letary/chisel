//! chisel CLI — JSON over stdio. Reads an `Input` on stdin, writes an `Output` on stdout.
//!
//! Protocol:
//!   stdin : { "files": { "/main.ts": "..." }, "entry": "/main.ts", "format": "esm", "minify": false }
//!   stdout: { "code": "...", "diagnostics": [], "modules": [{ "path": "/main.ts" }] }
//! `modules` are the modules the bundle is made of, in the order of their code in it, each
//! `{ "path", "json"? }` (`json: true`: a JSON module; `chisel_core::Output::modules`).
//! Scan mode (no bundling — per-module imports/exports facts):
//!   stdin : { "files": { … }, "scan": true }
//!   stdout: { "code": "", "scan": { "/main.ts": { "imports": ["/util.ts"], "hasExports": false } } }
//! Bytecode (with a bundle — the bundle compiled to a tsundere bytecode file as well):
//!   stdin : { "files": { … }, "entry": "/main.ts", …, "bytecode": "app.js" }
//!   stdout: { "code": "...", "diagnostics": [], "bytecode": "<the file, base64>" }
//!   The value names the bundle (a string, as an older chisel took it for the file's source); the
//!   back end compiles the bundle's tree, the one `code` is printed from (`chisel_core::Tree`),
//!   and the file's positions are the modules' (an error's stack reads
//!   `at Player.update (/src/player.ts:42:7)`). Only a chisel built with the back end answers with
//!   the file (crates/chisel-tsundere); another ignores the field, as a chisel that predates it
//!   does, and a caller tells by the answer. Code the back end cannot compile is a diagnostic
//!   (`bytecode: <why>`) and no file: the bundle is good either way. The file has no preamble: a
//!   caller that puts a header in front of the code puts it in the file too (tsundere's
//!   `tsundere_vm::file::with_preamble`; the layout is in its `crates/core/src/bytecode.rs`).
//! Compile-time evaluation (`comptime`, `chisel_core::comptime`): a chisel with the back end
//! evaluates the calls an app marks and writes their values into the bundle; one without folds
//! nothing and removes the wrappers (the same program, computed at run time).
//! Declared number types (`f64` / `i32`, `chisel_core::types`): a chisel with the back end checks
//! the modules that declare them by the engine's rules, on every bundle, asked for the file or
//! not; an error fails the build (`error`, `path:line:col: message`, one a line). A chisel without
//! the back end checks nothing.
//! Imports a client resolves itself (`chisel_core::Hooks::resolve`, for a client that cannot hook
//! a function in): the request's `resolved` table names, by importer and specifier as written,
//! the key in `files` of the module each import is; an import the table does not name is
//! resolved by chisel's rules (a relative or absolute path in the map, `.ts` / `.js` /
//! `/index.ts` tried after it):
//!   stdin : { "files": { … }, "entry": "/main.ts", "resolved": { "/main.ts": { "lodash-es": "/node_modules/lodash-es/lodash.js" } } }
//!
//! Host imports (`chisel_core::host`): the request's `host` names the bridges a module imports from
//! (`import { setPosition } from "host:gl"`) and, with `compat`, reads a member of a bridge's
//! global (`_creator.setPosition`) as its import; the answer's `host` says what the bundle uses of
//! each bridge:
//!   stdin : { …, "host": { "compat": true, "bridges": { "gl": { "global": "_creator", "min": 1, "members": { "setPosition": {} } } } } }
//!   stdout: { "code": "…", …, "host": { "gl": { "imports": ["setPosition"] } } }
//! In the compatibility mode a member the table does not name (`_creator.fromPlugin(…)`, one a
//! plugin registers at run time) stays a read of the global, as with no table, and each read that
//! ships is a warning of the kind `"host-unknown-member"` at its place (an `import` of it is still
//! an error):
//!   stdout: { …, "host": { "gl": { "imports": ["setPosition"], "global": true } },
//!             "diagnostics": ["/main.ts:2:1: host: unknown member: \"fromPlugin\" of `_creator` (the bridge \"gl\") is not in the host's table: it is read on the global at run time, not imported"],
//!             "warnings": [{ "path": "/main.ts", "line": 2, "col": 1, "message": "host: unknown member: …", "kind": "host-unknown-member" }] }
//! A member marked `"args": true` has its calls' constant arguments reported (`host.rs`'s `args`,
//! docs/host-imports.md, "Constant arguments"): the distinct lists, in order, of the calls whose every
//! argument is a literal (a string, a template with no substitution, a number or its negation, a
//! boolean, `null`) in what ships, and `dynamic` when the list may not be all (a call of anything
//! else or a spread, a use that is no call, the bridge's global taken as a value):
//!   stdin : { …, "host": { "compat": true, "bridges": { "gl": { "global": "_creator", "members": { "builtinMaterial": { "args": true } } } } } }
//!   stdout: { …, "host": { "gl": { "imports": ["builtinMaterial"], "args": { "builtinMaterial": { "calls": [["lit"], ["unlit"]], "dynamic": true } } } } }
//!
//! Messages: `error` (the failure: every error the build finds, in the module graph's order, at
//! most 50 and then `and <n> more errors`) and `diagnostics` (what is no error) are text, one
//! message a line, `path:line:col: message` where it has a place (the path a key of `files`, the
//! line and the column 1-based, of the module as written, the column in characters); `errors` and
//! `warnings` are the same, structured, each `{ "path"?, "line"?, "col"?, "message", "kind"? }`
//! (no place: a message of the build as a whole; `kind`: `"syntax"` for a syntax error, whose
//! message is `syntax error: <the parser's message>`, `"host-unknown-member"` for the warning at a
//! read of a member the host table does not name, whose message is `host: unknown member: …`):
//!   stdout: { "code": "", "diagnostics": [], "error": "/main.ts:2:19: cannot find module \"./x\": …",
//!             "errors": [{ "path": "/main.ts", "line": 2, "col": 19, "message": "cannot find module \"./x\": …" }] }
//!
//! Exit codes: 0 ok · 1 compile error (error field set) · 2 bad invocation / unreadable input.

use std::collections::HashMap;
use std::io::Read;

use chisel_core::comptime::{Data, Failure, Sandbox};
use chisel_core::types::Checks;
use chisel_core::{bundle, Hooks, Input, Output, Resolved, Tree};

/// A request's `resolved` table: importer → specifier as written → the key in `files` of the
/// module it names.
pub type Resolutions = HashMap<String, HashMap<String, String>>;

/// The bytecode back end.
#[derive(Clone, Copy)]
pub struct BackEnd {
    /// A bundle's tree to the bytes of a bytecode file, or the compile error.
    pub bytecode: fn(tree: Tree) -> Result<Vec<u8>, String>,
    /// The errors of the modules' declared number types, by the engine's rules.
    pub check: fn(checks: &Checks) -> Vec<String>,
    /// The evaluator of `comptime` (`chisel_core::comptime::Evaluate`): the calls an app marks are
    /// evaluated at build, on every bundle, asked for the file or not.
    pub evaluate: fn(sandbox: &Sandbox) -> Result<Vec<Result<Data, Failure>>, String>,
}

/// One request from stdin, answered on stdout. `back_end` is the back end of the bytecode mode,
/// when this binary has one.
pub fn run(back_end: Option<BackEnd>) -> ! {
    let mut buf = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
        eprintln!("chisel: failed to read stdin: {e}");
        std::process::exit(2);
    }

    let mut request: serde_json::Value = match serde_json::from_str(&buf) {
        Ok(v) => v,
        Err(e) => bad(format!("invalid input json: {e}")),
    };
    // Whether the caller asks for the file (the value names the bundle).
    let asked = match request.get_mut("bytecode").map(serde_json::Value::take) {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::String(_)) => true,
        Some(_) => bad("invalid input json: `bytecode` is the name of the bundle".into()),
    };
    // The imports the caller resolved itself.
    let resolved: Option<Resolutions> = match request.get_mut("resolved").map(serde_json::Value::take) {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => match serde_json::from_value(v) {
            Ok(t) => Some(t),
            Err(e) => bad(format!("invalid input json: `resolved` is {{ importer: {{ specifier: path }} }}: {e}")),
        },
    };

    let input: Input = match serde_json::from_value(request) {
        Ok(i) => i,
        Err(e) => bad(format!("invalid input json: {e}")),
    };

    let (out, compiled) = build(input, back_end, asked, resolved.as_ref());
    let failed = out.error.is_some();
    match serde_json::to_value(&out) {
        Ok(mut v) => {
            if let Some(bytes) = compiled {
                v["bytecode"] = serde_json::Value::String(base64(&bytes));
            }
            println!("{v}");
        }
        Err(e) => eprintln!("chisel: failed to serialize output: {e}"),
    }
    std::process::exit(if failed { 1 } else { 0 });
}

/// What one request makes, without the JSON: the bundle of `input`, its modules' declared types
/// checked by the back end's rules when there is a back end (an error fails the build), and with
/// `bytecode` the bundle's bytecode file, compiled from the tree the bundle is printed from. Code the
/// back end cannot compile is a diagnostic (`bytecode: <why>`) and no file: the bundle is good
/// either way; a build that fails has no file either. `resolved` are the imports the caller
/// resolved itself (the request's table).
pub fn build(input: Input, back_end: Option<BackEnd>, bytecode: bool, resolved: Option<&Resolutions>) -> (Output, Option<Vec<u8>>) {
    let mut result: Option<Result<Vec<u8>, String>> = None;
    let slot = &mut result;
    let check = back_end.map(|b| b.check);
    let evaluate = back_end.map(|b| b.evaluate);
    let mut compile = back_end.filter(|_| bytecode).map(|b| move |tree: Tree| *slot = Some((b.bytecode)(tree)));
    let check = check.as_ref().map(|f| f as &dyn Fn(&Checks) -> Vec<String>);
    let comptime = evaluate.as_ref().map(|f| f as &dyn Fn(&Sandbox) -> Result<Vec<Result<Data, Failure>>, String>);
    let table = resolved.map(|t| move |importer: &str, spec: &str| t.get(importer).and_then(|m| m.get(spec)).map_or(Resolved::Default, |key| Resolved::File(key.clone())));
    let resolve = table.as_ref().map(|f| f as &dyn Fn(&str, &str) -> Resolved);
    // The paths a message of the back end's names, for its structured form.
    let paths: Vec<String> = input.files.keys().cloned().collect();
    let mut out = bundle(input, Hooks { check, tree: compile.as_mut().map(|f| f as &mut dyn FnMut(Tree)), comptime, resolve, load: None });
    drop(compile);
    let failed = out.error.is_some();
    let compiled = match result {
        Some(Ok(bytes)) if !failed => Some(bytes),
        Some(Err(e)) if !failed => {
            out.warnings.extend(chisel_core::problems(&e, paths.iter().map(String::as_str)).into_iter().map(|p| chisel_core::Problem { message: format!("bytecode: {}", p.message), ..p }));
            out.diagnostics.push(format!("bytecode: {e}"));
            None
        }
        _ => None,
    };
    (out, compiled)
}

/// A request that cannot be served: the error on stdout, exit code 2.
fn bad(error: String) -> ! {
    let errors = vec![chisel_core::Problem { path: None, line: None, col: None, message: error.clone() }];
    emit(&Output { error: Some(error), errors, ..Default::default() });
    std::process::exit(2);
}

fn emit(out: &Output) {
    match serde_json::to_string(out) {
        Ok(s) => println!("{s}"),
        Err(e) => eprintln!("chisel: failed to serialize output: {e}"),
    }
}

/// Standard base64 with padding: a JSON string is the only way bytes travel in this protocol.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// The request's `resolved` table is the client's resolver: a bare specifier it names is the
    /// module of the map under that key, one it does not name goes to chisel's rules.
    #[test]
    fn the_resolved_table_resolves() {
        let files = [("/main.ts", "import { a } from \"pkg\"
import { b } from \"./b\"
console.log(a, b)
"), ("/lib/pkg.mjs", "export const a = 1
"), ("/b.ts", "export const b = 2
")];
        let input = || chisel_core::Input { files: files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), entry: "/main.ts".into(), ..Default::default() };
        let table: super::Resolutions = [("/main.ts".to_string(), [("pkg".to_string(), "/lib/pkg.mjs".to_string())].into())].into();
        let (out, _) = super::build(input(), None, false, Some(&table));
        assert!(out.error.is_none(), "{:?}", out.error);
        assert!(out.code.contains("const a = 1") && out.code.contains("const b = 2"), "{}", out.code);
        let (out, _) = super::build(input(), None, false, None);
        assert!(out.error.is_some());
    }

    #[test]
    fn base64_pads() {
        for (bytes, text) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(super::base64(bytes.as_bytes()), text);
        }
    }
}
