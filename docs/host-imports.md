# Host imports

```ts
import { setPosition, getLayer } from "host:gl"
setPosition(id, x, y, z)
if (getLayer) getLayer(id)          // a member a host may lack: tested
```

A host's native functions are reached as named imports of a module that is no file, modelled on
WebAssembly's imports (`host.rs`). The request's `host` describes them; without it a `host:` import
is an error and the globals are the code as written. A `host:` specifier is chisel's either way:
never resolved, never a file.

## The table

The request's `host` describes the bridges; chisel never reads a `.d.ts`:

```json
"host": {
  "compat": true,
  "bridges": {
    "gl": { "global": "_creator", "min": 3, "members": {
      "setPosition":  { "params": ["u32", "f32", "f32", "f32"], "result": "void" },
      "getLayer":     { "since": 2, "params": ["u32"], "result": "u32" },
      "getPosition":  { "since": 4, "params": ["u32", "Float32Array"], "result": "void" },
      "motionSample": { "optional": true, "result": "Float32Array?" },
      "createEngine": {},
      "builtinMaterial": { "params": ["string"], "result": "any?", "args": true },
      "backend":      { "property": true }
    } },
    "nav": { "global": "_creatorNav", "members": { "load": { "params": ["u32"], "result": "u32" } } }
  }
}
```

A **bridge**:

| field | what |
|---|---|
| `global` | The object a JS host installs for it. |
| `min` | The lowest level of the bridge that a host the build targets has. Default 0: nothing is known, and the bridge itself may be absent. |
| `members` | Its members, by name. |

A **member** (`{}` is enough):

| field | what |
|---|---|
| `since` | The level it came in, default 1. The bridge's level is its members' highest. |
| `optional` | A host may lack it, whatever its level. |
| `property` | A data property, read on the global on every access (`_creator.backend`, which a host may change in place). Never an import: `import { backend }` is an error. |
| `params`, `result` | Its signature; absent for an untyped member. |
| `args` | Its calls' constant arguments are reported ([below](#constant-arguments)). Not for a property. |

