# chisel

[![npm version](https://img.shields.io/npm/v/%40letary%2Fchisel)](https://www.npmjs.com/package/@letary/chisel)

A small, purpose-built bundler in **Rust** (built on [SWC](https://swc.rs)) for TypeScript projects
that deliver an "SDK" of classes as injected globals (the esbuild `inject:` pattern). It does two
things general bundlers (esbuild, Rollup, Rolldown) structurally can't:

- **Method-granular tree-shaking** — drop *unused class methods* (static and instance), not just
  unused modules. To a general bundler a class is a single binding: use one static factory and you
  keep every method. chisel discovers classes/members structurally from the AST and drops the long
  tail of unused methods (and everything only they pulled in).
- **Inlining and scalar replacement for struct classes** — a method of a class that implements the
  SDK's `Struct` marker is replaced by its body at a call on a known instance, and an object of such
  a class that does not escape is replaced by its fields as locals, so `a.add(b).scale(s).dot(c)` is
  arithmetic on numbers and allocates nothing. No method is known by name: the rule reads the classes'
  source. A single-scalar value type is fused by role: a `date()` chain like
  `date(x).add(1,'day').format(p)` lowers to `formatImpl(toMs(x) + 86400000, p)`.

Plus the usual: scope-hoisting linker, an import-free `inject` mechanism, the real SWC minifier
(compress + mangle), source maps, ESM/IIFE output. Status: **working prototype**, see [PLAN.md](./PLAN.md).

## Results

Against a representative TypeScript 3D/2D engine SDK (classes delivered as injected globals), minified
bytes vs esbuild for typical entry points:

| entry | esbuild | chisel | delta |
|---|--:|--:|--:|
| `Mat4.perspective(...)` | 15.4 KB | **0.7 KB** | **−96%** |
| `new Vec3().add(...)` | 5.3 KB | **0.4 KB** | **−93%** |
| `Quat.fromEuler(...)` | 9.7 KB | **1.2 KB** | **−88%** |
| `Mesh.box({size:1})` | 35.0 KB | **11.7 KB** | **−67%** |
| `Sprite` (tiny 2D) | 12.8 KB | **4.6 KB** | **−64%** |

The wins come from dropping the unused instance methods (`reflect`, `slerp`, `rotateX/Y/Z`, the unused
half of a `Node`/`Mesh`, …) that esbuild must keep. The key insight that makes this safe even with
dynamic-looking code: a dynamic `store[key]` *read* (e.g. a uniform `Proxy`) can't dispatch a method,
so it doesn't force keep-all — only a dynamic `obj[key](...)` *call* does, and a numeric index `v[0]`
is array access, not dispatch.

### Struct classes: inlining and scalar replacement (opt-in: `"fuse": true`)

A class is a **struct class** when it implements the SDK's `Struct` marker (the vocabulary's
`types.struct`, resolved through the modules as `structs.rs` resolves it for the engine): its
prototype's methods are not replaced at run time and nothing extends it, so a call on a known
instance can only reach the class's own method. chisel then changes the program into another
ordinary program, the same expressions in the same order (`inline.rs`):

- **Inlining.** `recv.m(args)` on a known instance (`new C(...)`, `this` in `C`'s methods, a binding,
  a result, a field or an array's elements declared exactly `C`, a local a fixpoint proves holds
  one, the result of a method or a function that builds one) becomes the method's body: a straight
  line; branches and early returns (`if`, a `switch` whose cases return), made one expression of
  `?:` and `,` from the first statement that holds a `return` (an `if` that returns on one side
  takes the code after it on the other, so nothing is written twice; a `switch` is a chain of `===`
  tests in its cases' order); or loops and other statements before the first `return`, where the
  call starts its statement. No closure, `arguments`, `super`, private name, `delete`, `var`, label,
  `yield` or `await`, and no recursion. A test the arguments decide (their kinds, literals
  compared) takes its branch only: `Quat.fromEuler(x, y, z)` is its default order's case. The
  receiver and each argument are evaluated once, in order, receiver first: one that is not inert
  (a literal, `this`, a binding nothing can change meanwhile) goes into a temp, a `const` before the
  statement where everything the statement evaluates before it is inert, else a `let` assigned in a
  comma expression at the call's place (a loop's test, a branch of `?:`); a parameter read once, as
  the first thing its body evaluates, takes its argument in place. Defaults run after every
  argument, as in JS. A receiver that may be null throws where the call looked the method up: the
  body's first effect is a read of its field, or the inlined code reads the method's name off it
  first. Getters, static members and top-level functions whose binding never changes (where they
  concern a struct: `fromArray`, an author's `dir(a, b)`) follow the same rules; setters do not.
- **The `*Like` helpers** are recognised by form, `(p) => p.F ?? p[N]`: on a known instance with a
  field `F` a call folds to `p.F`, on an array literal to `p[N]`, on anything else (a tuple held in a
  variable, a `Float32Array`) it stays the call, which computes what it did.
- **Scalar replacement.** A `const` / `let` initialised with `new C(...)` (or a `?:` of two, an array
  literal, a sealed tuple's `.slice()`) whose constructor is modelled at that site (run on what is
  known of its arguments; an `if` they do not decide is two paths where its values are small, the
  fields then `let`s assigned on each, as for a `?:` whose sides build the object unlike each
  other) and whose object does not escape is never built: its fields are locals, a write (an
  element's by a constant index too) a local's assignment, `v = new C(...)` assignments of the
  locals, under any control flow, in a switch case's statements too. Another name of it (`const e =
  d`) is the same object. An escape (passed to a call not inlined, returned, thrown, stored,
  captured by a closure, any member that is no field) later in the block builds the object once,
  there, from the locals, and it is the object from then on. An object read once for a field
  (`m.transformDirection(d).y`) is that field's value, and an array so read once by index its
  element: `p.mul(m).m[8]` is four products. A module-level `const` array literal only ever read
  or written by a constant index, measured or copied is *sealed*: `IDENTITY.slice()` is its
  sixteen constants, so `new Mat4()` builds nothing and `a.mul(b).mul(c)` one array, the result's.
- **Size.** A site is as big as what it adds once expanded (a trial pass inlines everything and
  counts). At most 40 nodes it is inlined everywhere (`Vec3.add` is 21, `cross` 40); up to 120
  only where an object dissolves thanks to it; beyond (`Mat4.mul`: 354) only where two do, at the
  start of its statement, at no more than two such sites per method (the links of one chain count
  once). On a real game (drift) the code grows 2.4 % in brotli over no inlining, its bytecode
  2.6 % (2.5 % in brotli).

The result is **bit-identical** on every engine: it is the same expressions substituted, never
reassociated (`tests/inline.rs` runs each program with the pass and without, readable and minified,
on node, among them randomized values through every inlined method of the SDK's math and through
the branches, loops, aliases and Mat4 chains). The locals that hold a dissolved object's fields
are typed by the tsundere engine's own inference, and the bindings that stay objects keep their
predictions. An inlined body keeps its spans: a position in it (the bytecode's debug section, the
text's source map) is the method's line, in the caller's frame. TypeScript's declarations are
trusted as the engine's predictions trust them: a declared `Vec3` is taken to hold one, an
`f64[]`'s elements to be numbers (or undefined past its end). On the vector benchmarks (1,000
bodies pulled toward a point, chains of `cross` / `add` / `normalize`) it makes 2.4–4.2x faster
code on QuickJS and node without its JIT, and the chains allocate nothing; so do rotations built
with `fromAxisAngle` / `normalize` and matrix chains (`CHISEL_INLINE_LOG` reports what it did,
`CHISEL_INLINE_SITES` each call kept and object left, with its code).

Inlining runs before DCE, so a method no call reaches any more is dropped from the bundle.

### Date chain fusion

The **`date()` chains** are fused by role — the single-scalar (epoch-ms) value type. Roots are the
`date(...)` factory (or a typed local); linear-unit `add`/`subtract` (ms…week) become scalar ms math;
scalar terminals (`diff`/`valueOf`/`unix`/`isBefore`/…) allocate nothing; and the materializing
terminals `format`/`timeAgo` lower to the SDK's module-private `formatImpl`/`timeAgoImpl(ms, …)`. An
escaping linear chain rebuilds exactly one wrapper (`new DateValue(ms)`); calendar units (`month`/
`year`) and local-tz `startOf`/`endOf` aren't closed-form, so those chains are left as real calls.

### Curve chain fusion + validation (particle config)

A third chain shape rides the same machinery, but for *data* rather than math: the LeCodes SDK's
`curve()` / `colorCurve()` builders, whose entire state is the flat `Float32Array` the native particle
bridge expects. A literal chain is fully known at compile time, so `curve(0.3).fade(0.15)` becomes
`{ _data: new Float32Array([0,0.3,0.3,4,0,0,0,0.15,1,1,0.85,1,1,1,0,0]) }` — the same duck type the
runtime builder presents through its `_data` getter — with color literals parsed to floats at build
time (the strings never ship). Colors go through the `anycanvas-css-color` crate, the Rust twin of the
CSS parser the LeCodes runtime and SDK use (one golden corpus holds the three bit-equal), so `'red'`,
`'rgb(0 0 0 / 50%)'` and `'hsl(210 50% 40%)'` fold to exactly the float32s the builder would compute.

Because a builder is **mutable** (`.to()` returns `this`), a chain is only rewritten where its value
is *immediately consumed*: a call argument, an object-literal property, the right side of a member
assignment, plus the pass-throughs that forward a value to the same consumer (`??`, `?:`, parens). A
chain bound to a variable is left as real calls, since `const c = curve(1)` … `c.to(0)` must keep
working — and a chain that can't be lowered (non-literal stop `t`, computed color, unknown method) is
left *whole*, never half-lowered into `{_data}.via(x, 2)`.

The payoff is less about bytes than about **validation**: the same pass checks what the engine would
otherwise only warn about on-device — stop `t` out of order or outside `0..1`, more than 8 stops,
`.from()` after another stop, an unparsable color literal — and reports `path:line:col: message`
through `Output.diagnostics`, leaving the chain alone so runtime behavior is unchanged. Validation
runs regardless of `fuse`; only the rewrite is opt-in. `node scripts/curve-exact.mjs` bundles a
53-case corpus twice (fusion on and off), runs both, and compares every float of every buffer the two
produce.

## Use

chisel ships as a binary on npm, not on crates.io: `@letary/chisel` resolves your platform's
prebuilt binary through optional `@letary/chisel-<platform>` packages (macOS/Linux/Windows,
x64/arm64). The released binary is the one with the bytecode back end
([`crates/chisel-tsundere`](crates/chisel-tsundere/README.md)). Or build from source:

```sh
npm i @letary/chisel        # then: require("@letary/chisel").binaryPath()
# — or build from source —
cargo build --release
# JSON over stdio:
echo '{"files":{"/main.ts":"..."},"entry":"/main.ts","inject":["/inject.ts"],"minify":true}' \
  | ./target/release/chisel
```

Input: `{ files: {path→source}, entry, inject: [paths], format: "esm"|"iife", minify, fuse, define,
assets, sourcemap, keep, reactive_ui, flatten_ui, vocab }`. Output: `{ code, map?, diagnostics, error? }`.

- `inject` — every export of these entries becomes an ambient global (esbuild `inject:` semantics).
- `define` — compile-time global substitutions (numeric, e.g. `DEG2RAD` → `0.0174…`).
- `assets` — `path → URL` map for `asset('./x')` / `import x from './x.png'`.
- `sourcemap` — emit a v3 map in `Output.map` (`sources` are the original module paths).
- `keep` — instance-method names the **host calls by name** (no in-bundle caller, so DCE can't see
  them). Kept on any *reached* class that defines them. An entry ending in `*` is a prefix, so
  `["_*"]` keeps every underscore-prefixed method. Not needed for accessors written through a
  config object (`Object.assign(inst, { friction })`): an object-literal key that matches an
  instance setter keeps that accessor pair on its own.
- `reactive_ui` — SDK signals desugaring: memoize `.map` inside children bindings (`__uiMap`) and
  auto-wrap signal-reading text/style expressions in arrows — every part of a `UIText` call
  (``UIText("Total: ", `${t.value} ₽`)`` → `UIText("Total: ", () => …)`, a reactive run), and a
  signal-reading template child of a container becomes a reactive text
  (``UIColumn(`${n.value} items`)`` → `UIColumn(UIText(() => …))`). Keys on free references to the
  injected globals, so SDK-internal code is inert. Off by default.
- `flatten_ui` — two rewrites over UI factory calls. (1) Splice literal array arguments into
  variadic arguments (`UIColumn([a, b])` → `UIColumn(a, b)`; the SDK runtime flattens array args
  one level anyway — drops an array allocation per call site). Guards: spreads, holes, nested
  array literals, function elements, and a leading object literal (the legacy style position) are
  left alone. (2) Raw-lower calls whose arguments are all *provably* plain children — known
  factory calls (incl. `.style()`/`.onClick()` builder chains), `const`s initialized from them
  (fixpoint), falsy literals, string / template literals (`UIButton("Pay")` →
  `__UIButton(["Pay"])`: the raw builder's children path makes the string an anonymous text, as
  the dispatch does), `&&`/`?:` over those — to the SDK's dispatch-free builders:
  `UIColumn(a, b)` → `__UIColumn([a, b])`, skipping the runtime style-probe + per-arg array scan
  entirely (and letting the unused dispatch machinery tree-shake away). The reactive form lowers
  too — a lone literal closure `UIColumn(() => […])` becomes `__UIColumn(() => […])` (the Element
  constructor branches on `typeof`), composing with `reactive_ui`'s `__uiMap` memoization on the
  same call. Anything unproven falls back to the normal call. Requires an SDK with variadic
  factory dispatch + `__UI*` raw builders. Off by default.
- `vocab` — the SDK's **vocabulary manifest**: every SDK name the passes key on. The passes are
  algorithms over SDK-shaped code; the names they look for (the UI factories and their raw
  builders, the builder methods that keep a chain a node, the signal factories and `.value`, the
  date / curve names and the methods each fusion lowers, the component-write helpers and hook, the
  asset macro, the number types and the struct marker) belong to the SDK, which declares them in one
  object and passes it here.
  With `vocab`, its entries **replace** the built-in ones (a list is never merged); without, the
  built-in defaults apply (the schema-1 manifest, the fallback for an older SDK). Shape and docs:
  [`crates/chisel-core/src/vocab.rs`](crates/chisel-core/src/vocab.rs); the LeCodes SDK's manifest
  (`sdk/src/chisel.ts`) is copied to [`fixtures/vocab.json`](fixtures/vocab.json), which the pass
  tests run on. Groups: `ui`, `signals`, `fusion` (`date`, `curve`; schema 1: `vec3`), `compWrite`, `assets`,
  `types` (schema 2: the declared number types and their gates, below, and the struct marker).
  Role maps (`fusion.date.methods`, `fusion.curve.stops`, `…range`) name the SDK method each
  lowering mirrors — the lowering itself stays in chisel. The math types have none: they are struct
  classes, whose methods chisel reads from their source, so schema 2 needs no `fusion.vec3`. A
  manifest that names one (schema 1's role map of the old Vec3 fusion, or a schema-2 manifest
  written before the group was dropped) has its `class` taken as a struct class by the inliner, so
  an SDK published before the marker keeps its chains fused; its other fields are read and ignored.
  `schema` is the manifest's contract version: a **newer** schema than this chisel implements is a
  hard error (upgrade chisel); a group, field or role a manifest omits takes its default (how an
  older schema stays readable — a role is switched off by mapping it to `""`, not by omitting it);
  an unknown field is an error. So an SDK rename is a manifest edit, and a chisel release is needed
  only when a pass's algorithm changes or the schema grows. Not vocabulary (stays in chisel): JS
  builtins, chisel's own `__chisel_*` names, the helpers' calling conventions, and the values a
  mirrored method body interprets (curve modes, date units, default arguments, native limits).
- `scan: true` — no bundling: parse every JS/TS module in `files` (`.d.ts` skipped) and return
  `Output.scan = { path: { imports: [resolved paths], hasExports } }` — the dependency facts entry
  detection needs before an entry is known. `entry` is not required in this mode; per-file parse
  failures land in that file's `error` field instead of failing the scan.

- `diagnostics` — non-fatal build-time findings, `path:line:col: message` (today: particle curve
  chains the engine would reject; reported whether or not `fuse` is set).
- `CHISEL_INLINE_LOG` (environment, `1` for stderr, else a file to append to): what the inliner did
  to the code that ships — the call sites inlined by method, the calls kept and why, the objects
  dissolved and the ones that stayed with why, and where the `new` of struct classes left stand.
- `CHISEL_INLINE_SITES` (environment, a file to append to): each call the inliner kept (and each
  site past 40 nodes it inlined, with what it expands to and the objects it removes) and each object
  that stayed, with its code — dead code included.
- `CHISEL_INLINE_OFF` (environment, a comma-separated list of `branch`, `stmts`, `fn`, `alias`,
  `ctor-branch`, `retry`, `big`): turns a form of the inliner off, to measure what it costs and
  gains.

Helpers: `node scripts/run.mjs <file|dir>` runs a quick bundle; `node scripts/robustness.mjs` runs a
broad JS/TS syntax corpus through the binary and checks each survives;
`node scripts/curve-exact.mjs` checks curve fusion against the real builders, buffer for buffer.

## How it works

```
parse (SWC, owned AST) → module graph (resolve + TS-strip) → Phase A: unify identities
  → [struct inlining + scalar replacement, date / curve fusion] → Phase B: member-aware reachability
  DCE → Phase C: concat in dep order
  → Phase D: hygiene → [minify: SWC compress + top-level mangle] → emit (+ source map)
```

- **Component writes on SDK-owned vectors** (`comp_write.rs`): `hero.controller.velocity.y = 7` is,
  as written, a write to the throwaway copy the `velocity` getter returns. The pass rewrites the exact
  `<owner>.<prop>.<x|y|z|w> = v` shape (also `+= -= *= /=`, statement `++`/`--`) into
  `__compWrite(owner, "velocity", "y", 7)` / `__compOp(owner, …, op, v)` — SDK helpers that ask the
  owner's `_writeComp(prop, axis, v)` to apply the write (no getter, no allocation) and fall back to
  the plain write on anything without the hook, so a user record behaves as spelled. Which names
  qualify is compile-time data on the owner class — `static _comps = ["velocity"]`, read and then
  stripped from the bundle (a hook without the list is a diagnostic); only the direct spelling is
  covered (a stored copy stays a copy); off when the SDK does not export the helpers; rewritten
  getters stay live.
- **Identity unification** rewrites each `import`-local and injected global to its origin binding's
  `(name, SyntaxContext)`, so all references to a logical binding share one identity.
- **Member-aware reachability** splits each class into a *core* unit, one unit per *static method*, and
  one per *instance method*. Statics are pulled by `Class.name`; instance methods by name presence
  (`.name(...)` anywhere reachable; a dynamic `obj[expr]` call keeps all — a numeric index `v[0]` does
  not). Destructuring keys count as reads (`const { velocity } = body` keeps the getter), and an
  object-literal key that matches an instance *setter* counts as a write (`Object.assign(inst,
  { friction: 0.02 })` keeps the `friction` accessor pair — a computed key `{ [k]: v }` does not).
  The same pass shakes user modules: unused pure decls / exports are dropped and user classes are
  method-DCE'd, while side-effecting top-level statements and `import './setup'` side-effect imports are
  kept; injected SDK modules are pulled purely on demand. One exception keeps the `sideEffects: false`
  contract honest: an SDK top-level statement that *mutates a binding that module declares*
  (`X.y = …`, `X.a.b = …`, `Object.defineProperty(X, …)`) counts as part of `X`'s declaration — kept
  iff `X` is reached, dropped with it otherwise, and its references are held back until then. Without
  that, the common "callable factory + ambient statics" shape loses its statics silently, and only in
  bundled builds. A statement that merely *passes* the binding somewhere (`register(X)`) is still an
  ordinary side effect, and still dropped.
- **No code from text** (`text_code.rs`): a call of the global `eval`, `new Function(…)` or
  `Function(…)` in what ships is an error of the build, with every place. A host on the tsundere
  engine runs code compiled ahead and has no compiler at run time, so such a call would work on one
  host and throw on another. Checked after tree-shaking: a call nothing reaches is no error.
- **Minify** runs the real SWC minifier (compress + top-level mangle). The fully-linked bundle is one
  closed scope with no exports, so every top-level binding is private and renameable; free identifiers
  are exactly the host globals, which the resolver marks `unresolved` so they pass through by name.
  Bit-exact with inlining and fusion (no float reassociation). A class keeps its name (`keep_classnames`):
  `Class.name` is the written one on every engine.
- **A back end gets the tree** (`Hooks::tree`, `Tree`): the module the printer prints, after the
  minifier, with the source map its spans belong to and the functions' real names (`real_names.rs`:
  `Player.update`, collected from the modules as written and keyed by where each function's node
  starts, which the minifier keeps). The tsundere back end (`crates/chisel-tsundere`) compiles it to
  a bytecode file whose stacks name the modules' files, lines and real names.
- **Declared number types** (`types.rs`): `f64` / `i32` (the SDK's global aliases of `number`,
  the vocabulary's `types`) on a variable, a parameter or a function's result are collected from
  each module before its types are stripped, by where the node starts, as real names are, and go
  to the back end with the tree (`Tree::types`), never into the text; so do the SDK's gate
  functions `f64(x)` / `i32(x)` (`+x`, `x | 0`), found through the inject entries. The engine
  compiles typed code where the minified tree bears a type out and drops the type where it does
  not, never an error. For a bundle with such types the back end's tree is a second minification
  in which the calls of the gates and of the typed functions stay calls (the minifier would inline
  a gate as `+x` and a function called once into its caller, and the types with them); the text is
  the first, the minifier's own, the same text as without the types. With the back end built in,
  the modules that declare types (or import a function that does) are checked as parsed, before
  linking, by the engine's rules (`Hooks::check`): an error fails the build at its place in the
  module.
- **No manifest needed** for DCE — classes and members are discovered structurally from the AST, so
  nothing can drift out of sync.

## Tests

`cargo test` covers strip/codegen, the linker, static & instance method DCE, the struct inliner and
scalar replacement (`tests/inline.rs`: run on node with the pass and without, on a copy of the SDK's
math in `fixtures/math-sdk/`), date and curve fusion (payloads + diagnostics), user-code
tree-shaking, `define`/default-export handling, and source maps. `node scripts/robustness.mjs` runs a broad syntax corpus (destructuring, private fields,
generators, enums, namespaces, …) through the binary, readable and minified, and executes each;
`node scripts/curve-exact.mjs` proves fused curve payloads are bit-identical to the builders'.
