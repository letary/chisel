# chisel

[![npm version](https://img.shields.io/npm/v/%40letary%2Fchisel)](https://www.npmjs.com/package/@letary/chisel)

A small, purpose-built bundler in **Rust** (built on [SWC](https://swc.rs)) for TypeScript projects
that deliver an "SDK" of classes as injected globals (the esbuild `inject:` pattern). It does three
things general bundlers (esbuild, Rollup, Rolldown) structurally can't:

- **Method-granular tree-shaking** — drop *unused class methods* (static and instance), not just
  unused modules. To a general bundler a class is a single binding: use one static factory and you
  keep every method. chisel discovers classes/members structurally from the AST and drops the long
  tail of unused methods (and everything only they pulled in).
- **Inlining and scalar replacement for typed classes** — a method of a class whose fields are
  declared `f64` / `i32` (or `f64[]`, or with another such class) is replaced by its body at a call on a known instance, where the whole
  program proves the method the class's own, and an object of such a class that does not escape is
  replaced by its fields as locals, so `a.add(b).scale(s).dot(c)` is
  arithmetic on numbers and allocates nothing. No method is known by name: the rule reads the classes'
  source. A single-scalar value type is fused by role: a `date()` chain like
  `date(x).add(1,'day').format(p)` lowers to `formatImpl(toMs(x) + 86400000, p)`.
- **Compile-time evaluation** — the calls an SDK or an app marks `comptime` are evaluated at build
  by the engine (with crates/chisel-tsundere) and become their values: a curve builder's chain its
  payload, a color its floats, a table its numbers, and what only they needed leaves the bundle.
- **Owned values** — a class field declared with the type of a class that says `implements Struct`
  (`pos: Vec3`, in any class) is a value its object owns: laid out as the owner's own numbers, read as a copy, written through
  the owner, the same program on every engine.
- **Getters written out** — `this.body` in a class's own code is the expression its getter
  returns, where nothing but that getter can answer the read.
- **Aspects** — an SDK's attachable classes (components a node carries, systems a scene carries)
  are known to the build as a whole: a lookup by class (`node.get(Body)`) is a read of the node's
  property, and each class gets the loop its instances are ticked with, the update method's body
  written into it.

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

### Typed classes: inlining and scalar replacement (opt-in: `"fuse": true`)

A class is a **typed class** when it declares an instance field (not optional) `f64` / `i32`,
`f64[]` / `i32[]` or with another typed class (`Ray`'s `origin: Vec3`) (`structs.rs`,
`Types::typed`). Whether it implements the SDK's `Struct` marker (the vocabulary's `types.struct`)
does not matter here: the marker says only that a field declared with the class is a value its
owner holds (below, "Owned values"). Its `f64` / `i32` fields have initialisers (`x: f64 = 0`, the
engine's rule, checked at build); a constructor that assigns a field on every path (`Vec3`'s
branches) makes the initialiser no store. A typed class is a contract, trusted both ways:

- **A declaration that names it holds one.** A binding, a parameter, a field, an array's elements
  or a result declared `Vec3` holds a `Vec3` (or an instance of a class below it). So does what
  chisel's inference proves of a receiver before the pass (a field nobody annotated, a call's
  result, a loop's element: `inline::Known`).
- **Its methods are its own; replacing one through an untyped reference is not seen.** A member
  is inlined unless the program visibly says otherwise (`inline::Proof`): a class below overrides
  it, another member of the chain has its name, a class of the chain is out of view; or a write,
  a definition or a deletion of its name (or of a name the program does not spell) is made on
  what is known to be an instance of the class or of a class above or below it (`this` in their
  code, `new C`, a value the inference types so), on its prototype (`C.prototype.m = f`,
  `Object.defineProperty(C.prototype, "m", d)`), or on the class itself for a static member; or
  its prototype is taken as a value off what is known to be the class's (`C.prototype` passed
  somewhere, `Object.getPrototypeOf(c)` of a known instance not merely compared), the class
  itself used as a value for a static member. A write through a reference nothing types (`any`,
  `object`, an unknown parameter: `o[k] = v`, `o.scale = v`, `Object.assign(o, src)`) is trusted
  not to reach a typed class, its prototype or its class object, as a declaration is trusted to
  hold one. Where the rule refuses, the member stays a call, with why in `CHISEL_INLINE_SITES`.

`CHISEL_INLINE_STRICT=1` holds a typed class's members to every write of the program instead (a
write through a reference nothing types reaches any object, and a prototype or a constructor taken
off one any class's), with chisel's inference narrowing what such a write's object and key may be
by the declarations (`inline::Program`). An ordinary class's `this.m(…)` keeps its own rule: no
write spells `m` anywhere. chisel then changes the program into another ordinary program, the same
expressions in the same order (`inline.rs`):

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
  element: `p.mul(m).m[8]` is four products. An object one of chisel's own temps holds in an
  expression (a receiver or an argument of a body inlined where no statement can come before it:
  after a call, in a branch of `?:`), assigned once and read only for its fields in that comma
  expression, is its fields too, `let`s assigned where it was built. A module-level `const` array literal only ever read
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
the branches, loops, aliases and Mat4 chains). The locals that hold a dissolved object's `f64` fields
are typed as the fields were (below), and the bindings that stay objects keep their
predictions. An inlined body keeps its spans: a position in it (the bytecode's debug section, the
text's source map) is the method's line, in the caller's frame. TypeScript's declarations are
trusted as the engine's predictions trust them: a declared `Vec3` is taken to hold one, an
`f64[]`'s elements to be numbers (or undefined past its end). On the vector benchmarks (1,000
bodies pulled toward a point, chains of `cross` / `add` / `normalize`) it makes 2.4–4.2x faster
code on QuickJS and node without its JIT, and the chains allocate nothing; so do rotations built
with `fromAxisAngle` / `normalize` and matrix chains (`CHISEL_INLINE_LOG` reports what it did,
`CHISEL_INLINE_SITES` each call kept and object left, with its code).

Inlining runs before DCE, so a method no call reaches any more is dropped from the bundle.

**What the engine is told of the code chisel makes.** A local that stands for an `f64` field of
an object written out is named by its class's place (`inline::field_local`), and the engine's
table lists those classes (`TypeTable::field_locals`): the engine types the local as the field
was and converts a value written to it as the field's write did. Without it the object's removal
took the field's type with it: `new Vec3(0, 0, 1)` left three integers, and every operation after
them was generic (a ray tracer's main function: 108 generic arithmetic instructions, 3 with it;
`crates/chisel-tsundere/tests/bytecode.rs` holds the whole chain, source to bytecode, to it).

### Owned values (`values.rs`; on by default, `"values": false` turns it off)

**The rule.** A field of any class whose declared type is a value type (`class Ship { pos: Vec3;
vel: Vec3 }`, `class Ray implements Struct { origin: Vec3; dir: Vec3 }`) holds a value its object
owns, not a reference. A class is a *value type* when it says `implements Struct` (the author's
word: the vocabulary's `types.struct`), each of its fields is a number (`f64` / `i32`) or an owned
value of another value type, and it has no private member; `Mat4`, whose field is an `f64[]`, is
none, so a `Mat4` field stays a reference. A class with the same fields that does not say so is a
typed class, and a field declared with it a reference. A field with no annotation is owned
when its initialiser is `new V(…)` of a value type.

```ts
const p = ship.pos        // a copy: changing p changes nothing in the ship
ship.pos.x += 10          // the ship's
ship.pos = p              // p's components copied in (a tuple, a typed array: what `new Vec3(v)` takes)
ship.pos.add(v)           // the ship's numbers read; no object kept (the struct inliner dissolves the copy)
ship.pos.set(1, 2, 3)     // a method that writes its value: on a copy, stored back
```

**What stays a reference**: a field declared optional (`target?: Vec3`), nullable or with any other
union (`Vec3 | null`), an array of any kind (`Vec3[]`, `f64[]`), with the SDK's `Shared<T>` (the
vocabulary's `types.shared`, `T` to TypeScript: `target: Shared<Vec3>`), a field whose name starts
with `_` (a backing field: the hosts read such fields by name, `node._src`), a private field (`#pos`),
a parameter property (`constructor(public pos: Vec3)`), a static field; a binding (`const b = a`), an
element, a plain object.

**How.** chisel changes the program into another ordinary program, the same on every engine; the
pass runs after the identities are unified, before `comptime` (which evaluates the program as it
runs) and the struct inliner (which dissolves the copies it makes):

- *Flat fields.* `pos: Vec3` is the owner's own fields `pos$x`, `pos$y`, `pos$z`, in the field's
  place among the others; a nested value flattens recursively (`seg.ray.origin.x` is
  `seg.ray$origin$x`, a `Ray` in a `Segment` six numbers). The names survive the minifier (it does
  not rename properties) and the tree-shaking (a class's fields are its core). For the engine
  (crates/chisel-tsundere) a value type that owns values is its flat fields, each a typed field
  (`field_types`) in the table it is handed: a `Ray` is one object of six doubles. An ordinary owner's flat
  fields are numbers to the inliner (`Declared::number_fields`); the engine's table has no kind for
  them, and the owned field is no field hint any more.
- *Accessors.* The class gets `get pos()` (a copy: `new Vec3(this.pos$x, …)`) and `set pos(v)`, which
  copies in: an instance of the struct field by field, anything else through `new V(v)` where the
  struct's constructor takes a value like itself as its first parameter (`x: number | Vec3Like`),
  else field by field by name. And a `toJSON` (where neither the class nor a base declares one) that
  gives `JSON.stringify` the nested shape it gave before. These stay live whenever their class is (a
  host, a computed key or JSON may read them).
- *Construction.* `pos = new Vec3(1, 2, 3)` stores the three numbers (an initialiser of number
  literals, the constructor's defaults for the rest); any other initialiser is copied in. A field
  the constructor assigns at its top level is `0` until it does (a number from the start: an engine
  that tracks a field's representation keeps a double field unboxed, where `undefined` first made it
  box every write: the N-body over `Vec3` fields ran 5x slower on node until this). A field with no
  initialiser that the constructor does not assign at its top level is `new V()` where every
  parameter of the struct's constructor has a default (a `Quat`'s is the identity, `(0, 0, 0, 1)`),
  else an error of the build that asks for an initialiser.
- *The owner known* (`this` in the class's members, `new C`, a binding, field, element or result
  declared `C`, a local initialised with one, through subclasses): a component's read and every
  write of it (`=`, every compound assignment, `++` / `--` as values too, a destructuring target, a
  `for` head) is the flat field; a read of the value is a copy made in place where the owner is read
  without effect (`this`, a binding, a data field of one), else the getter; an assignment as a
  statement stores the components; a method that writes its `this` (read from the struct's source:
  a field written, `this` handed on) runs on a copy that is stored back, its arguments evaluated
  before the copy is taken. Copying a composite value is `new V(…)` of its parts where the
  constructor takes its fields in order (`Ray`), else a copy made without the constructor
  (`Object.create(V.prototype)`, `Plane`).
- *The owner unknown* (an `any`, an interface): a component's read or write by a name a class that
  ships owns is `"pos$x" in o ? o.pos$x op= v : o.pos.x op= v` — the owner's flat field (or a native
  owner's accessor) where the object has it, exactly the source on anything else (a plain record
  `{ pos: { x } }` behaves as written), each branch in the source's order; a destructuring target, or
  a value that makes a function, through chisel's helpers (`__chisel_vref`, `__chisel_vw`, emitted
  where used); a method that writes the value runs on what the source reads, stored back where the
  object is an owner. A name only classes the program does not reach own is left alone, and so is a
  receiver whose declared type no owner could be given as (`structs::Typing`: the declared types of
  bindings, results, fields, array elements and `for…of` heads): an interface or an object type an
  owner of the name lacks the required properties of, or whose property is declared with no value
  type (a record whose `pos` is `{ x: number, y: number }`, taken at its word as declared types are
  everywhere); only `any`, `unknown`, a type not resolved, an owner's class or a union with one pay.
- *Native owners.* A class whose values live in the native engine lists its vector getters in
  `static _comps = ["velocity"]` (the vocabulary's `compWrite.list`, read then stripped) and answers
  one component through `_writeComp(prop, axis, v)` and, optionally, `_readComp(prop, axis)`
  (`compWrite.hook`, `compWrite.read`). chisel gives it an accessor per component the bundle names
  (`velocity$y`, calling the hooks; a dynamic call does not keep one), so both paths above reach it
  the same way; the components are the getter's declared value type's, else `compWrite.axes`.

**What is observable, against the class as written** (the rule itself aside):

- `Object.keys`, `for…in`, spread, `Object.assign` from the object, `structuredClone`, a host's walk
  of an object's own fields (the plugin channels' arguments) see the flat fields (`pos$x`, …) in the
  field's place, not `pos`; `hasOwnProperty("pos")` is false; `"pos" in ship` is true.
  `JSON.stringify` gives the nested shape (`{"pos":{"x":…}}`), but a `replacer` function is called
  with the plain object `toJSON` made as `this`. `ship.toJSON` exists.
- `ship.pos === ship.pos` is false (a fresh copy each read), a copy's own extra properties are lost.
- A subclass may declare an owned field of its base again with the same type; any other member of
  that name is an error of the build (TypeScript rejects most of them too).
- A field with no initialiser that the constructor does not assign reads as the struct's default,
  where it read `undefined` and threw on `.x`.
- A delete of an owned value's part is an error of the build.
- A primitive where an owner is expected by name (`5 .pos.x`) throws its `TypeError` at the `in`
  test; the source threw a `TypeError` too, at the read. A `Proxy` seen by name sees an extra `has`.
- An object that is no instance but satisfies the owner's type structurally (`const s: Ship = {
  pos, vel }`) is read as an instance: its `pos` is not seen (TypeScript's declarations are trusted,
  as the inliner trusts them; the migration report lists such literals).
- A method that writes its value and calls back into code that writes the same owned value while it
  runs: the store back writes the copy's numbers over the callback's.
- The reads an unknown-owner site makes of the object and of a source getter are in the source's
  order on each branch; a compound assignment whose value makes a function (the helpers' path)
  evaluates the value before the getter's read.

**Measured** (the SDK's CLI, fuse on; before the rule / with it): 1,000 ships of two `Vec3` fields
moved by component writes cost 69 / 46 ns a ship on QuickJS, 55 / 45 on node without its JIT, 37 /
25 on the engine interpreted (the owner known: `this`, a declared ship); by `s.pos = s.pos.add(…)`
280 / 86, 95 / 45, 62 / 25, and allocate nothing; the N-body over `Vec3` fields runs 2.5x faster on
QuickJS, 1.8x on node without its JIT, 2x on the interpreted engine, 5x on node's JIT. A `Ray` a
class owns, moved and passed into an inlined method or used as one's receiver in an expression,
is its owner's numbers: 0 objects an iteration where it was 1, 140 / 79 ns on the engine's
bytecode, 487 / 189 on QuickJS. A receiver declared with a type no owner could be given as (a
record whose `pos` is an object type) is as written: 68 / 70 ns on QuickJS. What still costs is an
owner seen by name, through `any`: the same component writes 70 / 174 ns on QuickJS (2.5x), 37 / 67
on the engine; a plain record through `any` 66 / 202 (3x); `s.pos = s.pos.add(…)` 571 / 1123 and
twice the objects (the getters' copies).

**The migration report.** `CHISEL_VALUES_REPORT=<file>` appends every site where the rule changes
what existing code does, one a line (`kind`, `known` or `by-name`, `path:line:col`, what): a copy read
from an owned field and then mutated through another name (`alias-mutated`), read after its owner's
field was written (`alias-tracks`), passed to a function that writes its parameter
(`passed-to-writer`), compared by identity (`identity`), stored in a field, an array, an object or a
container (`stored`), returned (`returned`), a property that is no field written on an owned value
(`expando`), a value assigned to an owned field and mutated afterwards (`assigned-then-mutated`), an
object literal where an owner class is declared (`plain-object`); and the counts by kind.
`CHISEL_VALUES_LOG` (`1`: stderr, else a file) reports what the pass rewrote: the value types, the
owners and their flat fields, the sites by form, the owner known or not.

### Date chain fusion

The **`date()` chains** are fused by role — the single-scalar (epoch-ms) value type. Roots are the
`date(...)` factory (or a typed local); linear-unit `add`/`subtract` (ms…week) become scalar ms math;
scalar terminals (`diff`/`valueOf`/`unix`/`isBefore`/…) allocate nothing; and the materializing
terminals `format`/`timeAgo` lower to the SDK's module-private `formatImpl`/`timeAgoImpl(ms, …)`. An
escaping linear chain rebuilds exactly one wrapper (`new DateValue(ms)`); calendar units (`month`/
`year`) and local-tz `startOf`/`endOf` aren't closed-form, so those chains are left as real calls.

### Compile-time evaluation (`comptime`)

The SDK exports `comptime`, the identity at run time (`comptime(f)` is `f`), which the vocabulary
names (`comptime.function`). chisel evaluates at build what it marks, and nothing else: no pure
call is folded on its own, the author vouches (`comptime.rs`).

```ts
export const hexColor = comptime((s: string): Color => parseHex(s))   // a declaration
hexColor("#ff0000")        // every argument constant: evaluated at build, the call is its value
hexColor(userInput)        // an ordinary call at run time, nothing said
const sinTable = comptime(() => buildSinTable(256))()                 // immediate: must evaluate
```

- **Declarations**: `const g = comptime(f)` (a module's or a local one) and a property
  `p: comptime(f)` of a module's object literal (`Color.toPackedRgb`). **Constant arguments**:
  literals (no bigint, no regular expression), template literals, array and object literals of
  constants, `const` bindings of a constant or of an evaluated call, enum members, `Math.PI` and
  the other constants of `Math` and `Number`, operators over constants. A chain on such a call
  (`curve(0.3).fade(0.15)`) is one evaluation when its links' arguments are constant too, and runs
  at run time whole when one is not: a part of a chain is never folded.
- **Values**: numbers (NaN, -0, the infinities exactly), strings, booleans, `null`, `undefined`,
  arrays, plain objects, typed arrays and ArrayBuffers, an instance of a typed class that
  `new C(f0, f1, …)` builds again from its fields (`inline::rebuildable`), and an instance of any
  class with a method keyed by `comptime.emit`, which returns the plain data written in its place
  (the particle builders give their `{ _data }`). Anything else (a function, a symbol, a cycle, an
  instance of another class) is an error at the call that says which and where in the value. A
  primitive is written in place, any other value is held by one module-level `const`, one per
  distinct value of a module, which the program must not change. A value longer than
  `max(small, growth × the call)` (1 KB, 8×) is refused for a declaration with a diagnostic (the
  call stays); the immediate form takes up to `maxBytes` (1 MB). An emitted value bound to a
  variable whose methods the program calls or whose other members it reads, or any value bound to
  one whose members it writes, stays a call: the chain goes on through the binding.
- **Errors**: what the code throws is an error of the build at the call, with the message and
  where it was thrown in its module (a builder that validates reports at build); the immediate
  form failing for any reason is one. At build there is no world: no host (a global the build does
  not have, a module that touches one as it loads, is named), no clock, no randomness, no time
  zone (`Math.random`, `Date.now`, `new Date()` without arguments or of local time, the local-time
  methods, `performance.now` throw where they are reached), and limits per evaluation: wall time
  (`timeMs`, 2 s) and memory (`memoryMb`, 512 MB).
- **How it runs**: the pass builds one program, the linker's own tree-shaking from the
  expressions as roots with every module taken as free of side effects (what a module's top level
  does beyond the declarations the expressions need does not run), between a prelude that removes
  the world and a runtime that lowers each value to data; its loops and functions count their
  steps for the limits. The evaluator is a hook (`Hooks::comptime`): crates/chisel-tsundere runs
  the program with the engine, each expression in a fresh context, and reads the value out with one
  walk. Identical expressions are evaluated once a build; a call in code that does not ship is not
  evaluated. Without the hook nothing is evaluated: the wrappers go (`comptime(f)` is `f`, a
  `[comptime.emit]` method goes), the same program computed at run time. It runs after the
  identities are unified, before the struct inlining and the tree-shaking, so a folded struct
  instance can dissolve and a function all of whose calls folded is dropped with what only it
  needed.

The particle curves (`curve()` / `colorCurve()`) are declarations of the SDK: a constant chain is
its payload in the bundle, `{ _data: new Float32Array([…]) }`, and the builders validate as they
go (a stop outside 0..1 or out of order, more than 8 stops, `.from()` after a stop, an unknown
mode, a color that is none): such a constant chain is an error of the build at its place, any
other throws where it runs. (chisel once mirrored the builders' bodies, `curve.rs`, and warned.)

### Getters read on `this` (`getters.rs`; with `"fuse": true`)

A class reaches what it is made of through getters, read on `this` all over its code, each read a
call:

```ts
class Brain {
  get body() { return this.node.get(Body) }
  get lostFor() { return Sim.time - this.lastSeen }
  step(dt) { if (this.lostFor > 3) this.body.stop() }   // (Sim.time - this.lastSeen) > 3, this.node.get(Body).stop()
}
```

A read `this.g` in a class's instance code (its methods and accessors, its constructor, its
fields' values, the arrows in them) is replaced by the getter's expression when the getter is `get
g() { return E }` (no `super`, no `arguments`, at most 40 nodes) and nothing else can answer the
read: no other class of the chain above has a member named `g` (a field there is the instance's
own property), none below has one (an override), none of them has a member under a computed key,
the chain above ends at a class that extends nothing, and every class below is a declaration (not
a class expression, not a mixin's). What `E` reads on `this` is written out in turn. A use that
is no plain read stays as written: `this.g()` passes `this` to the function the getter returns,
`this.g++`, `delete this.g` and a pattern's target write. A getter with an effect still runs once
per read, where the read is.

One thing is taken from the declarations, not proved: that a class's accessors are the ones its
declaration has. A program that redefines one at run time (`Object.defineProperty` on a prototype
or an instance) is not seen. `CHISEL_INLINE_OFF=getters` turns the pass off, `CHISEL_GETTERS_LOG=1`
prints its counts. On the LeCodes SDK a read of a neighbour inside a method (`this.body.intent`, the
getter a lookup by class) takes 3 ns on the tsundere interpreter with this pass and the aspects pass, 10 with the getter
still called, 21 with the getter written out and the lookup still a call; fps-demo has 502 such reads written out, for 0.4 % more code. It runs first of
the passes on the unified identities, so the aspects pass
below reads what it wrote out (`this.node.get(Body)` of a getter becomes `this.node.body`).

### Aspects (`aspects`)

An SDK with attachable classes keeps each instance twice on its host: in a store by its class
(`node.get(Body)`) and, under the class's accessor name (`static aspect = "body"`), as a property
(`node.body`). And every frame it calls each instance's update methods. The pass
(`aspects.rs`, the vocabulary's `aspects` group: the base class, the names of the lookups, of the
host fields, of the store, of the update methods and the static fields their loops go in) runs
once the identities are unified, when every class of the program is in view:

- **Lookups.** `R.get(C)` / `R.has(C)` of an aspect class `C` with a literal accessor name is the
  property, behind the tests that make the property the store's answer; where a test fails the
  call is made. *The receiver is a host*: `this.node` / `this.scene` in an aspect's own code is
  one; a binding (`n`, `bot.node`) is tested by the field only hosts have (`n._aspects !== void
  0`), so a `Map` keyed by classes still answers itself; any other receiver stays the call. *The
  property is the class's*: it is when no other aspect class has the name; a class something
  extends shares its name with it, and is tested by the instance's class (`n.body.constructor ===
  Body`).

  ```ts
  this.node.get(Body)      // this.node.body
  n.get(Body)              // (n._aspects !== void 0 ? n.body : n.get(Body))
  n.has(Shape)             // (n._aspects !== void 0 && n.shape !== void 0 && n.shape.constructor === Shape ? true : n.has(Shape))
  ```

- **Loops.** The SDK ticks a phase class by class. For each aspect class that declares an update
  method the pass leaves the class's loop beside it, `static _tickUpdate = [this.prototype.update,
  function (items, n, dt, paused) { … }]`: the SDK's generic loop with the method's body in place
  of the call (`this` written as the loop's instance, a `return` as the next turn). The SDK uses
  it while the class's method is the one named beside it, so an override or a prototype changed at
  run time ticks through the generic loop. A body that cannot move (`super`, `arguments`, a `var`,
  a declaration of a function or a class, more than 600 nodes, more than one parameter) is called
  from the loop, which still meets one class. A class the SDK attaches one of (a system) gets none.

Measured on the LeCodes SDK (400 nodes of four aspects each, x64, ns): one `update` 34.6 → 13.8 on
the tsundere interpreter and 2.5 → 1.7 on V8; a neighbour read through a getter (`get body() {
return this.node.get(Body) }`) 53 → 30 and 6 → 2. In a game (fps-demo: 71 aspect classes) 156 of
163 lookups are rewritten (the getters written out bring 62 of them into view) and 20 classes get
a loop, 19 of them with the body written in.
`CHISEL_ASPECTS_LOG=1` prints the counts.

### Host imports (`host`)

A host's native functions are reached as named imports of a module that is no file, modelled on
WebAssembly's imports (`host.rs`):

```ts
import { setPosition, getLayer } from "host:gl"
setPosition(id, x, y, z)
if (getLayer) getLayer(id)          // a member a host may lack: tested
```

**The table.** The request's `host` describes the bridges; chisel never reads a `.d.ts`:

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

- A bridge: `global`, the object a JS host installs for it; `min`, the lowest level of the bridge a
  host the build targets has (default 0: nothing is known, the bridge itself may be absent);
  `members` by name.
- A member (`{}` is enough): `since`, the level it came in (default 1; the bridge's level is its
  members' highest); `optional`, a host may lack it whatever its level; `property`, a data property
  read on the global on every access (`_creator.backend`, which a host may change in place): never
  an import, `import { backend }` is an error; `params` and `result`, its signature, absent for an
  untyped member. The types: `i8` `u8` `i16` `u16` `i32` `u32` `i64` `u64` `f32` `f64` `bool`
  `string`, the typed arrays and `ArrayBuffer` by their JS names, `function` (a callback), `any`
  (an object, a host object, a union: a JS value as it is), `rest` (`...args`, the last parameter
  only), `void` (a result); `?` after one, a value that may be missing (a parameter left out, a
  result `null` / `undefined`). chisel checks the names and passes them on: the JS lowering does
  not use them, the tsundere back end hands them to the engine (below, "In the bytecode file");
  `args`, the member's constant arguments collected (below, "Constant arguments"), not for a
  property.
- A member is **present** when `since` ≤ the bridge's `min` and it is not `optional`: every host
  the build targets has it. Any other may be absent and is tested by the program.
- The table is checked first: a global or a member that is no identifier, two bridges of one
  global, `since: 0`, a property with a signature or `args` fail the request.

**In the module graph.** Named imports only (`import { m }`, `import { m as n }`, `export { m }
from "host:gl"`); a default or namespace import of a bridge, `export * from` it, an unknown bridge
or member, a property, and a host import in a request with no table are errors at their places.
They are never asked of the resolver (nor of the scan). Each bridge a module names is a module of
the graph with no file (`host:gl`, not in `Output.modules`), a binding per member the modules name:
so the imports of every module are one binding each (one declaration per bridge and member for the
whole bundle), renamed, re-exported, tree-shaken (an import nothing reaches is dropped) and
minified like any binding.

**Two outputs.** What ships of them becomes the bundle's import declarations, at its top
(`import { setPosition as a } from "host:gl"`). The tree a back end compiles (`Hooks::tree`) has
them as written, with `Tree::host`, each import's bridge, member, level, the bridge's minimum,
whether it may be missing and its signature: what a back end that links the imports itself (the
tsundere engine's import table, below) needs. The text is their **JS lowering**: every import is read
once, before any module's code runs, into a bundle-level `const`, from the bridge's global where
the host defines it:

```js
const $0=typeof _creator>"u"?void 0:_creator,a=$0?.setPosition,b=$0?.getLayer; …a(1,2,3,4)
```

A call is a call of a local, no lookup of the global or of the member (the minifier cannot fold
such a read back into a hot loop: the declarations it sees are imports). A bridge whose global
the host does not define at all (a host built without that engine: `typeof _creatorNav ===
"undefined"`) leaves its imports `undefined`: the bundle loads, a test of one is false, a call fails
where it is made (`TypeError: a is not a function`, the minified name where the old form named
`_creatorNav.load`). The functions are called with `this` undefined, as an imported function is;
the hosts' bridge functions read no `this` (QuickJS / JSC handlers take their arguments only, the
web hosts' bridges are closures). What it costs: one read per import at load (hundreds for a big 3D
game, microseconds), and a member a host would add to its global after the bundle has started is
not seen (no host does: the globals are installed before the bundle runs; the web hosts' lazy
engines keep their methods and load behind them). A data property is never cached.

**In the bytecode file** ([`crates/chisel-tsundere`](crates/chisel-tsundere/README.md), "Host
imports"). The tsundere engine compiles the declarations to its import table, which the file
carries (`tsundere_vm::file::imports` reads it with no engine), and nothing of it reads a global:
each bridge the bundle imports from, with its `min` as the least level the program needs, and each
import, optional unless it is present, with its signature when the member gives both `params` and
`result`. A host gives the context it runs the file in its bridges (`ctx.bridge("gl").level(3)
.function("setPosition", …)`) and the engine links the table when it loads the file: a bridge below
the level, a required import the bridge lacks or a declared signature the host's function does not
match, and the file does not run (one error, every problem); an optional import the host lacks is
`undefined`. So the table's types must be **the host's own**, not the TypeScript an SDK writes: the
link takes each number type as its own class (`f32` is no `f64`, `u32` no `i32`), a typed array's
class with its element type (`Uint8ClampedArray` is `Uint8Array`'s), `string`, `bool` and
`function` each as one, and `any`, `ArrayBuffer` and anything else a host takes as a value as one
(a host that takes a buffer's bytes as `&[u8]` is declared `Uint8Array`); the count of parameters,
each `?` and the result must be the host's too. A member typed wrongly does not link; an untyped
one links to any function of its name. What still reads a global (a data property, a whole-bridge
test, what the compatibility mode leaves as written) reads the one the host installs.

**Presence tests folded by level.** After the identities are unified (an import, a re-export and,
in the compatibility mode, a member of a global are one binding), a test of a present import is
its value, and the branch it rules out goes with the `define` folding's pass, then the tree-shaking:
`if (m)`, `m ? a : b`, `m?.(x)` (a call), `m?.x`, `typeof m === "function"` (`!==`, `==`, either
way round, and `"undefined"`), `!m`, `m && x` (`x`), `m || x` and `m ?? x` (`m`), `m != null`, `m
=== undefined`, `m === void 0`. A test of a member above the minimum or `optional` stays. Only the
minimum levels decide, whichever output: a JS build passes low ones, a bytecode build the levels of
the hosts it targets. `typeof _creatorNav !== "undefined"`, a test of the whole bridge, stays as
written: a bridge with `min: 0` may be absent, one with a higher `min` is present, and the program
says which it tests.

**The compatibility mode** (`"compat": true`): a member read by name on a bridge's global is the
import of that member, as if the module imported it: `_creator.setPosition(…)`,
`_creator["setPosition"](…)`, `_creator.findNode?.(…)`, `typeof _creator.x === "function"`,
`_creator.x ? … : …`, `const f = _creator.setPosition`, `_creator.x.bind(…)`, a call with a spread,
`new _creator.X()`: imported, folded by level, in the back end's table. A name that is not the
free global (a parameter, a local, a module's own binding called `_creator`) is left alone. What
stays as written:

- a data property (`_creator.backend`);
- a member the bundle writes or deletes anywhere (`_creator.x = f`, `x++`, `delete`, a
  destructuring or `for` target): every access of that member stays a read of the global, so it
  sees the write;
- a member the table does not name (`_creator.fromPlugin(…)`: a plugin or a host shell can
  register one on the bridge's object at run time, which no table can list): an ordinary read of
  the global when it runs, as with no table (so it sees a member added after the bundle has
  started), in the text and in the back end's tree alike. Each read of it that ships is a warning
  at its place, once a place, of its own kind: `kind: "host-unknown-member"` in `warnings`
  (`ProblemKind::HostUnknownMember`), its message starting with `host: unknown member: `:

  ```text
  /main.ts:2:13: host: unknown member: "fromPlugin" of `_creator` (the bridge "gl") is not in the host's table: it is read on the global at run time, not imported
  ```

  A client that wants every member its own code reads in the table turns the ones in its files
  (the warning's `path`) into errors. Its presence tests (`_creator.fromPlugin ? … : …`, `typeof
  _creator.fromPlugin`) stay as written, never folded; it is none of the back end's imports; it
  names its member, so the bridge's other members are imported as ever and none of them is made
  `dynamic` (below, "Constant arguments"). An `import { fromPlugin } from "host:gl"` of it stays
  an error; a write or a `delete` of it is a member the bundle writes (above) and warned as one
  there, its reads as this;
- a test of the whole bridge: `typeof _creatorNav`, and the global tested for its truth (`if
  (_creatorNav)`, `!!_creatorNav`, `_creatorNav && …`, `_creatorNav !== null`). It reads the global
  when it runs, the bridge's imports were read once at load: the same object;
- what cannot be told at build: a computed member (`_creatorDevice[name]`), an optional chain on
  the global itself (`_creator?.x`: its short-circuit spans the chain), the global as a value
  (`const g = _creator`, returned, passed on, `"x" in _creator`), whose calls are no imports. Each
  of these that ships is a warning at its place (`diagnostics` / `warnings`, once a place), so the
  code can be cleaned up.

A host that serves the imports itself still installs the globals for what stays.

**`Output.host`**: what the bundle uses of each bridge, `{ "gl": { "imports": ["createScene", …],
"global": true } }`: the members it imports (what ships) and whether it also reads the global
itself (a whole-bridge test, a property, a read no import stands for). The text names an import
by its minified local, so a client that tells a bundle's engines by the text (`_creator.createScene`
in it) reads this instead. `CHISEL_HOST_LOG` (environment, `1` for stderr, else a file to append
to): the compatibility mode's rewrites (calls, other reads; properties, written members and
members the table does not name left),
the presence tests folded and kept, the members the modules name, the imports that ship, the
warnings, the same reads of a global in every module, shipped or not, and for the members marked
`args` their counts and every place that makes one `dynamic`.

**Constant arguments** (`"args": true` on a member). A client that decides something by the
literal arguments a member is called with (which files to fetch ahead for `local("hero.glb")`,
which built-in materials for `builtinMaterial("lit")`) cannot find the calls in the text once the
member is an import. For each marked member, `Output.host` says it:

```json
"host": { "gl": { "imports": ["builtinMaterial", "createScene"],
                  "args": { "builtinMaterial": { "calls": [["lit"], ["unlit"]], "dynamic": true } } } }