The types are `i8` `u8` `i16` `u16` `i32` `u32` `i64` `u64` `f32` `f64` `bool` `string`, the typed
arrays and `ArrayBuffer` by their JS names, `function` (a callback), `any` (an object, a host object,
a union: a JS value as it is), `rest` (`...args`, the last parameter only) and `void` (a result).
`?` after one is a value that may be missing: a parameter left out, a result `null` / `undefined`.
chisel checks the names and passes them on: the JS lowering does not use them, and the tsundere back
end hands them to the engine ([below](#in-the-bytecode-file)).

A member is **present** when `since` ≤ the bridge's `min` and it is not `optional`: every host the
build targets has it. Any other member may be absent, and the program tests it.

The table is checked first. A global or a member that is no identifier, two bridges of one global,
`since: 0`, or a property with a signature or `args` fail the request.

## In the module graph

Only named imports are allowed: `import { m }`, `import { m as n }`, `export { m } from "host:gl"`.
A default or namespace import of a bridge, `export * from` it, an unknown bridge or member, a
property, and a host import in a request with no table are errors at their places. The resolver is
never asked about them, nor is the scan.

Each bridge a module names is a module of the graph with no file (`host:gl`, not in the answer's
`modules`), with a binding per member the modules name. So the imports of every module are one
binding each, one declaration per bridge and member for the whole bundle, renamed, re-exported,
tree-shaken (an import nothing reaches is dropped) and minified like any binding.

## Two outputs

What ships of them becomes the bundle's import declarations, at its top:
`import { setPosition as a } from "host:gl"`.

- **The back end's tree** (`Hooks::tree`) has them as written, with `Tree::host`: each import's
  bridge, member and level, the bridge's minimum, whether it may be missing, and its signature. That
  is what a back end that links the imports itself needs, such as the tsundere engine's import table.
- **The text** has their JS lowering.

### The JS lowering

```js
const $0=typeof _creator>"u"?void 0:_creator,a=$0?.setPosition,b=$0?.getLayer; …a(1,2,3,4)
```

Every import is read once, before any module's code runs, into a bundle-level `const`, from the
bridge's global where the host defines it. A call is a call of a local, with no lookup of the global
or of the member; the minifier cannot fold such a read back into a hot loop, since the declarations
it sees are imports.

- A bridge whose global the host does not define at all (a host built without that engine:
  `typeof _creatorNav === "undefined"`) leaves its imports `undefined`. The bundle loads, a test of
  one is false, and a call fails where it is made: `TypeError: a is not a function`, with the
  minified name where the old form named `_creatorNav.load`.
- The functions are called with `this` undefined, as an imported function is. The hosts' bridge
  functions read no `this`: the QuickJS / JSC handlers take their arguments only, and the web hosts'
  bridges are closures.
- The cost is one read per import at load: hundreds for a big 3D game, microseconds.
- A member a host adds to its global after the bundle has started is not seen. No host does that:
  the globals are installed before the bundle runs, and the web hosts' lazy engines keep their
  methods and load behind them.
- A data property is never cached.

### In the bytecode file

The tsundere engine compiles the declarations to its import table, which the file carries
(`tsundere_vm::file::imports` reads it with no engine); nothing of it reads a global. The table
lists each bridge the bundle imports from, with its `min` as the least level the program needs, and
each import, optional unless it is present, with its signature when the member gives both `params`
and `result`. More in [crates/chisel-tsundere](../crates/chisel-tsundere/README.md#host-imports).

A host gives the context it runs the file in its bridges (`ctx.bridge("gl").level(3)
.function("setPosition", …)`), and the engine links the table when it loads the file. If a bridge is
below the level, a required import is missing from the bridge, or a declared signature does not
match the host's function, the file does not run: one error lists every problem. An optional import
the host lacks is `undefined`.

So the table's types must be **the host's own**, not the TypeScript an SDK writes:

- the link takes each number type as its own class: `f32` is no `f64`, `u32` no `i32`;
- a typed array's class goes with its element type: `Uint8ClampedArray` is `Uint8Array`'s;
- `string`, `bool` and `function` are each one class;
- `any`, `ArrayBuffer` and anything else a host takes as a value are one class (a host that takes a
  buffer's bytes as `&[u8]` is declared `Uint8Array`);
- the count of parameters, each `?` and the result must be the host's too.

A member typed wrongly does not link; an untyped one links to any function of its name. What still
reads a global (a data property, a test of the whole bridge, what the compatibility mode leaves as
written) reads the one the host installs.

## Presence tests folded by level

```ts
if (setPosition) …          // setPosition is present (since 1 ≤ min 3): always true, the test goes
if (getPosition) …          // since 4 > min 3: stays a test
```

After the identities are unified (an import, a re-export and, in the compatibility mode, a member
of a global are one binding), a test of a present import is its value. The branch it rules out goes
with the `define` folding's pass, then the tree-shaking. The tests:

- `if (m)`, `m ? a : b`, `!m`;
- `m?.(x)` (a call), `m?.x`;
- `typeof m === "function"` (`!==`, `==`, either way round, and `"undefined"`);
- `m && x` (`x`), `m || x` and `m ?? x` (`m`);
- `m != null`, `m === undefined`, `m === void 0`.

A test of a member above the minimum, or `optional`, stays. Only the minimum levels decide, whatever
the output: a JS build passes low ones, a bytecode build the levels of the hosts it targets.

A test of the whole bridge, `typeof _creatorNav !== "undefined"`, stays as written: a bridge with
`min: 0` may be absent, one with a higher `min` is present, and the program says which it tests.

## The compatibility mode

With `"compat": true`, a member read by name on a bridge's global is the import of that member, as
if the module imported it: `_creator.setPosition(…)`, `_creator["setPosition"](…)`,
`_creator.findNode?.(…)`, `typeof _creator.x === "function"`, `_creator.x ? … : …`,
`const f = _creator.setPosition`, `_creator.x.bind(…)`, a call with a spread, `new _creator.X()`.
These are imported, folded by level, and in the back end's table. A name that is not the free global
(a parameter, a local or a module's own binding called `_creator`) is left alone.

What stays as written:

- **A data property** (`_creator.backend`).
- **A member the bundle writes or deletes anywhere** (`_creator.x = f`, `x++`, `delete`, a
  destructuring or `for` target): every access of that member stays a read of the global, so it sees
  the write.
- **A member the table does not name** (`_creator.fromPlugin(…)`: a plugin or a host shell can
  register one on the bridge's object at run time, which no table can list). It is an ordinary read
  of the global when it runs, as with no table, so it sees a member added after the bundle has
  started, in the text and in the back end's tree alike. Each read of it that ships is a warning at
  its place, once a place, of its own kind: `kind: "host-unknown-member"` in `warnings`
  (`ProblemKind::HostUnknownMember`), its message starting with `host: unknown member: `:

  ```text
  /main.ts:2:13: host: unknown member: "fromPlugin" of `_creator` (the bridge "gl") is not in the host's table: it is read on the global at run time, not imported
  ```

  A client that wants every member its own code reads in the table turns the ones in its files (the
  warning's `path`) into errors. Its presence tests (`_creator.fromPlugin ? … : …`,
  `typeof _creator.fromPlugin`) stay as written, never folded, and it is none of the back end's
  imports. It names its member, so the bridge's other members are imported as ever, and none of them
  is made `dynamic` ([below](#constant-arguments)). An `import { fromPlugin } from "host:gl"` of it
  stays an error. A write or a `delete` of it is a member the bundle writes (above) and warned as
  one; its reads are warned as here.
- **A test of the whole bridge**: `typeof _creatorNav`, and the global tested for its truth
  (`if (_creatorNav)`, `!!_creatorNav`, `_creatorNav && …`, `_creatorNav !== null`). It reads the
  global when it runs; the bridge's imports were read once at load, from the same object.
- **What cannot be told at build**: a computed member (`_creatorDevice[name]`), an optional chain on
  the global itself (`_creator?.x`, whose short-circuit spans the chain), and the global as a value
  (`const g = _creator`, returned, passed on, `"x" in _creator`), whose calls are no imports. Each of
  these that ships is a warning at its place (`diagnostics` / `warnings`, once a place), so the code
  can be cleaned up.

A host that serves the imports itself still installs the globals, for what stays.

## What the bundle uses

```json
"host": { "gl": { "imports": ["createScene", …], "global": true } }
```

The answer's `host` gives, for each bridge, the members the bundle imports (what ships) and whether
it also reads the global itself (a test of the whole bridge, a property, a read no import stands
for). The text names an import by its minified local, so a client that tells a bundle's engines by
the text (`_creator.createScene` in it) reads this instead.

`CHISEL_HOST_LOG` reports the compatibility mode's rewrites (calls, other reads; and the properties,
written members and members the table does not name, left), the presence tests folded and kept, the
members the modules name, the imports that ship, the warnings, the same reads of a global in every
module, shipped or not, and for the members marked `args` their counts and every place that makes
one `dynamic` ([debugging.md](debugging.md)).

## Constant arguments

```json
"host": { "gl": { "imports": ["builtinMaterial", "createScene"],
                  "args": { "builtinMaterial": { "calls": [["lit"], ["unlit"]], "dynamic": true } } } }
```

A client that decides something by the literal arguments a member is called with (which files to
fetch ahead for `local("hero.glb")`, which built-in materials for `builtinMaterial("lit")`) cannot
find the calls in the text once the member is an import. For each member marked `"args": true`, the
answer's `host` says it:

- **`calls`**: the distinct lists of arguments of the member's calls whose every argument is a
  constant. They are in order: lexicographically, a list before the longer ones it begins; `null`
  before the booleans, the numbers and the strings, these by their code points.
- **`dynamic`** (absent when false): the list may not be all.

**What is a call**: `m(…)` and `m?.(…)` of the import's binding, whatever a module calls it (a
renamed import, a re-export and the compatibility mode's rewrite are one binding); and `G.m(…)`,
`G["m"](…)`, `G?.m(…)`, `G.m?.(…)` on the bridge's global (what the compatibility mode leaves as
written, a member the bundle writes, a build without the mode).

**What is a constant**: what the bundle has as a literal at the call once the linker is done, the
earlier passes included (a `define` substituted, a branch it rules out folded, a `comptime` call
folded); nothing is evaluated for it. That is a string literal, a template literal with no
substitution, a number literal and its negation (`-2`; not `1e999`, which is no finite number),
`true` / `false`, and `null`. A name is not, even of a `const` initialized with a literal
(`const n = "lit"; m(n)` is `dynamic`, though the minifier may write `m("lit")` in the text after),
and neither is any other expression (`"a" + "b"`, `` `${x}` ``, `undefined`, `void 0`, a bigint, an
array). On the wire each is its JSON value, an integer as one (`-2`, not `-2.0`).

**What is `dynamic`**:

- a call with an argument that is no constant, or with a spread;
- any other use of the member: its value taken (`const f = m`, `g(m)`, `{ m }`), `m.call(…)`,
  `m.bind(…)`, `new m()`, a tagged template, `m || f`, `G.m` read and not called;
- the bridge's global taken as a value or read by a computed member (`const g = _creator`,
  `fn.call(_creator, …)`, `_creator[name]`, `"m" in _creator`), through which any member may be
  called: every marked member of that bridge is then reported, called or not. A member the table
  does not name, `_creator.x(…)`, is no such use: it names its member.

A test of a member's presence is no use: `typeof m`, `!m`, `void m`, `m` compared with `==` / `!=` /
`===` / `!==`, `m` as the test of an `if` or a `?:` or the left of `&&`, and `&&` / `||` / `??` /
`!` / `?:` of those inside a test. Neither is a write of `G.m`, nor a test of the whole bridge
(`typeof G`, `if (G)`). The global is known by its free name only, as the compatibility mode knows
it: a call through `globalThis._creator` is not seen.

**Where**: what ships, after the tree-shaking (a function, a method or a branch the bundle drops
takes its calls with it; a member whose calls all go is not reported), before the minifier. So it is
the bundle's, whatever the output: readable or minified, the text or the bytecode file.

A marked member that what ships neither calls nor uses is not in `args` (unless its bridge's global
is taken as a value, above). With no member marked, `args` is absent and the answer is the one
without the mark, byte for byte.
