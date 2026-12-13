# The request and the answer

The `chisel` binary reads one JSON request on stdin and writes one JSON answer on stdout. From
Node, `compile(request)` of the npm package sends it and gives the answer
([the README](../README.md#use)); from the command line:

```sh
echo '{"files":{"/main.ts":"..."},"entry":"/main.ts","inject":["/inject.ts"],"minify":true}' | chisel
```

```json
{ "code": "...", "diagnostics": [], "modules": [{ "path": "/main.ts" }] }
```

From Rust the same is a function: `chisel_core::bundle(Input { files, entry, ..Default::default() },
Hooks::default())`. The binary exits with 0 for a bundle, 1 for a build that failed (`error` is set)
and 2 for a bad invocation or a request it cannot read.

## The request

| field | default | what it is |
|---|---|---|
| `files` | required | Path → source. Paths are absolute (`/main.ts`); relative imports resolve against them. |
| `entry` | required | The entry module, a key of `files`. Not needed with `scan`. |
| `inject` | `[]` | Modules whose every export is a global that code uses without an import (esbuild's `inject:`). Usually the SDK's `inject.ts`. |
| `format` | `"esm"` | `"esm"`, or `"iife"`: a script that runs itself. |
| `minify` | `false` | The SWC minifier: compress, and mangle the top level ([how-it-works.md](how-it-works.md)). |
| `sourcemap` | `false` | A v3 source map in the answer's `map`. Its `sources` are the module paths, with no `sourcesContent`. |
| `define` | `{}` | Global substitutions (esbuild's `define:`): a free identifier a key names becomes the value, parsed as a number (`DEG2RAD` → `0.0174…`). Other values are ignored. |
| `assets` | `{}` | Asset path → URL. [Below](#assets). |
| `keep` | `[]` | Method names the host calls. [Below](#keep). |
| `resolved` | none | The imports the client resolves itself. [Below](#resolved). |
| `fuse` | `false` | Typed classes inlined, getters on `this` written out, `date()` chains fused: [fuse.md](fuse.md). |
| `values` | `true` | Owned values: [owned-values.md](owned-values.md). `false` bundles every class as written. |
| `comptime` | `{ "evaluate": true, … }` | The compile-time evaluation's switch and limits: [comptime.md](comptime.md). |
| `host` | none | The host's bridges: [host-imports.md](host-imports.md). Without it a `host:` import is an error. |
| `reactive_ui`, `flatten_ui` | `false` | The SDK's UI rewrites: [ui.md](ui.md). Both need `vocab`. |
| `vocab` | none | The SDK's names the passes key on. [Below](#vocab). |
| `names` | none | Name tables and key gates. [Below](#names). |
| `number_hints` | `false` | `number` declarations as hints for the engine. [Below](#number_hints). |
| `scan` | `false` | No bundle: each module's imports. [Below](#scan). |
| `bytecode` | `false` | The bundle's bytecode file too. [Below](#bytecode). |

### Modules in `files`

A module is TypeScript or JavaScript by its extension. A `.json` key whose text is JSON is a JSON
module: `import data from "./data.json"` is the value `JSON.parse` gives, written into the bundle as
a literal and tree-shaken like any binding. As in ES's JSON modules there is only the default
export, and a `__proto__` key is an own property. A `.json` key whose text is a module
(`export default { … }`, as the LeCodes SDK translates its JSON) is that module. Text that is
neither is JSON's syntax error at its place.

### `resolved`

```json
"resolved": { "/main.ts": { "lodash-es": "/node_modules/lodash-es/lodash.js" } }
```

The table maps an importer and a specifier, as the module writes it, to the key in `files` of the
module it names (`"./util"` may name `/src/util.mts`). An import the table does not name is
resolved by chisel's rules: a relative or absolute path is looked up in `files` as written, then
with `.ts`, `.js` and `/index.ts`. A bare specifier the table does not name is an error.

The specifiers stay as written, so every place chisel reports is the module's own line and column.
A module the host provides (a runner's built-in `"tsun"`) is a file the client puts in `files`, its
source reading what the host gives it: the bundle is one script, with no imports left for later.

From Rust the table is a function, `Hooks::resolve: Fn(importer, specifier) -> Resolved`, which
answers `File(key)`, `Default` for chisel's rules, or `Error(message)`, which fails the build at
the import. It is asked once for each specifier a module writes, a type-only import's too, because
the typed classes' types follow those. `Hooks::load: Fn(key) -> Option<text>` reads a module
`files` does not have, once, when the bundle needs it: a client can hand over the entry alone and
never parse a module itself.

### `assets`

```ts
import hero from "./hero.png"   // the URL assets maps "./hero.png" to
asset("./hero.png")             // the same, through the SDK's asset macro
```

An import of a path `files` does not have, with an extension that is not code's, is the URL the map
gives, a string at build; with no URL it is an error, `asset not found`. The asset macro (the
vocabulary's `assets.macro`) is replaced whether or not `files` has the path, and a path the map
does not name stays the path itself.

### `keep`

Instance-method names the host calls by name. No code of the bundle calls them, so the tree-shaking
would drop them; `keep` holds them on every class the bundle reaches that defines them. An entry
ending in `*` is a prefix: `["_*"]` keeps every method whose name starts with `_`. Accessors written
through a config object need no entry (`Object.assign(inst, { friction })`): an object-literal key
that matches an instance setter keeps that accessor pair.

### `vocab`

The SDK's **vocabulary manifest**: every SDK name a pass keys on, declared by the SDK in one object.
The passes are algorithms over SDK-shaped code, and the names they look for belong to the SDK.
Without a manifest none of those passes keys on any name: a program's own `date`, `asset`,
`UIText`, `Vec3` or `static _comps` is plain code.

| group | what it names |
|---|---|
| `ui` | The UI factories, their raw builders, the builder methods that keep a chain a node. |
| `signals` | The signal factories and `.value`. |
| `fusion` | `date`: its names and the methods the fusion lowers ([fuse.md](fuse.md)). |
| `compWrite` | The native owners: `hook`, `read`, `list`, `axes` ([owned-values.md](owned-values.md)). |
| `assets` | The asset macro. |
| `types` | `f64` / `i32` and their gates ([how-it-works.md](how-it-works.md)), the value-type marker `Struct`, `Shared`. |
| `comptime` | The marker function and its emit symbol's name ([comptime.md](comptime.md)). |
| `aspects` | The attachable classes, from schema 4 ([aspects.md](aspects.md)). |

The rules:

- **A manifest's entries replace the defaults.** A list is never merged. A group, field or role a
  manifest leaves out takes its default, which is off for the SDK's groups, so a manifest written
  before a group existed stays readable. A role is switched off by mapping it to `""`. An unknown
  field is an error.
- **chisel's own names are on by default, as spelled**: `types` (`f64`, `i32`, `Struct`, `Shared`)
  and `comptime` (`comptime`, its `emit`). Each keys only on what a program opts into: a global type
  declared outside the bundle (a free type name; a module's own type of that name is not one) or an
  inject entry's export. A client that declares them in a prelude passes nothing; a manifest may
  rename them, or switch one off with `""`.
- **`reactive_ui` / `flatten_ui` without a manifest are an error.** Such a request comes from an SDK
  older than the manifest, which would be bundled without its native owners' component writes.
- **Role maps** (`fusion.date.methods`) name the SDK method each lowering mirrors; the lowering
  itself stays in chisel. The math types have none: they are typed classes, whose methods chisel
  reads from their source.
- **`schema`** is the manifest's contract version. A schema newer than this chisel reads is an
  error (upgrade chisel), and so is one older than the oldest it reads, 3 (schemas 1 and 2 named
  the `Vec3` and curve fusions and the component-write helpers, which are gone: upgrade the SDK).

So an SDK rename is a manifest edit, and a chisel release is needed only when a pass's algorithm
changes or the schema grows. What stays in chisel and is no vocabulary: JS builtins, chisel's own
`__chisel_*` names, the helpers' calling conventions, and the values a mirrored method interprets
(date units, default arguments).

Shape and rules: [`crates/chisel-core/src/vocab.rs`](../crates/chisel-core/src/vocab.rs). The
LeCodes SDK's manifest (`sdk/src/chisel.ts`) is copied to [`fixtures/vocab.json`](../fixtures/vocab.json),
which the pass tests run on.

### `names`

```json
"names": {
  "tables": [{ "module": "/sdk/ui/transitions.ts", "name": "CATALOG" }],
  "gates": [{ "module": "/sdk/ui/transitions.ts", "name": "_optionTransitionId",
              "key": "transition", "otherwise": "_noOptionTransition" }]
}
```

What a string selects at run time, which the tree-shaking cannot see by itself.

- A **name table** is an object facade (`const CATALOG = { … }`, [how-it-works.md](how-it-works.md))
  that the SDK looks a run-time string up in, `CATALOG[name]`. Its members are kept by *string
  presence*: a string literal equal to the member's name anywhere in reachable code, a member's own
  value included (`{ push: "pop" }` carries `pop` with `push`). Nothing else keeps them: a
  `.push(…)` call is not a name. A template or `"lit" + x` keeps every member its literal part
  begins or ends.
- A **key gate** is an SDK function that matters only when some object carries a property
  (`options.transition`). Until reachable code writes that key (an object-literal key, `x.key = …`,
  a class field or accessor, the key as a string), the references to the function are held back.
  If nothing ever writes it, they become references to `otherwise`, a binding of the same module.

Both see the names in the bundle's code only: a name that arrives as run-time data is not seen (the
SDK's lookups warn about it). Without `names` every table bundles whole.

### `number_hints`

Hands the engine the places declared `number` as hints: a field of an ordinary class, a property of
an object type, a variable, a parameter, a result. The engine then reads them as numbers in
arithmetic. Compiled by the engine's JIT such code runs about twice as fast; interpreted it is up to
a quarter slower, since each read is converted by an instruction of its own. So it is for a build
whose hosts compile. Only the bytecode back end uses it.

### `scan`

```json
{ "files": { … }, "scan": true }
```
```json
{ "code": "", "scan": { "/main.ts": { "imports": ["/util.ts"], "hasExports": false } } }
```

No bundle: every JS / TS module in `files` is parsed (`.d.ts` skipped), and the answer gives each
one's resolved imports and whether it exports anything: what a client needs to find the entry
before it knows it. Every other field is ignored. A module that does not parse gets its own `error`
field; the scan does not fail.

### `bytecode`

```json
{ "files": { … }, "entry": "/main.ts", "bytecode": true }
```
```json
{ "code": "...", "diagnostics": [], "bytecode": "<the file, base64>" }
```

The binary built with the back end, `crates/chisel-tsundere` (the one npm ships), also compiles the
bundle to a [tsundere](https://github.com/letary/tsundere) bytecode file. Code the back end cannot
compile is a diagnostic (`bytecode: <why>`) and no file; the bundle is good either way. A binary
without the back end ignores the field, and the client tells by the answer. The file itself: [crates/chisel-tsundere](../crates/chisel-tsundere/README.md).

## The answer

| field | what it is |
|---|---|
| `code` | The bundle. `""` when the build fails, and in scan mode. |
| `map` | The source map, with `sourcemap`. |
| `diagnostics` | What is no error, as text: `path:line:col: message` each. |
| `warnings` | `diagnostics`, structured. Absent when empty. |
| `error` | The failure, as text: one message a line. |
| `errors` | `error`, structured. Absent when empty. |
| `modules` | The modules the bundle is made of. [Below](#modules). |
| `host` | What the bundle uses of each host bridge: [host-imports.md](host-imports.md). |
| `scan` | In scan mode, each module's imports. |
| `bytecode` | The bytecode file, base64, with `bytecode`. |

### Errors and diagnostics

```json
{ "code": "", "diagnostics": [], "error": "/main.ts:2:19: cannot find module \"./x\": …",
  "errors": [{ "path": "/main.ts", "line": 2, "col": 19, "message": "cannot find module \"./x\": …" }] }
```

A build fails on:

- a syntax error, `syntax error: <SWC's message>` (in a `.json` file, `syntax error: not JSON: …`);
- an import that does not resolve, at its specifier;
- a name a module does not export (`/m.ts has no export "x"`, at the import), or re-exports that
  lead back to themselves;
- an asset not found;
- the declared number types' check ([how-it-works.md](how-it-works.md));
- code made from text, `eval` or `new Function` ([how-it-works.md](how-it-works.md));
- a top-level `await` outside the entry module.

A build reports every error of its kind it finds, not the first: every module that does not parse,
every import that does not resolve (the walk goes on to every module it can reach), every name not
exported. They come in the order the module graph finds the modules (depth first from the entry,
each module's imports in the order it writes them, then the inject entries), and by place within a
module. At most 50, then a last line, `and <n> more errors`.

A place is the module's key in `files`, and a line and a column of the module as written, both from
1, the column in characters (a tab is one). A message of the build as a whole has no place.

`diagnostics` are findings that do not fail the build: a `comptime` value too large for its call,
an evaluator that could not run, a read of a host bridge's global that no import stands for.

`errors` and `warnings` are `error` and `diagnostics` structured, `{ path?, line?, col?, message,
kind? }` each (`chisel_core::Problem`). `kind` says what the message is, for a client that acts on
one kind without reading the text (`ProblemKind`): `"syntax"` for a syntax error,
`"host-unknown-member"` for a read of a member the host table does not name
([host-imports.md](host-imports.md)). It is absent for a message of no kind.

### `modules`

The modules a successful bundle is made of, `{ path, json? }` each (`chisel_core::BundledModule`),
in the order of their code in it: the entry, the inject entries and every module they import, each
once, by its key (`json: true` for a JSON module). A module whose code the tree-shaking dropped whole
is listed: its text was read, and a change to it may change the bundle. A module only types are
imported from is not, since it is never parsed. This is what a client watches for changes, or
counts, without hooking into the back end's tree. Absent when the build fails (the client's loader
knows what it asked for) and in scan mode.

The environment variables that report what a pass did: [debugging.md](debugging.md).