```

- `calls`: the distinct lists of arguments of the member's calls whose every argument is a
  constant, in order (lexicographically, a list before the longer ones it begins; `null` before
  the booleans, the numbers, the strings, these by their code points). `dynamic` (absent when
  false): the list may not be all.
- What is a call: `m(…)` and `m?.(…)` of the import's binding, whatever a module calls it (a
  renamed import, a re-export, the compatibility mode's rewrite are one binding), and `G.m(…)`,
  `G["m"](…)`, `G?.m(…)`, `G.m?.(…)` on the bridge's global (what the compatibility mode leaves as
  written, a member the bundle writes, a build without the mode).
- What is a constant: what the bundle has as a literal at the call when the linker is done, the
  earlier passes included (a `define` substituted, a branch it rules out folded, a `comptime` call
  folded), and nothing is evaluated for it: a string literal, a template literal with no
  substitution, a number literal and its negation (`-2`; not `1e999`, which is no finite number),
  `true` / `false`, `null`. Not a name, even of a `const` initialized with a literal (`const n =
  "lit"; m(n)` is `dynamic`, though the minifier may write `m("lit")` in the text after), and no
  other expression (`"a" + "b"`, `` `${x}` ``, `undefined`, `void 0`, a bigint, an array). On the
  wire each is its JSON value, an integer as one (`-2`, not `-2.0`).
- What is `dynamic`: a call with an argument that is no constant or a spread; any other use of
  the member (its value taken, `const f = m`, `g(m)`, `{ m }`, `m.call(…)`, `m.bind(…)`, `new m()`,
  a tagged template, `m || f`, `G.m` read and not called); and the bridge's global taken as a
  value or read by a computed member (`const g = _creator`, `fn.call(_creator, …)`, `_creator[name]`,
  `"m" in _creator`), through which any member may be called: every marked member of that bridge
  is then reported, called or not (a member the table does not name, `_creator.x(…)`, is no such
  use: it names its member). A test of a member's presence is no use (`typeof m`, `!m`, `void
  m`, `m` compared with `==` / `!=` / `===` / `!==`, `m` as the test of an `if` or a `?:` or the left
  of `&&`, and `&&` / `||` / `??` / `!` / `?:` of those inside a test), nor a write of `G.m`, nor a
  test of the whole bridge (`typeof G`, `if (G)`). The global is known by its free name only, as
  the compatibility mode knows it: a call through `globalThis._creator` is not seen.
- Where: what ships, after the tree-shaking (a function, a method or a branch the bundle drops
  takes its calls with it; a member whose calls all go is not reported), before the minifier. So
  it is the bundle's, whatever the output: readable or minified, the text or the bytecode file.
- A marked member that what ships neither calls nor uses is not in `args` (but where its bridge's
  global is taken as a value, above); with no member marked, `args` is absent and the answer is
  the one without the mark, byte for byte.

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

Input: `{ files: {path→source}, entry, inject: [paths], format: "esm"|"iife", minify, fuse, values, define,
assets, sourcemap, keep, reactive_ui, flatten_ui, vocab, names, comptime, resolved, host }`. Output: `{ code, map?, diagnostics, error?, errors?, warnings?, modules?, host? }`.
From Rust: `chisel_core::bundle(Input { files, entry, ..Default::default() }, Hooks::default())`.

- `resolved` — the imports a client resolves itself: `{ "<importer>": { "<specifier>": "<key>" } }`,
  the importer and the target by their keys in `files`, the specifier as written (`"lodash-es"`,
  `"./util"` naming `/src/util.mts`). An import the table does not name is resolved by chisel's
  rules: a relative or absolute path in the map, the path itself, then with `.ts`, `.js`,
  `/index.ts`; a bare specifier is an error. From Rust the same is a function,
  `Hooks::resolve: Fn(importer, specifier) -> Resolved` (`File(key)`, `Default` for chisel's rules,
  `Error(message)`, which fails the build at the import), asked once for each specifier a module
  writes, a type-only import's too (the typed classes' types follow those). The specifiers stay
  as written, so every place chisel reports is the module's own line and column. A module the
  host provides (a runner's built-in `"tsun"`) is a file the client puts in the map, whose source
  reads what the host gives it, and the resolver names its key: the bundle is one script with no
  imports, so there is no external module to leave for later. An inject entry is a key of the map
  like any other, its own imports resolved the same way. `Hooks::load: Fn(key) -> Option<text>`
  (Rust) reads the modules as the bundle needs them: a key the map does not have (the entry's, a
  key the resolver names, a path chisel's rules try) is asked of it once, so a client hands over the
  entry alone and never parses a module itself.
- `inject` — every export of these entries becomes an ambient global (esbuild `inject:` semantics).
- `define` — compile-time global substitutions (numeric, e.g. `DEG2RAD` → `0.0174…`).
- `assets` — `path → URL` map for `asset('./x')` / `import x from './x.png'`: an import of a path the
  map of files does not have (any extension but code's), and the asset macro (the vocabulary's
  `assets.macro`) whether or not it has it.
- **JSON modules**: `import data from "./data.json"`, where `files` has `/data.json` and its text is
  JSON, is the value `JSON.parse` gives (as ES's JSON modules: the default export alone, a
  `__proto__` key an own property), written into the bundle as a literal (tree-shaken like any
  binding). A `.json` key whose text is a module (a client that translated its JSON, `export
  default { … }`, as the LeCodes SDK does) is that module; text that is neither is JSON's error at
  its place.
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
  injected globals, so SDK-internal code is inert. Off by default; needs the SDK's `vocab`.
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
  factory dispatch + `__UI*` raw builders. Off by default; needs the SDK's `vocab`.
- `vocab` — the SDK's **vocabulary manifest**: every SDK name a pass keys on. Some passes are
  algorithms over SDK-shaped code; the names they look for (the UI factories and their raw
  builders, the builder methods that keep a chain a node, the signal factories and `.value`, the
  date names and the methods the fusion lowers, the native owners' hooks and list, the asset
  macro) belong to the SDK, which declares them in one object and passes it here. Its entries
  **replace** the defaults (a list is never merged), and **without a manifest none of those passes
  keys on any name**: a program's own `date`, `asset`, `UIText`, `Vec3` or `static _comps` is the
  plain code it is (`reactive_ui` / `flatten_ui` asked for without a manifest are an error: such a
  request is an SDK's that predates the manifest, which would be bundled without its native
  owners' component writes). chisel's own names are on by default as spelled, `types` (`f64`,
  `i32`, `Struct`, `Shared`) and `comptime` (`comptime`, its `emit`), because each keys only on what
  a program opts into: a global type declared outside the bundle (a free type name; a module's
  own type of that name is not one) or an inject entry's export. A client that declares them (a
  prelude of `f64`, `Struct`, `comptime`) passes nothing; a manifest may rename them or switch one
  off with `""`. Shape and docs: [`crates/chisel-core/src/vocab.rs`](crates/chisel-core/src/vocab.rs);
  the LeCodes SDK's manifest (`sdk/src/chisel.ts`) is copied to
  [`fixtures/vocab.json`](fixtures/vocab.json), which the pass tests run on. Groups: `ui`,
  `signals`, `fusion` (`date`), `compWrite` (the native owners: `hook`, `read`, `list`, `axes`),
  `assets`, `types` (the declared number types and their gates, below, the struct marker,
  `shared`), `comptime` (the marker function and its emit symbol's name), `aspects` (schema 4: the
  attachable classes, above). Role maps
  (`fusion.date.methods`) name the SDK method each lowering mirrors — the lowering itself stays in
  chisel. The math types have none: they are typed classes, whose methods chisel reads from their
  source. `schema` is the manifest's contract version: a **newer** schema than this chisel
  implements is a hard error (upgrade chisel), and so is one older than the oldest it reads (3:
  schemas 1 and 2 named the Vec3 and curve fusions and the component-write helpers, which are
  gone; upgrade the SDK); a group, field or role a manifest omits takes its default, off for the
  SDK's groups (how a manifest written before a group existed stays readable — a role is
  switched off by mapping it to `""`); an unknown field is an error. So an SDK rename is a
  manifest edit, and a chisel release is needed only when a pass's algorithm changes or the schema
  grows. Not vocabulary (stays in chisel): JS builtins, chisel's own `__chisel_*` names, the
  helpers' calling conventions, and the values a mirrored method body interprets (date units,
  default arguments).
- `scan: true` — no bundling: parse every JS/TS module in `files` (`.d.ts` skipped) and return
  `Output.scan = { path: { imports: [resolved paths], hasExports } }` — the dependency facts entry
  detection needs before an entry is known. `entry` is not required in this mode; per-file parse
  failures land in that file's `error` field instead of failing the scan.

- `comptime` — the compile-time evaluation's switch and limits: `{ evaluate: true, timeMs: 2000,
  memoryMb: 512, growth: 8, small: 1024, maxBytes: 1048576 }` (see above). Evaluated only by a
  chisel with the engine; the wrappers go either way.
- `diagnostics` — non-fatal build-time findings, `path:line:col: message` (a `comptime` value too
  large for its call, an evaluator that could not run, a read of a host bridge's global no import
  stands for).
- `error` — the failure, one message a line, each `path:line:col: message` where it has a place: a
  syntax error (`syntax error: <SWC's message>`; a `.json` file's, `syntax error: not JSON: …`), an
  import that does not resolve (at its specifier), a name a
  module does not export (`/m.ts has no export "x"`, at the import) or re-exports that lead back to
  themselves, an asset not found, the declared types' check, code from text, a top-level `await`
  outside the entry module. A build reports every error of its kind it finds, not the first: the
  modules that do not parse, the imports that do not resolve (the walk goes on to every module it
  can reach), the names not exported; in the order the module graph discovers the modules (a
  depth-first walk from the entry, each module's imports in the order it writes them, then the
  inject entries), and by place in a module. At most 50; then a last line, `and <n> more errors`.
  The path is the module's key in `files`, the line and the column are 1-based, of the module as
  written, the column in characters (a tab is one). `errors` and `warnings` are `error` and
  `diagnostics` structured: `{ path?, line?, col?, message, kind? }` each (`chisel_core::Problem`;
  no place for a message of the build as a whole), absent when empty. `kind` is what the message
  is, for a client that acts on one kind without reading the text (`Problem::kind`,
  `ProblemKind`): `"syntax"` for a syntax error (`ProblemKind::Syntax`), `"host-unknown-member"`
  for the warning at a read of a member the host table does not name in its compatibility mode
  (`ProblemKind::HostUnknownMember`, above); absent for a message of no kind.
