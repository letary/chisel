# Tests

```sh
cargo test                                   # chisel-core and chisel-cli
(cd crates/chisel-tsundere && cargo test)    # the bytecode back end: a workspace of its own
node scripts/robustness.mjs                  # a broad syntax corpus through the binary
node scripts/run.mjs <file|dir>              # a quick bundle
```

Most programs in the tests are bundled with a pass and without it, readable and minified, and run
on node; what they print must match. With `CHISEL_TEST_QJS` / `CHISEL_TEST_BUN` the owned values'
programs also run on QuickJS and on JavaScriptCore without its JIT, and with `TSUN_DEV` /
`TSUN_DEV_JIT` the back end's tests run on the tsundere engine's text, bytecode and JIT
([debugging.md](debugging.md)).

## chisel-core (`crates/chisel-core/tests`)

Every file is a module of one test program, `all.rs`: `cargo test inline::` runs one file's tests.

| file | what it covers |
|---|---|
| `bundle.rs` | The bundler as a whole: strip and codegen, the linker, method tree-shaking, user code's tree-shaking, `define`, default exports, source maps, date fusion. |
| `inline.rs` | Inlining and scalar replacement ([fuse.md](fuse.md)) on a copy of the SDK's math in `fixtures/math-sdk/`, with randomized values through every inlined method. |
| `methods.rs` | `this.m(…)` of an ordinary class written out. |
| `getters.rs` | The getters read on `this`. |
| `aspects.rs` | The aspects pass, on a model of an SDK's aspects in `fixtures/aspects-sdk/`. |
| `values.rs`, `values_programs.rs` | Owned values ([owned-values.md](owned-values.md)): every program with the pass and without, with the inliner and without. |
| `comptime.rs` | `comptime` without an engine: the wrappers go and nothing is evaluated. |
| `host.rs` | Host imports: each presence-test shape folded and kept, the compatibility mode, unknown members, the errors, the constant arguments; every program run against a fake bridge, present and absent. |
| `infer.rs` | chisel's own type inference and the typed fields it hands a back end. |
| `types.rs` | The declared number types: what is collected, the gates, the check, the two minifications. |
| `vocab.rs` | The vocabulary: the passes key only on the names the SDK declares. |
| `reactive_ui.rs`, `flatten_ui.rs` | The UI rewrites ([ui.md](ui.md)). |
| `namespaces.rs` | Namespace imports and exports, run on node against what node prints. |
| `tla.rs` | Top-level `await` in the entry module. |
| `modules.rs` | The answer's `modules`. |
| `json.rs` | JSON modules. |
| `resolve.rs` | A client's resolver (`Hooks::resolve`, `resolved`). |
| `places.rs` | Every message of a build names its place. |
| `scan.rs` | Scan mode. |

## chisel-cli (`crates/chisel-cli/tests`)

| file | what it covers |
|---|---|
| `npm.rs` | The npm package: the fields its types declare are the ones the binary reads and writes, and `compile()` runs the binary. |

## chisel-tsundere (`crates/chisel-tsundere/tests`)

| file | what it covers |
|---|---|
| `bytecode.rs` | The back end as a client outside the crate calls it, and the whole chain from source to bytecode. |
| `typed.rs` | Typed classes in the engine's table. |
| `targets.rs` | The member sites' targets, which the engine inlines behind a guard. |
| `values.rs` | Owned values on the engine: every program of chisel-core's `values_programs.rs`. |
| `comptime.rs` | `comptime` with the engine as the evaluator, every program run on node folded and not. |
| `host.rs` | The bytecode file's import table, linked against an engine's bridges. |
