# chisel-tsundere

The `chisel` binary with a bytecode back end: everything `chisel-cli` does, and with a bundle
its [tsundere](https://github.com/letary/tsundere) bytecode file, when the request asks for it
(`crates/chisel-cli/src/lib.rs`). The back end is this crate's library (`src/lib.rs`): the binary
is its thin `main`, and a tool that bundles a project and runs it (chisel's core with the engine)
depends on the library: `chisel_tsundere::bundle(input, true)` gives the bundle and its file as the
binary does, `bytecode` and `check` are what it hooks into `chisel_core::bundle`
(`chisel_core::Hooks`). `bytecode_with(tree, &Options { debug: false })` writes the file with the
engine's options (`chisel_tsundere::Options` is `tsundere_vm::bundler::Options`: at the pinned
engine, `debug`, the debug section of positions and real names, on by default), and `table` is
chisel's table of the declared types as the engine takes it, for a caller that calls
`tsundere_vm::bundler` itself:

```rust
let mut file = None;
let out = chisel_core::bundle(input, Hooks {
    check: Some(&chisel_tsundere::check),
    comptime: Some(&chisel_tsundere::comptime::evaluate),
    tree: Some(&mut |tree| file = Some(chisel_tsundere::bytecode_with(tree, &Options { debug: false }))),
    ..Default::default()
});
``` chisel hands the engine the tree it prints the bundle from
(`chisel_core::Tree`: after linking and minifying, before printing), so the text is not parsed
again; a host loads the file with `tsun_eval`, which verifies it.

```
stdin : { "files": { … }, "entry": "/main.ts", …, "bytecode": "app.js" }
stdout: { "code": "<the bundle>", "diagnostics": [], "bytecode": "<the file, base64>" }
```

`"bytecode"` asks for the file (its value names the bundle). A `chisel` built without the back
end ignores the field and answers with the bundle alone. Code the engine cannot compile gives
the bundle, no file, and a diagnostic that starts with `bytecode:` (`/src/player.ts:4:3: …`, the
place in the module).

## What is chisel's and what is the engine's

chisel changes the program; the engine executes it.

- **chisel** turns the program into another program that is still ordinary JS and runs on every
  engine: linking, tree-shaking, inlining a struct class's methods and replacing its objects by
  their fields, chain fusion, the minifier. It knows the modules, the types as
  written, and the SDK (through the vocabulary).
- **The engine** decides how the tree it is given runs: how values and objects lie in memory, the
  instructions, the checks at run time, the JIT. It knows nothing of the SDK: a name reaches it
  only as a string in the table.
- **One table beside the tree** is all that passes between them: the declared number types, the
  struct classes, the predictions, the functions' real names. chisel says what the author declared
  and what it inferred; the engine decides what to trust and checks it.
- **Types for what declares none are the engine's.** chisel hands over declarations only (fields,
  parameters, results, a variable that declares one); the engine types the locals that declare
  none from what flows into them, on the tree it is given (its ARCHITECTURE.md, "Inference"). A
  minifier's temps and renamed locals are locals like any other there, so nothing of chisel's
  shapes the tree for it.

For a new feature: would it speed up the other engines too (chisel)? does it need a new
instruction, a layout or a check at run time (the engine)? does it depend on the SDK's names
(chisel, through the vocabulary)? The rules of typed code are the engine's code
(`tsundere_vm::bundler::check`),
called from here, so there is one implementation. Where chisel shapes the tree for the engine
alone (the second minification that keeps the gates' calls, see below), it is said so; such
places stay few.

## What the file says of the source

The positions in the file are those of the modules the statements came from, file, line and
column, and a stack shows each function's real name, the one the module gave it before the
minifier renamed it (`chisel_core::real_names`):

```
    at Player.update (/src/player.ts:42:7)
    at runGame (/main.ts:12:3)
```

So a host on this engine needs no source map. The sources, the positions and the real names are
the file's debug section, its last part: a file without it (the engine's writer leaves it out on
request, or a tool cuts it off) loads the same, and a stack then names each function by its place
in the file, `at t (#12+34)`. chisel writes it today.

