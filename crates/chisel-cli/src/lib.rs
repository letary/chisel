//! chisel CLI — JSON over stdio. Reads an `Input` on stdin, writes an `Output` on stdout.
//!
//! Protocol:
//!   stdin : { "files": { "/main.ts": "..." }, "entry": "/main.ts", "format": "esm", "minify": false }
//!   stdout: { "code": "...", "diagnostics": [], "error": null }
//! Scan mode (no bundling — per-module imports/exports facts):
//!   stdin : { "files": { … }, "scan": true }
//!   stdout: { "code": "", "scan": { "/main.ts": { "imports": ["/util.ts"], "hasExports": false } } }
//! Bytecode (with a bundle — the bundle's code compiled to a tsundere bytecode file as well):
//!   stdin : { "files": { … }, "entry": "/main.ts", …, "bytecode": "app.js" }
//!   stdout: { "code": "...", "diagnostics": [], "bytecode": "<the file, base64>" }
//!   The value is the name the file records as its source (an error's stack reads
//!   `<name>:<line>:<column>`). Only a chisel built with the back end answers with the file
//!   (crates/chisel-tsundere); another ignores the field, as a chisel that predates it does, and
//!   a caller tells by the answer. Code the back end cannot compile is a diagnostic
//!   (`bytecode: <why>`) and no file: the bundle is good either way. The file has no preamble: a
//!   caller that puts a header in front of the code puts it in the file too (tsundere's
//!   `with_preamble`; the layout is in its `crates/vm/src/bytecode.rs`).
//!
//! Exit codes: 0 ok · 1 compile error (error field set) · 2 bad invocation / unreadable input.

use std::io::Read;

use chisel_core::{bundle, Input, Output};

/// The bytecode back end: a bundle's text and the file name its errors carry, to the bytes of a
/// bytecode file or the compile error.
pub type Bytecode = fn(code: &str, file: &str) -> Result<Vec<u8>, String>;

/// One request from stdin, answered on stdout. `bytecode` is the back end of the bytecode mode,
/// when this binary has one.
pub fn run(bytecode: Option<Bytecode>) -> ! {
    let mut buf = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
        eprintln!("chisel: failed to read stdin: {e}");
        std::process::exit(2);
    }

    let mut request: serde_json::Value = match serde_json::from_str(&buf) {
        Ok(v) => v,
        Err(e) => bad(format!("invalid input json: {e}")),
    };
    // The name of the bytecode file's source, when the caller asks for the file.
    let file = match request.get_mut("bytecode").map(serde_json::Value::take) {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(name)) => Some(name),
        Some(_) => bad("invalid input json: `bytecode` is the name of the file's source".into()),
    };

    let input: Input = match serde_json::from_value(request) {
        Ok(i) => i,
        Err(e) => bad(format!("invalid input json: {e}")),
    };

    let mut out = bundle(input);
    let failed = out.error.is_some();
    let compiled = match (bytecode, file) {
        (Some(compile), Some(file)) if !failed && out.scan.is_none() => match compile(&out.code, &file) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                out.diagnostics.push(format!("bytecode: {e}"));
                None
            }
        },
        _ => None,
    };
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
