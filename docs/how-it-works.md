# How it works

How modules become one script, what the tree-shaking keeps, and what comes out.

## The passes

In the order they run:

1. Parse each module, resolve its imports, strip its types (`graph.rs`); the UI rewrites run here
   ([ui.md](ui.md)).
2. Unify identities (`link.rs`, Phase A).
3. Fold the host imports' presence tests ([host-imports.md](host-imports.md)).
4. Write out the getters read on `this`, with `fuse` ([fuse.md](fuse.md)).
5. Aspects ([aspects.md](aspects.md)).
6. Owned values ([owned-values.md](owned-values.md)).
7. Compile-time evaluation ([comptime.md](comptime.md)).
8. Inline the typed classes and fuse the `date()` chains, with `fuse` ([fuse.md](fuse.md)).
9. Tree-shaking by member (`link.rs`, Phase B), then the check for code from text.
10. Concatenate the modules, make the names unique, minify, print (`link.rs`, `emit.rs`).
11. With the back end, compile the printed tree to bytecode
    ([crates/chisel-tsundere](../crates/chisel-tsundere/README.md)).

## Identity unification

Each import's local name and each injected global is rewritten to the binding it comes from, its
`(name, SyntaxContext)`. So every reference to one binding has one identity, whichever module makes
it and under whatever name (`link.rs`, Phase A).

## Namespaces

```ts
import * as math from "./math"
math.clamp(x, 0, 1)        // the binding clamp, as a named import would be
Object.keys(math)          // the module's namespace object
```

`ns.name` and `ns["name"]` (`ns.sub.name` through nested namespaces) are the binding the name
resolves to, like a named import, so the tree-shaking, the inliner and `comptime` see through them
and an export no name reads is dropped. This holds for `import * as ns`, `export * as ns from`, an
import of either and an inject entry's.

Any other use of `ns` (a value passed on or stored, a computed member, `Object.keys(ns)`, a write)
is the module's namespace object. There is one for the bundle, emitted before every module, since a
cycle may use it before its module has run. It is a frozen object with a null prototype and a getter
for each export, so its bindings are live and a read before the module has run throws, as in ES. Its
keys are sorted by their UTF-16 code units, `Symbol.toStringTag` is `"Module"` (not enumerable), and
every export of the module and of its `export *` sources (their `default` not) is kept.
`export * from` passes on every name but `default`.

What differs from ES:

- `ns.f()` calls `f` with `this` undefined, not the namespace, as esbuild and Rollup do.
- The object's properties are accessors, where ES has writable data properties whose writes fail:
  `Object.getOwnPropertyDescriptor(ns, "x")` shows a `get`, and `Object.isFrozen(ns)` is true. In
  both a write throws in strict code and is ignored in a sloppy script.
- Two `export *` sources of one name are no ambiguity: the first one wins.
- A type written through a namespace (`ns.Vec3` as a type) is not followed for the typed classes and
  the hints.

## Top-level `await`

The bundle is one script, so the entry's code (what ships of it) is the body of an async function
the bundle calls, `(async () => { … })();`, after every other module's code. That is what ES does
with a module nothing imports: it runs last, and to its first `await` at once. The entry's
declarations are the function's (a `var` of the entry is no global of the script); chisel's own
helpers stay at the top level. A rejection the code does not catch is the promise's, unhandled (in
ES the module's evaluation fails; a host reports both).

A top-level `await` in any other module is an error at its place, since its importers would have to
wait for it, which one script cannot do. So is a module that imports the entry that awaits: in such
a cycle the entry's bindings belong to the function.

## Module order

The order is not ES's. A module's code comes after the code of the modules whose bindings it reads;
modules that read nothing of each other come in an order of chisel's own. So:

- a module imported only for its side effects (`import "./setup"`) can run after its importer;
- in a cycle, the module ES runs first may run second. A read of a binding before its module has run
  then gives its value where ES throws, or the other way round.

A program that needs an order says so with a reference: `import { ready } from "./setup"`, read at
the top level.

## Tree-shaking by member

```ts
Mat4.perspective(fov, aspect, near, far)   // keeps perspective, not Mat4's other statics
v.add(w)                                   // keeps add on every class the bundle reaches
```