The `name` of a function at run time stays the tree's (the mangled one); a class keeps its own
name in the bundle (the minifier's `keep_classnames`), so `Class.name` is the written one on every
engine.

`Format::Iife` wraps the printed code in `(()=>{…})();`; the engine compiles such a wrapper's body
as the script's top level, which is what the tree is, so one file serves either format.

A bundle with host imports (`import { setPosition } from "host:gl"`, chisel's README, "Host
imports") has their declarations at the tree's top, and `Tree::host` says what each import is (its
bridge and member, its level and the bridge's minimum, whether it may be missing, its signature):
what an engine that links a bundle's imports at load takes. The engine this crate pins has no
import table yet, so `bytecode_with` lowers the declarations first, as the text has them
(`chisel_core::host::lower`: each import read once from its bridge's global), and the file reads
the globals as the JS hosts do.

## Building

This crate is a workspace of its own, outside chisel's, because it builds on tsundere's nightly
toolchain (`rust-toolchain.toml` here, the same channel as tsundere's) while chisel proper stays
on stable. It is the binary a release ships (`.github/workflows/release.yml`): `@letary/chisel`
on npm is this one.

The engine is its library `tsundere-vm` with the `bundler` feature, a `git` dependency pinned to
a commit of https://github.com/letary/tsundere. To work on both projects at once, build against a
checkout instead (the same flag for `cargo test`; the patch is keyed by the package's name,
`tsundere-vm`, and points at its folder, `crates/vm`):

```
cargo build -j 8 --release --config 'patch."https://github.com/letary/tsundere".tsundere-vm.path="<tsundere>/crates/vm"'
```

Building with the flag rewrites `Cargo.lock` to the checkout's crates: put the committed one back
before a commit. The engine's `swc_ecma_ast` and `swc_common` (re-exported as
`tsundere_vm::bundler::swc_ecma_ast` / `swc_common`) must be the ones chisel's `swc_core` resolves
(31 and 28): the tree is handed over as it is.

```
cd crates/chisel-tsundere
cargo build -j 8 --release     # target/release/chisel
cargo test -j 8
```

The file is tied to the engine it was compiled for: its header carries the layout's version and a
fingerprint of the opcode table, and an engine of another refuses it as another version. A host
and the chisel that compiles for it are built from the same commit of tsundere.

## Declared number types

A module's `f64` / `i32` (the SDK's aliases of `number`, `chisel_core::types`) reach the engine
with the tree, never in the text, and the engine compiles typed code with them where the minified
tree still bears a type out; one it no longer does is left out, never an error
(`tsundere_vm::bundler::bytecode_tree`). A method's typed parameters and result travel the same way (a method is
called as a value: the engine converts its typed parameters at its entry). Before linking, the modules that declare them are checked by the
engine's rules as written (`tsundere_vm::bundler::check`), whether the request asks for the file or not: an error
there fails the build, `path:line:col: message` in the module, one a line. With
`CHISEL_TYPES_LOG=1` the back end reports on stderr what became of the types (how many the modules
declared, how many the tree has, how many are typed, each one left out and why, how many locals the
engine typed by inference); any other value is a file the report is appended to.

## Hints

Beside the number types and the struct classes, chisel hands the engine what a place is declared
to hold where the engine can guard its reads by it (`chisel_core::structs`, `Types::hints`,
`hint_results`, `fields`, the engine's `TypeTable::hints`, `result_hints`, `field_hints`): a dense array (`f64[]`, `i32[]`, `Array<f64>`, an alias of one), a typed
array by its global class's name, an array of struct instances (`Vec3[]`), an instance of a class
whose fields are declared so, an object type with such properties. chisel says what the author
declared; the engine decides: a variable, a field or a result declared `f64[]` makes the arrays
stored into it dense, a parameter so declared is a prediction only. A number type written with a
name the module imports (`import { f64 } from "./typed"`, as the SDK's own modules write it) is
resolved through the imports like the struct marker, and a gate imported by name is to the check
a function of one parameter with the gate's result.

## Compile-time evaluation

The calls an app or the SDK marks `comptime` (chisel's README, "Compile-time evaluation") are
evaluated here, on every bundle, asked for the file or not: chisel builds the program
(`chisel_core::comptime::Sandbox`) and hands it to `comptime::evaluate` (`Hooks::comptime`), which
compiles it once from its tree (a stack names the modules' files and lines), runs it in a fresh
context of one engine per expression and reads each value out with one walk (`Value::walk`) into
chisel's data, which chisel writes back. The program calls `__chisel_tick` every 4096 steps; the
evaluator defines it, and it throws once an evaluation runs past its wall time or takes more memory
than its limit (the request's `comptime.timeMs` / `memoryMb`): the engine's heap and, in the
`chisel` binary, whose allocator counts what it holds (`main.rs`), the rest of what it allocates.
One engine exists in a process at a time: evaluations are serialized, and a process that holds an
engine of its own while it bundles folds nothing (a diagnostic says so), as a chisel without the
engine does.

## The header of a bundle

The SDK's compiler puts the bundle's header lines in front of the code after chisel returns. The
file made here has no header, and needs none compiled in: a bytecode file keeps a script's leading
comments as text (its preamble). The SDK writes the same header into the file
(`sdk/src/compile/bytecode.ts` in lecodes-next); the positions are the modules', which no header
moves.
