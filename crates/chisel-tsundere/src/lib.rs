//! The bytecode back end: a bundle's code compiled by tsundere to a bytecode file, the same bytes
//! `tsun compile` writes for that text. A host loads the file with `tsun_eval`, which verifies it.
//! The file comes with the bundle, in the one answer (chisel-cli's protocol).
//!
//! The text is parsed again here, by tsundere's own front end. The step after this one hands over
//! chisel's tree instead (both projects are on the same `swc_ecma_ast`), which is what carries the
//! declared `f64` / `i32` types through.

/// The bytecode file for `code`, or the compile error. `file` is the name the file records as its
/// source: an error's `stack` reads `<file>:<line>:<column>`.
pub fn bytecode(code: &str, file: &str) -> Result<Vec<u8>, String> {
    tsun::bytecode(code, file).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::bytecode;

    #[test]
    fn a_bundle_becomes_a_file_and_an_error_names_its_place() {
        let file = bytecode("const a = { b: 1 }; print(a.b)", "app.js").unwrap();
        assert!(tsun::is_bytecode(&file));
        assert_eq!(bytecode("let x = ;", "app.js").unwrap_err(), "app.js:1:9: Expression expected");
    }
}
