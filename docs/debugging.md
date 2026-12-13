# Debugging and measuring

chisel reports what its passes did through environment variables. A log takes `1` for stderr or
a file path, which it appends to.

## The passes

| variable | value | what it reports or does |
|---|---|---|
| `CHISEL_INLINE_LOG` | `1` or a file | What the inliner did to the code that ships: the call sites inlined by method, the calls kept and why, the objects dissolved and the ones that stayed with why, and where the `new` of typed classes left stand. |
| `CHISEL_INLINE_SITES` | a file | Each call the inliner kept (and each site past 40 nodes it inlined, with what it expands to and the objects it removes) and each object that stayed, with its code, dead code included. |
| `CHISEL_INLINE_OFF` | a comma-separated list | Turns forms of the inliner off, to measure what each costs and gains: `branch`, `stmts`, `fn`, `fn-any`, `alias`, `ctor-branch`, `retry`, `big`, `methods`, `infer` (the inference before the pass), `writes-by-type`; `getters` turns off the getters pass. |
| `CHISEL_INLINE_STRICT` | `1` | Holds a typed class's members to every write of the program ([fuse.md](fuse.md)). |
| `CHISEL_GETTERS_LOG` | `1` or a file | The getters pass's counts. |
| `CHISEL_ASPECTS_LOG` | `1` or a file | The aspects pass's counts. |
| `CHISEL_VALUES_LOG` | `1` or a file | What the owned values pass rewrote: the value types, the owners and their flat fields, the sites by form, the owner known or not. |
| `CHISEL_VALUES_REPORT` | a file | The migration report: every site where the owned values change what existing code does ([owned-values.md](owned-values.md)). |
| `CHISEL_COMPTIME_LOG` | `1` or a file | Each `comptime` call, folded (and its value's length) or kept and why, and the evaluations' count and time. |
| `CHISEL_HOST_LOG` | `1` or a file | The host imports: the compatibility mode's rewrites, the presence tests folded and kept, the imports that ship, the warnings, the `args` counts ([host-imports.md](host-imports.md)). |

## The bytecode back end

Read by `crates/chisel-tsundere`; what each reports is in [its README](../crates/chisel-tsundere/README.md).

| variable | value | what it reports or does |
|---|---|---|
| `CHISEL_TYPES_LOG` | `1` or a file | What became of the declared types, and what chisel's inference added and cost. |
| `CHISEL_TYPES_DUMP` | a file | The table the engine is handed, one entry a line. |
| `CHISEL_TYPES_INFER` | `off`, or a comma-separated list of rules | Which inference rules run (all when unset). |
| `CHISEL_TARGETS` | `0` | Names no call targets for the engine (an A/B switch). |
| `CHISEL_SITES_DUMP` | a file | Each member site, with its target or why it has none. |

## The tests

| variable | value | what it does |
|---|---|---|
| `CHISEL_TEST_QJS` | the path of `qjs` | The programs of the tests also run on QuickJS. |
| `CHISEL_TEST_BUN` | the path of `bun` | They also run on JavaScriptCore without its JIT. |
| `TSUN_DEV`, `TSUN_DEV_JIT` | the path of `tsun-dev` | The back end's tests run on the engine's text, bytecode and JIT. |
