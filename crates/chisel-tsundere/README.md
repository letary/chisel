# chisel-tsundere

The `chisel` binary with a bytecode back end: everything `chisel-cli` does, and with a bundle
its [tsundere](https://github.com/letary/tsundere) bytecode file, when the request asks for it
(`crates/chisel-cli/src/lib.rs`). The back end is this crate's library (`src/lib.rs`): the binary
is its thin `main`, and a tool that bundles a project and runs it (chisel's core with the engine)
depends on the library: `chisel_tsundere::bundle(input, true)` gives the bundle and its file as the
binary does, `bytecode` and `check` are what it hooks into `chisel_core::bundle`
(`chisel_core::Hooks`). `bytecode_with(tree, &Options { debug: false })` writes the file without
its debug section (`chisel_tsundere::Options`: `debug`, the section of positions and real names, on
by default; the host imports' declarations come with the tree, see "Host imports" below). For a
caller that calls `tsundere_vm::bundler` itself, `table` is chisel's table of the declared types as
the engine takes it, and `host_imports(tree.host)` the tree's host imports as the engine's
declarations (`Options::host` there):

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
  engine: linking, tree-shaking, inlining a typed class's methods and replacing its objects by
  their fields, chain fusion, the minifier. It knows the modules, the types as
  written, and the SDK (through the vocabulary).
- **The engine** decides how the tree it is given runs: how values and objects lie in memory, the
  instructions, the checks at run time, the JIT. It knows nothing of the SDK: a name reaches it
  only as a string in the table.
- **One table beside the tree** is all that passes between them: the declared number types, the
  typed classes' fields (`field_types`, whether or not a class says `implements Struct`: the
  marker is chisel's alone, the owned values), the class hints, the functions' real names. The
  engine's deprecated struct entries (`structs`, `predictions`) stay empty. chisel says what the author declared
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

## Host imports

A bundle with host imports (`import { setPosition } from "host:gl"`, chisel's
[host imports](../../docs/host-imports.md)) has their declarations at the tree's top, and `Tree::host` says what each import is (its
bridge and member, its level and the bridge's minimum, whether it may be missing, its signature).
The engine compiles the declarations as they are to its import table, which the file carries (the
engine's docs/host-imports.md): `bytecode_with` hands it what the request's table says of each
import (`host_imports`, the engine's `HostImports`):

- each bridge the bundle imports from, with its `min` as the least level the program needs;
- each import by its bridge and its member's name, **optional** unless every host the build
  targets has it (`since` ≤ the bridge's `min`, not `optional`: chisel's *present*), with its
  **signature** when the request's table gives both `params` and `result` (half of one would make
  a host's function fail to match for what the table does not say), else none.

Nothing of it reads a bridge's global: the file names no `_creator`. A host gives the context it
runs the file in its bridges (`ctx.bridge("gl").level(3).function("setPosition", …)`, the C API's
`tsun_bridge_set` / `tsun_bridge_level`), and the engine links the table when it loads the file: a
bridge below the level the program needs, a required import the bridge lacks, a declared signature
the host's function does not match (or a function that declares none), and the file does not run,
the engine's link error listing every problem; an optional import the host lacks is `undefined`,
which the program tests. `tsundere_vm::file::imports` reads a file's table with no engine, so a
host can leave the engines a program does not need unstarted. What still reads a global (a data
property, a whole-bridge test, what the compatibility mode leaves as written: a member the table
does not name among it) reads the one the host installs, as on the JS hosts.

The types are the engine's declared ones; each kind of chisel's table has its counterpart:

| the request's table | the engine (`HostType`) |
|---|---|
| `f64` `f32` `i32` `u32` `i16` `u16` `i8` `u8` `i64` `u64` | the same number type |
| `bool`, `string`, `function` | `Bool`, `String`, `Function` (a callback) |
| `Int8Array` … `BigUint64Array`, `Uint8ClampedArray` | `TypedArray` of that element kind |
| `any` | `Value` (a value the program does not describe) |
| `ArrayBuffer` | `Value`: the engine has no buffer type, and reads an ambient declaration's `ArrayBuffer` so; a host that takes the bytes as `&[u8]` is to be declared `Uint8Array` |
| `rest` | `Rest` (its `?` dropped: a rest may take no argument anyway) |
| `void` (a result) | `Void` (its `?` dropped: nothing to be missing) |
| `?` on any other | the parameter's `optional` (it may be missing, `undefined` or `null`), the result's (it may be `null`) |

What the caller's table must guarantee: the types are the **host's own**, not the TypeScript an SDK
writes, because the link compares classes strictly where the calls depend on them. Each number type
is its own class (an `f32` is no `f64`, a `u32` no `i32`: the engine's typed call passes the
representation the host's raw entry takes); a typed array's class includes its element type (a
`Uint8ClampedArray` is a `Uint8Array`'s, as a host's `&[u8]` takes both); `string`, `bool`,
`function` are each one; `any`, `ArrayBuffer` and anything else the host takes as a value (a
`Value`, a kept value, an instance of a host class, a struct) are one. The count of parameters,
each `?`, the count of required ones and the result's class and `?` must be the host's. A member
the table types wrongly does not link; a member it leaves untyped links to any function of that
name. A typed import whose parameters are numbers and booleans (none `?`) and whose result is a
number, a boolean or `void` is called with typed arguments by the engine's typed call (`CallI`:
unboxed from compiled code); any other call of an import is the plain call of its value, the host
converting the arguments as for a function read from an object.

Before linking, `check` checks the modules as written with the whole table
(`tsundere_vm::bundler::check_with`, `host_table`): a typed host function's result is typed in a
module that imports it as in the file (`const t: f64 = now()` passes; a function the table leaves
untyped gives a dynamic value). A member the compatibility mode reads on a global is no import in
the module as written, so its result is dynamic there.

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
engine typed by inference, and what chisel's own inference added and what it cost); any other
value is a file the report is appended to.

## Hints

Beside the number types and the typed classes, chisel hands the engine what a place is declared
to hold where the engine can guard its reads by it (`chisel_core::structs`, `Types::hints`,
`hint_results`, `fields`, the engine's `TypeTable::hints`, `result_hints`, `field_hints`): a dense array (`f64[]`, `i32[]`, `Array<f64>`, an alias of one), a typed
array by its global class's name, an array of a typed class's instances (`Vec3[]`: `ClassArray`), an instance of a class whose fields
are declared so (a typed class's whatever its fields' hints, number hints or not), an object type
with such properties. chisel says what the author
declared; the engine decides: a variable, a field or a result declared `f64[]` makes the arrays
stored into it dense, a parameter so declared is a prediction only. A number type written with a
name the module imports (`import { f64 } from "./typed"`, as the SDK's own modules write it) is
resolved through the imports like the `Struct` marker, and a gate imported by name is to the check
a function of one parameter with the gate's result.

An ordinary class's fields declared `f64` / `i32` (not optional) are typed fields
(`Types::field_types`, the engine's `TypeTable::field_types`): a contract the engine keeps as it
keeps a source's, each store converting, where the tree defines the field with an initialiser. The
module that declares one is checked, and a typed field without an initialiser fails the build at
its place, as it fails a source's compile.

## What chisel infers

Where nothing is written, chisel's own inference (`chisel_core::infer`, run on the linked tree for
a back end) adds what TypeScript knows and the minified tree has lost: a binding initialised by a
member read through declared fields, getters and properties, by an element of a declared array, by
a call of a function or a method with a declared result; a `for…of`'s element and an array
method's callback's parameters; a class's fields nobody annotated (`items = []`, `target = new
Body()`, a parameter property), which make their class one with hinted fields; a function's
result nobody annotated; an object literal's shape. They are hints, as the annotations' are, and
only hints: never `f64` / `i32`, never a dense array. The text of the bundle is the same with them
as without. For a measurement: `CHISEL_TYPES_INFER=off` (or a comma list of the rules: `locals`,
`members`, `builtins`, `loops`, `fields`, `results`, `objects`) picks what it infers, and
`CHISEL_TYPES_DUMP=<file>` writes the table the engine is handed, one entry a line, each by its
module, its byte offset in the module as parsed and its rule (`written` for an annotation's).

## The functions member sites reach

The engine puts a small method's or getter's body where it is called, behind a guard that proves
at run time that the call or the read runs exactly that function (its docs/language.md, "Inlined
calls"); it does not guess what a site reaches, the bundler names it (`TypeTable::targets`). chisel
does (`chisel_core::infer`, `targets.rs`, `Types::targets`), for every call `x.m(...)` and read `x.p`
of the linked tree, by where the member's name starts, the callee by where its function starts:

- **by the receiver's class**: what the inference knows of the receiver (`this` in a class's code,
  a declared or an inferred type, `new C`, a union with `null`; a class itself for a static
  method), the name resolved along the class's chain to the method (a call) or the getter (a read)
  an instance of the declared class reaches. A class below it that overrides the name makes the
  site polymorphic: it is named all the same, and its instances miss;
- **by a unique name**, a weaker guess where nothing is known of the receiver: a name exactly one
  class has a member of (a method, or a getter with a setter beside it), which no other class, no
  object literal and no write on another object has, and no builtin's prototype.

A target is a hint, never trusted: a wrong one costs a guard that misses (about a nanosecond), and
the declarations are believed as TypeScript checked them. Not named: a builtin's value (an array, a
string), a global's member (`Math.max`), an object literal, a field holding a function, a static
getter; nor, as cheap filters of what the engine refuses anyway, an async callee or a generator,
one with no body or past 256 nodes, one whose class is not at the module's top level, a call with a
spread or more arguments than parameters. The engine decides the rest (a body compiled to more
than 16 instructions, one with a closure, a `try`, `super` ...). `CHISEL_TARGETS=0` names nothing
(an A/B switch). With `CHISEL_TYPES_LOG` the report has a `targets:` line (how many named, by
which source, methods and getters, how many polymorphic), the calls and the reads of the tree the
engine got (named, and why the others are not) and the sites the engine inlined, counted in the
file's disassembly (its guards: `chisel_tsundere::inlined`, a measurement's cost). `CHISEL_TYPES_DUMP`
lists each target (`kind: "target"`, its `callee`), and `CHISEL_SITES_DUMP` each member site with
its `target` (its callee's real name and place) or why it has none (`untargeted`).

## Compile-time evaluation

The calls an app or the SDK marks `comptime` (chisel's [compile-time evaluation](../../docs/comptime.md)) are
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
