//! Shared by the integration tests.

/// The SDK's vocabulary manifest (`fixtures/vocab.json`, a copy of LeCodes' `sdk/src/chisel.ts`
/// held equal by its `scripts/chisel-parity.ts`) — what every test bundle is fed, like a real
/// LeCodes compile.
#[allow(dead_code)]
pub fn sdk_vocab() -> Option<serde_json::Value> {
    Some(serde_json::from_str(include_str!("../../../../fixtures/vocab.json")).expect("fixtures/vocab.json is JSON"))
}

/// A plain bundle: `chisel_core::bundle` with nothing hooked in.
#[allow(dead_code)]
pub fn bundle(input: chisel_core::Input) -> chisel_core::Output {
    chisel_core::bundle(input, chisel_core::Hooks::default())
}

/// What `code` prints on node, run as an ES module (`None`: node is not on the PATH). A program
/// that fails fails the test, with its stderr.
#[allow(dead_code)]
pub fn node(code: &str) -> Option<String> {
    node_files(&[("main.mjs", code)], "main.mjs")
}

/// What node prints for the module `entry` of `files` (unbundled ES modules, written to a folder
/// of their own), or `None` when node is not on the PATH.
#[allow(dead_code)]
pub fn node_files(files: &[(&str, &str)], entry: &str) -> Option<String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("chisel-node-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    }
    let out = std::process::Command::new("node").arg(dir.join(entry)).output();
    let _ = std::fs::remove_dir_all(&dir);
    let out = out.ok()?;
    assert!(out.status.success(), "node failed: {}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"))
}

/// What `code` prints on the other engines given (`CHISEL_TEST_QJS`: QuickJS's binary;
/// `CHISEL_TEST_BUN`: bun's, run as JavaScriptCore without its JIT), each with its name.
#[allow(dead_code)]
pub fn other_engines(code: &str) -> Vec<(&'static str, String)> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let mut out = Vec::new();
    for (engine, var) in [("qjs", "CHISEL_TEST_QJS"), ("jsc", "CHISEL_TEST_BUN")] {
        let Ok(bin) = std::env::var(var) else { continue };
        let path = std::env::temp_dir().join(format!("chisel-engine-{}-{}.mjs", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let text = if engine == "qjs" { format!("const console = {{ log: (...a) => print(a.map(String).join(\" \")) }};\n{code}") } else { code.to_string() };
        std::fs::write(&path, text).unwrap();
        let mut cmd = std::process::Command::new(bin);
        cmd.arg(&path);
        if engine == "jsc" {
            cmd.env("BUN_JSC_useJIT", "0");
        }
        let run = cmd.output();
        let _ = std::fs::remove_file(&path);
        let run = run.unwrap();
        assert!(run.status.success(), "{engine} failed: {}\n{code}", String::from_utf8_lossy(&run.stderr));
        out.push((engine, String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n")));
    }
    out
}
