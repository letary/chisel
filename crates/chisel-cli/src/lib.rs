//! chisel CLI — JSON over stdio. Reads an `Input` on stdin, writes an `Output` on stdout.
//!
//! Protocol:
//!   stdin : { "files": { "/main.ts": "..." }, "entry": "/main.ts", "format": "esm", "minify": false }
//!   stdout: { "code": "...", "diagnostics": [], "error": null }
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
//!
//! Exit codes: 0 ok · 1 compile error (error field set) · 2 bad invocation / unreadable input.

use std::io::Read;

use chisel_core::comptime::{Data, Failure, Sandbox};
use chisel_core::types::Checks;
use chisel_core::{bundle, Hooks, Input, Output, Tree};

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

    let input: Input = match serde_json::from_value(request) {
        Ok(i) => i,
        Err(e) => bad(format!("invalid input json: {e}")),
    };

    let (out, compiled) = build(input, back_end, asked);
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
/// either way; a build that fails has no file either.
pub fn build(input: Input, back_end: Option<BackEnd>, bytecode: bool) -> (Output, Option<Vec<u8>>) {
    let mut result: Option<Result<Vec<u8>, String>> = None;
    let slot = &mut result;
    let check = back_end.map(|b| b.check);
    let evaluate = back_end.map(|b| b.evaluate);
    let mut compile = back_end.filter(|_| bytecode).map(|b| move |tree: Tree| *slot = Some((b.bytecode)(tree)));
    let check = check.as_ref().map(|f| f as &dyn Fn(&Checks) -> Vec<String>);
    let comptime = evaluate.as_ref().map(|f| f as &dyn Fn(&Sandbox) -> Result<Vec<Result<Data, Failure>>, String>);
    let mut out = bundle(input, Hooks { check, tree: compile.as_mut().map(|f| f as &mut dyn FnMut(Tree)), comptime });
    drop(compile);
    let failed = out.error.is_some();
    let compiled = match result {
        Some(Ok(bytes)) if !failed => Some(bytes),
        Some(Err(e)) if !failed => {
            out.diagnostics.push(format!("bytecode: {e}"));
            None
        }
        _ => None,
    };
    (out, compiled)
}

/// A request that cannot be served: the error on stdout, exit code 2.
fn bad(error: String) -> ! {
    emit(&Output { error: Some(error), ..Default::default() });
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
    #[test]
    fn base64_pads() {
        for (bytes, text) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(super::base64(bytes.as_bytes()), text);
        }
    }
}
