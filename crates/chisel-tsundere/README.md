# chisel-tsundere

The `chisel` binary with a bytecode back end: everything `chisel-cli` does, plus the protocol's
bytecode mode (`crates/chisel-cli/src/lib.rs`), which compiles a finished bundle's text to a
[tsundere](../../../../Research/tsundere) bytecode file. The bytes are the ones `tsun compile` writes
for the same text; a host loads them with `tsun_eval`, which verifies the file before it runs.

```
stdin : { "bytecode": { "code": "<the bundle>", "file": "app.js" } }
stdout: { "code": "", "diagnostics": [], "bytecode": "<the file, base64>" }
```

A `chisel` built without the back end answers that request with an error and exit code 2.

## Building

This crate is a workspace of its own, outside chisel's, because it needs two things chisel proper
does not:

- a checkout of tsundere at `../../../../Research/tsundere` (a path dependency until that project
  has a remote; then a `git` dependency with a `rev`, and this crate can become a feature of
  `chisel-cli`);
- tsundere's nightly toolchain (`rust-toolchain.toml` here, the same channel as tsundere's).

```
cd crates/chisel-tsundere
cargo build --release     # target/release/chisel
cargo test
```

The file is tied to the engine it was compiled for: its header carries a fingerprint of the
opcode table, and an engine with another table refuses it as another version. A host and the
chisel that compiles for it are built from the same commit of tsundere.

## Why the mode takes text

The SDK's compiler adds the bundle's header lines after chisel returns, and the file's line
numbers have to be the shipped bundle's. So bundling and compiling are two requests today. The
next step hands chisel's tree over instead of text (both projects are on `swc_ecma_ast` 31),
which carries the declared `f64` / `i32` types that the text of a bundle no longer has.
