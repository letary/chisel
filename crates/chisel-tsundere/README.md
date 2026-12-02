# chisel-tsundere

The `chisel` binary with a bytecode back end: everything `chisel-cli` does, and with a bundle
its [tsundere](../../../../Research/tsundere) bytecode file, when the request asks for it
(`crates/chisel-cli/src/lib.rs`). The bytes are the ones `tsun compile` writes for the bundle's
code; a host loads them with `tsun_eval`, which verifies the file before it runs.

```
stdin : { "files": { … }, "entry": "/main.ts", …, "bytecode": "app.js" }
stdout: { "code": "<the bundle>", "diagnostics": [], "bytecode": "<the file, base64>" }
```

`"bytecode"` is the name the file records as its source. A `chisel` built without the back end
ignores the field and answers with the bundle alone. Code the engine cannot compile gives the
bundle, no file, and a diagnostic that starts with `bytecode:`.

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

## The header of a bundle

The SDK's compiler puts the bundle's header lines in front of the code after chisel returns. The
file made here has no header, and needs none compiled in: a bytecode file keeps a script's leading
comments as text (its preamble), and its line numbers count them. The SDK writes the same header
into the file (`sdk/src/compile/bytecode.ts` in lecodes-next), and the result is byte for byte the
file of the shipped bundle.

The code is still parsed twice, by chisel and by tsundere's front end. The next step hands
chisel's tree over (both projects are on `swc_ecma_ast` 31), which carries the declared `f64` /
`i32` types that the text of a bundle no longer has.