Each class is split into units: its *core* (the constructor, the fields, the superclass), one unit
per static method and one per instance method. A static method is kept by `Class.name`. An instance method is
kept by its name's presence: `.name(...)` anywhere in reachable code. A dynamic call `obj[expr](...)`
keeps every method, since it may dispatch to any; a dynamic *read* `store[key]` does not, and a
numeric index `v[0]` is array access. Classes and members are found from the code itself, so there
is no manifest to drift out of date.

Some uses count without a call:

- a destructuring key is a read: `const { velocity } = body` keeps the getter;
- an object-literal key that matches an instance setter is a write: `Object.assign(inst,
  { friction: 0.02 })` keeps the `friction` accessor pair (a computed key `{ [k]: v }` does not).

An **object facade**, `const X = { … }` with one declarator and properties of literal names and
pure values (methods, accessors, literals, identifiers, arrows, nested pure objects), is split the
same way: one unit per property, kept by `X.name` and by name presence, so `device.language` alone
carries no `motion`. Any other use of `X` (a bare value, a computed or unknown member, `new X`)
keeps it whole. The SDK's name tables are such facades ([contract.md](contract.md#names)).

User modules and the SDK are shaken alike, with one difference: side effects.

- In user code an unused pure declaration or export is dropped and classes lose their unused
  methods, but a top-level statement with a side effect is kept, and so is `import "./setup"`.
- The injected SDK modules are pulled only by demand (`sideEffects: false`). An SDK top-level
  statement is dropped, unless it *changes a binding its module declares* (`X.y = …`,
  `X.a.b = …`, `Object.defineProperty(X, …)`): such a statement is part of `X`'s declaration, kept
  if and only if `X` is, and its references are held back until then. Without that rule the common
  "callable factory plus statics" shape would lose its statics silently, and only in bundled builds.
  A statement that merely *passes* the binding somewhere (`register(X)`) is an ordinary side effect,
  and still dropped.

## No code from text

A call of the global `eval`, `new Function(…)` or `Function(…)` in what ships is an error of the
build, with every place (`text_code.rs`). A host on the tsundere engine runs code compiled ahead and
has no compiler at run time, so such a call would work on one host and throw on another. The check
runs after the tree-shaking: a call nothing reaches is no error.

## Minification

`minify` runs the real SWC minifier: compress, and mangle the top level. The linked bundle is one
closed scope with no exports, so every top-level binding is private and may be renamed; the free
identifiers are exactly the host's globals, which keep their names. The result is bit-exact with the
inlining and the fusion (no floating-point reassociation). A class keeps its name
(`keep_classnames`): `Class.name` is the written one on every engine.

## The back end's tree

A back end gets the module the printer prints (`Hooks::tree`, `Tree`), after the minifier, with the
source map its spans belong to and the functions' real names (`real_names.rs`: `Player.update`,
collected from the modules as written and keyed by where each function's node starts, which the
minifier keeps). The tsundere back end ([crates/chisel-tsundere](../crates/chisel-tsundere/README.md))
compiles it to a bytecode file whose stacks name the modules' files, lines and real names.

## Declared number types

```ts
function lerp(a: f64, b: f64, t: f64): f64 { return a + (b - a) * t }
const n = i32(count)       // the gate: count | 0
```

`f64` and `i32` are the SDK's global aliases of `number` (the vocabulary's `types`). On a variable,
a parameter or a function's result they are collected from each module before its types are
stripped, keyed by where the node starts, and go to the back end with the tree (`Tree::types`),
never into the text (`types.rs`). So do the SDK's gate functions, `f64(x)` and `i32(x)` (`+x` and
`x | 0`), found through the inject entries. The engine compiles typed code where the minified tree
bears a type out, and drops the type where it does not: never an error.

For a bundle with such types the back end's tree is a second minification, in which the calls of the
gates and of the typed functions stay calls: the minifier would inline a gate as `+x` and a function
called once into its caller, and the types with them. The text is the first, the minifier's own,
the same text as without the types.

With the back end built in, the modules that declare types (or import a function that does) are
checked as parsed, before linking, by the engine's rules (`Hooks::check`): an error fails the build
at its place in the module.