- `modules` — the modules a successful bundle is made of, `{ path, json? }` each
  (`chisel_core::BundledModule`), in the order the linker put their code in it: the entry, the
  inject entries and every module they import, each once, by its key (`json: true` for a JSON
  module). A module whose code the tree-shaking dropped whole is listed (its text was read: a
  change to it may change the bundle); a module only types are imported from is not (it is never
  parsed). What a client watches for changes, or counts, without hooking the back end's tree in.
  Absent when the build fails (a client's loader knows what it was asked for) and in scan mode.
- `CHISEL_COMPTIME_LOG` (environment, `1` for stderr, else a file to append to): each `comptime`
  call, folded (and its value's length) or kept and why, and the evaluations' count and time.
- `CHISEL_INLINE_LOG` (environment, `1` for stderr, else a file to append to): what the inliner did
  to the code that ships — the call sites inlined by method, the calls kept and why, the objects
  dissolved and the ones that stayed with why, and where the `new` of typed classes left stand.
- `CHISEL_INLINE_SITES` (environment, a file to append to): each call the inliner kept (and each
  site past 40 nodes it inlined, with what it expands to and the objects it removes) and each object
  that stayed, with its code — dead code included.
- `CHISEL_INLINE_OFF` (environment, a comma-separated list of `branch`, `stmts`, `fn`, `alias`,
  `ctor-branch`, `retry`, `big`): turns a form of the inliner off, to measure what it costs and
  gains.
- `values` — owned values (above): on unless `false`, which bundles every class as written.
- `host` — the host's bridges and the compatibility mode (above, "Host imports"); `Output.host`,
  what the bundle uses of each. Absent: a `host:` import is an error, and the globals are the code
  as written. A `host:` specifier is chisel's either way (never resolved, never a file).
- `CHISEL_VALUES_REPORT` (environment, a file to append to): the migration report, every site where
  the owned values change what the code does. `CHISEL_VALUES_LOG` (`1` for stderr, else a file):
  what the pass rewrote.

Helpers: `node scripts/run.mjs <file|dir>` runs a quick bundle; `node scripts/robustness.mjs` runs a
broad JS/TS syntax corpus through the binary and checks each survives.

## How it works

```
parse (SWC, owned AST) → module graph (resolve + TS-strip) → Phase A: unify identities
  → owned values → comptime → [struct inlining + scalar replacement, date fusion] → Phase B: member-aware reachability
  DCE → Phase C: concat in dep order
  → Phase D: hygiene → [minify: SWC compress + top-level mangle] → emit (+ source map)
```

- **Owned values** (`values.rs`, above): the native owners' component writes (`hero.controller.velocity.y
  = 7`, which as written would write the throwaway copy a getter returns) are the same mechanism as
  the fields chisel lays out; `comp_write.rs` and the SDK's `__compWrite` helpers are gone. The linker
  counts a string a site gives the helpers as its member's presence, keeps a native owner's
  component accessors out of what a dynamic call keeps, and counts `x instanceof C` as the class's
  core, not its statics.
- **Identity unification** rewrites each `import`-local and injected global to its origin binding's
  `(name, SyntaxContext)`, so all references to a logical binding share one identity.
- **Namespaces** (`import * as ns`, `export * as ns from`, an import of either, an inject entry's):
  `ns.name` and `ns["name"]` (`ns.sub.name` through nested ones) are the binding the name
  resolves to, like a named import, so the tree-shaking, the inliner and `comptime` see through
  them and an export no name reads is dropped. Any other use of `ns` (a value passed on or
  stored, a computed member, `Object.keys(ns)`, a write) is the module's namespace object, one for
  the bundle, emitted before every module (a cycle may use it before its module has run): a
  frozen object of null prototype with a getter for each export, so its bindings are live and a
  read before its module has run throws as ES's does, its keys sorted by their UTF-16 code units,
  `Symbol.toStringTag` `"Module"` (not enumerable), and every export of the module and of its
  `export *` sources (their `default` not) kept. `export * from` passes on every name but
  `default`. What differs from ES: `ns.f()` calls `f` with `this` undefined (as esbuild and
  Rollup do), not the namespace; the object's properties are accessors where ES has writable data
  properties whose writes fail, so `Object.getOwnPropertyDescriptor(ns, "x")` shows a `get` and
  `Object.isFrozen(ns)` is true (in both a write throws in strict code, and is ignored in a sloppy
  script); two `export *` sources of one name are no ambiguity, the first one wins; a type written
  through a namespace (`ns.Vec3` as a type) is not followed for the typed classes and hints.
- **Top-level `await`** in the entry module: the bundle is one script, so the entry's code (what
  ships of it) is the body of an async function the bundle calls, `(async () => { … })();`, after
  every other module's code: what ES does with a module nothing imports, which runs last and to its
  first `await` at once. Its declarations are the function's (a `var` of the entry is no global of
  a script), chisel's own helpers stay at the top level. A rejection it does not catch is the
  promise's, unhandled (ES: the module's evaluation fails; a host reports both). A top-level
  `await` in any other module is an error at its place (its importers would have to wait for it,
  which one script cannot), and so is a module that imports the entry that awaits (a cycle through
  it: the entry's bindings are the function's).
- **Module order** is not ES's: a module's code comes after the code of the modules whose
  bindings it reads, and modules that read nothing of each other come in an order of chisel's
  own. A module imported only for its side effects (`import "./setup"`) can run after its importer,
  and in a cycle the module ES runs first may run second (a read of a binding before its module
  has run then gives its value where ES throws, or the other way round). A program that needs an
  order says it with a reference (`import { ready } from "./setup"`, read at the top level).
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

`cargo test` covers strip/codegen, the linker, static & instance method DCE, the getters read on
`this` (`tests/getters.rs`: run on node with the pass and without), the aspects
(`tests/aspects.rs`: run on node with the pass and without, readable and minified, on a model of an
SDK's aspects in `fixtures/aspects-sdk/`), the struct inliner and
scalar replacement (`tests/inline.rs`: run on node with the pass and without, on a copy of the SDK's
math in `fixtures/math-sdk/`), the owned values (`tests/values.rs`, its programs in
`tests/values_programs.rs`: run with the pass and without, readable and minified, with the inliner
and without, on node, and on QuickJS and JavaScriptCore without its JIT with `CHISEL_TEST_QJS` /
`CHISEL_TEST_BUN`; the engine's text, bytecode and JIT in crates/chisel-tsundere's with `TSUN_DEV`
/ `TSUN_DEV_JIT`), date fusion, `comptime` without the engine (`tests/comptime.rs`; with
it: `crates/chisel-tsundere/tests/comptime.rs`, every program run on node folded and not), the host
imports (`tests/host.rs`: each presence-test shape folded and kept, the compatibility mode's forms
and what it leaves, a member the table does not name read on the global and warned, the errors;
every program run on node against a fake bridge, present and absent, readable and minified, the
same as the global form without the table; the marked members' constant arguments, each form of a
call, of a `dynamic` use and of a presence test, the calls the tree-shaking drops; the bytecode
file's import table, run against an engine's bridges, a member the table does not name read on the
global the host installs, the link's errors and the same `args` with the file in
crates/chisel-tsundere's `tests/host.rs`), user-code
tree-shaking, `define`/default-export handling, and source maps. `node scripts/robustness.mjs` runs a broad syntax corpus (destructuring, private fields,
generators, enums, namespaces, …) through the binary, readable and minified, and executes each.
