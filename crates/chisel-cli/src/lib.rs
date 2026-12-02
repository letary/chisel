//! chisel CLI — JSON over stdio. Reads an `Input` on stdin, writes an `Output` on stdout.
//!
//! Protocol:
//!   stdin : { "files": { "/main.ts": "..." }, "entry": "/main.ts", "format": "esm", "minify": false }
//!   stdout: { "code": "...", "diagnostics": [], "error": null }
//! Scan mode (no bundling — per-module imports/exports facts):
//!   stdin : { "files": { … }, "scan": true }
//!   stdout: { "code": "", "scan": { "/main.ts": { "imports": ["/util.ts"], "hasExports": false } } }
//! Bytecode mode (no bundling — a finished bundle's text compiled to a tsundere bytecode file):
//!   stdin : { "bytecode": { "code": "...", "file": "app.js" } }
//!   stdout: { "code": "", "diagnostics": [], "bytecode": "<the file, base64>" }
//!   Only a chisel built with the back end has it (crates/chisel-tsundere); another answers with an
//!   error and exit code 2, which is how a caller finds out.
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

    if let Some(job) = request.get_mut("bytecode").map(serde_json::Value::take) {
        let Some(compile) = bytecode else { bad("this chisel has no bytecode back end".into()) };
        let (Some(code), Some(file)) = (job.get("code").and_then(|v| v.as_str()), job.get("file").and_then(|v| v.as_str())) else {
            bad("invalid input json: bytecode needs `code` and `file`".into())
        };
        match compile(code, file) {
            Ok(bytes) => {
                println!("{}", serde_json::json!({ "code": "", "diagnostics": [], "bytecode": base64(&bytes) }));
                std::process::exit(0);
            }
            Err(e) => {
                emit(&Output { error: Some(e), ..Default::default() });
                std::process::exit(1);
            }
        }
    }

    let input: Input = match serde_json::from_value(request) {
        Ok(i) => i,
        Err(e) => bad(format!("invalid input json: {e}")),
    };

    let out = bundle(input);
    let failed = out.error.is_some();
    emit(&out);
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
