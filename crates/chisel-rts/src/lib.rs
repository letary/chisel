//! The bytecode back end: a bundle's text compiled by rust-ts to a bytecode file, the same bytes
//! `rts compile` writes for that text. A host loads the file with `rts_eval`, which verifies it.
//!
//! The text is parsed again here, by rust-ts's own front end. The step after this one hands over
//! chisel's tree instead (both projects are on the same `swc_ecma_ast`), which is what carries the
//! declared `f64` / `i32` types through.

use rts_builtins::REALM;

/// The bytecode file for `code`, or the compile error. `file` is the name the file records as its
/// source: an error's `stack` reads `<file>:<line>:<column>`.
///
/// One thread at a time: rust-ts's compiler interns names in state of the process.
pub fn bytecode(code: &str, file: &str) -> Result<Vec<u8>, String> {
    let globals = REALM.global_names();
    let module = rts_front::compile(code, file, &globals).map_err(|e| e.to_string())?;
    rts_vm::bytecode::write(&module, globals.len())
}

#[cfg(test)]
mod tests {
    use super::bytecode;

    // One test, so one thread: the compiler is not thread-safe.
    #[test]
    fn a_bundle_becomes_a_file_and_an_error_names_its_place() {
        let file = bytecode("const a = { b: 1 }; print(a.b)", "app.js").unwrap();
        assert!(rts_vm::bytecode::is_bytecode(&file));
        let back = rts_vm::bytecode::read(&file, &rts_builtins::REALM.global_names());
        assert!(back.is_ok(), "the file loads and verifies");
        assert_eq!(bytecode("let x = ;", "app.js").unwrap_err(), "app.js:1:9: Expression expected");
    }
}
