# Owned values

On by default; `"values": false` turns the pass off (`values.rs`).

```ts
class Ship { pos: Vec3 = new Vec3(); vel: Vec3 = new Vec3() }

const p = ship.pos        // a copy: changing p changes nothing in the ship
ship.pos.x += 10          // the ship's
ship.pos = p              // p's components copied in (a tuple, a typed array: what `new Vec3(v)` takes)
ship.pos.add(v)           // the ship's numbers read; no object kept (the inliner dissolves the copy)
ship.pos.set(1, 2, 3)     // a method that writes its value: on a copy, stored back
```

## The rule

A field of any class whose declared type is a value type holds a value its object owns, not a
reference: `class Ship { pos: Vec3; vel: Vec3 }`, `class Ray implements Struct { origin: Vec3; dir:
Vec3 }`.

A class is a **value type** when:

- it says `implements Struct` (the author's word: the vocabulary's `types.struct`);
- each of its fields is a number (`f64` / `i32`) or an owned value of another value type;
- it has no private member and no base class.

`Mat4`, whose field is an `f64[]`, is none, so a `Mat4` field stays a reference. A class with the
same fields that does not say `implements Struct` is a typed class ([fuse.md](fuse.md)), and a field
declared with it is a reference. A field with no annotation is owned when its initialiser is
`new V(…)` of a value type.

## What stays a reference

- a field declared optional (`target?: Vec3`), nullable, or with any other union (`Vec3 | null`);
- an array of any kind (`Vec3[]`, `f64[]`);
- a field declared with the SDK's `Shared<T>` (the vocabulary's `types.shared`; `T` to TypeScript):
  `target: Shared<Vec3>`;
- a field whose name starts with `_`: a backing field, which the hosts read by name (`node._src`);
- a private field (`#pos`), a parameter property (`constructor(public pos: Vec3)`), a static field;
- a binding (`const b = a`), an element, a plain object.

## How chisel does it

chisel changes the program into another ordinary program, the same on every engine. The pass runs
after the identities are unified, and before `comptime` (which evaluates the program as it runs) and
the inliner (which dissolves the copies it makes).

### Flat fields

`pos: Vec3` becomes the owner's own fields `pos$x`, `pos$y`, `pos$z`, in the field's place among the
others. A nested value flattens recursively: `seg.ray.origin.x` is `seg.ray$origin$x`, and a `Ray` in
a `Segment` is six numbers. The names survive the minifier (it does not rename properties) and the
tree-shaking (a class's fields are its core).

For the engine ([crates/chisel-tsundere](../crates/chisel-tsundere/README.md)) an owner's flat fields
are typed fields (`field_types`) in the table it is handed, beside the number fields the class
declares: a `Ray` is one object of six doubles, and a `Ship` with a `pos: Vec3` (an ordinary class,
which says nothing itself) holds three. The owned field is no field hint any more. An ordinary
owner's flat fields are numbers to the inliner too (`Declared::number_fields`).

### Accessors

The owner's class gets:

- `get pos()`, which returns a copy: `new Vec3(this.pos$x, …)`;
- `set pos(v)`, which copies in: an instance of the value type field by field; anything else
  through `new V(v)` where the value type's constructor takes a value like itself as its first
  parameter (`x: number | Vec3Like`), else field by field by name;
- a `toJSON`, where neither the class nor a base declares one, which gives `JSON.stringify` the
  nested shape it gave before.

These stay live whenever their class does: a host, a computed key or JSON may read them.

### Construction

`pos = new Vec3(1, 2, 3)` stores the three numbers (from an initialiser of number literals, and the
constructor's defaults for the rest); any other initialiser is copied in.

A field the constructor assigns at its top level is `0` until it does. It is a number from the
start: an engine that tracks a field's representation keeps a double field unboxed, where
`undefined` first made it box every write (the N-body over `Vec3` fields ran 5x slower on node until
this).

A field with no initialiser that the constructor does not assign at its top level is `new V()`,
where every parameter of the value type's constructor has a default (a `Quat`'s is the identity,
`(0, 0, 0, 1)`). Otherwise it is an error of the build that asks for an initialiser.

### When the owner is known

The owner is known as `this` in the class's members, `new C`, a binding, field, element or result
declared `C`, or a local initialised with one, through subclasses too. Then:

- a component's read, and every write of it (`=`, every compound assignment, `++` / `--` as values
  too, a destructuring target, a `for` head), is the flat field;
- a read of the value is a copy, made in place where the owner is read without an effect (`this`, a
  binding, a data field of one), else through the getter;
- an assignment as a statement stores the components;
- a method that writes its `this` (read from the value type's source: a field written, `this` handed
  on) runs on a copy that is stored back, its arguments evaluated before the copy is taken.

A composite value is copied with `new V(…)` of its parts where the constructor takes its fields in
order (`Ray`), else without the constructor (`Object.create(V.prototype)`, `Plane`).

### When the owner is unknown

The owner is unknown through `any` or an interface. A component's read or write, by a name that a
class that ships owns, is

```js
"pos$x" in o ? o.pos$x op= v : o.pos.x op= v
```

the owner's flat field (or a native owner's accessor) where the object has it, and exactly the
source on anything else: a plain record `{ pos: { x } }` behaves as written. Each branch keeps the
source's order. A destructuring target, or a value that makes a function, goes through chisel's
helpers (`__chisel_vref`, `__chisel_vw`, emitted where used). A method that writes the value runs on
what the source reads, stored back where the object is an owner.

A name that only classes the program does not reach own is left alone. So is a receiver whose
declared type no owner could be given as (`structs::Typing`: the declared types of bindings,
results, fields, array elements and `for…of` heads): an interface or an object type that lacks the
properties an owner of the name requires, or whose property is declared with no value type (a record
whose `pos` is `{ x: number, y: number }`, taken at its word as declared types are everywhere). Only
`any`, `unknown`, a type not resolved, an owner's class, or a union with one pays for the test.

### Native owners

A class whose values live in the native engine lists its vector getters in `static _comps =
["velocity"]` (the vocabulary's `compWrite.list`, read and then stripped). It answers one component
through `_writeComp(prop, axis, v)` and, optionally, `_readComp(prop, axis)` (`compWrite.hook`,
`compWrite.read`). chisel gives it an accessor per component the bundle names (`velocity$y`, calling
the hooks; a dynamic call does not keep one), so both paths above reach it the same way. The
components are those of the getter's declared value type, else `compWrite.axes`.

An owner may also write a whole value from its numbers, `_writeVec(prop, x, y, z)` (`compWrite.whole`,
schema 5). A whole value written as a literal, as a statement, is then a call of it, no value made:
`o.velocity = [a, b, c]`, `{ x: a, y: b, z: c }` (any order; out of order only where each value is
quiet), or `new V(a, b, c)` of a value type whose arguments are numbers by their form or declared
types. The owner known, it is `o._writeVec("velocity", a, b, c)`; by name, `"velocity$xyz" in o ?
o.velocity$xyz(a, b, c) : o.velocity = [a, b, c]` (the method chisel gives each owner of that name
with the hook and those components). A write whose value is used, another operator, a spread, a hole
or another count of components is as written.

An owner that declares the whole-value method of a property itself (`position$xyz(x, y, z)`: the
property, `$`, its components run together) has that called with the numbers, and no method of that
name is made for it: a body of one property, which an engine can write into its caller where the
hook, with a property's name to choose by, is too long. Either call stands at the place of the
property the source wrote, and its function is named the site's target for a back end.

An owner is known through a field a generic base declares with a type parameter, too: `node: P` of
`class Aspect<K, P = Node>` is a `Node` on `this` in `class Mover extends Aspect<"mover", Node>` (or
`extends Aspect<"mover">`, the default), through each level whose `extends` passes a parameter on.
An argument that is no one class (a union, `any`) is not an owner's class.

So `hero.controller.velocity.y = 7`, which as written would write the throwaway copy a getter
returns, is the same mechanism as the fields chisel lays out. The linker counts a string a site
gives the hooks as its member's presence, keeps a native owner's component accessors out of what a
dynamic call keeps, and counts `x instanceof C` as the class's core, not its statics.

## What a program can observe

Against the class as written, the rule itself aside:

- `Object.keys`, `for…in`, spread, `Object.assign` from the object, `structuredClone`, and a host's
  walk of an object's own fields (the plugin channels' arguments) see the flat fields (`pos$x`, …)
  in the field's place, not `pos`. `hasOwnProperty("pos")` is false; `"pos" in ship` is true.
- `JSON.stringify` gives the nested shape (`{"pos":{"x":…}}`), but a `replacer` function is called
  with the plain object `toJSON` made as `this`. `ship.toJSON` exists.
- `ship.pos === ship.pos` is false (a fresh copy each read), and a copy's own extra properties are
  lost.
- A subclass may declare an owned field of its base again with the same type; any other member of
  that name is an error of the build (TypeScript rejects most of them too).
- A field with no initialiser that the constructor does not assign reads as the value type's default,
  where it read `undefined` and threw on `.x`.
- A `delete` of an owned value's part is an error of the build.
- A primitive where an owner is expected by name (`5 .pos.x`) throws its `TypeError` at the `in`
  test; the source threw a `TypeError` too, at the read. A `Proxy` seen by name sees an extra `has`.
- An object that is no instance but satisfies the owner's type structurally (`const s: Ship = { pos,
  vel }`) is read as an instance: its `pos` is not seen. TypeScript's declarations are trusted, as
  the inliner trusts them; the migration report lists such literals.
- A method that writes its value and, while it runs, calls back into code that writes the same owned
  value: the store back writes the copy's numbers over the callback's.
- The reads an unknown-owner site makes of the object and of a source getter keep the source's order
  on each branch; a compound assignment whose value makes a function (the helpers' path) evaluates
  the value before the getter's read.

## Measured

Through the SDK's CLI, fuse on; before the rule → with it, ns per ship:

| case | QuickJS | node, no JIT | tsundere, interpreted |
|---|--:|--:|--:|
| 1,000 ships of two `Vec3` fields, component writes, the owner known | 69 → 46 | 55 → 45 | 37 → 25 |
| the same by `s.pos = s.pos.add(…)` (allocates nothing) | 280 → 86 | 95 → 45 | 62 → 25 |
| component writes, the owner seen by name through `any` | 70 → 174 | | 37 → 67 |
| a plain record through `any` | 66 → 202 | | |
| `s.pos = s.pos.add(…)` through `any` (twice the objects: the getters' copies) | 571 → 1123 | | |
| a receiver whose type no owner could be given as (a record whose `pos` is an object type) | 68 → 70 | | |

The N-body over `Vec3` fields runs 2.5x faster on QuickJS, 1.8x on node without its JIT, 2x on the
interpreted engine and 5x on node's JIT. A `Ray` a class owns, moved and passed into an inlined
method or used as one's receiver in an expression, is its owner's numbers: 0 objects an iteration
where it was 1; 140 → 79 ns on the engine's bytecode, 487 → 189 on QuickJS.

What still costs is an owner seen by name through `any`: component writes are 2.5x slower on
QuickJS, and a plain record's 3x.

## The migration report

`CHISEL_VALUES_REPORT=<file>` appends every site where the rule changes what existing code does,
one a line (`kind`, `known` or `by-name`, `path:line:col`, what), and the counts by kind:

| kind | the site |
|---|---|
| `alias-mutated` | a copy read from an owned field, then mutated through another name |
| `alias-tracks` | a copy read after its owner's field was written |
| `passed-to-writer` | a copy passed to a function that writes its parameter |
| `identity` | a copy compared by identity |
| `stored` | a copy stored in a field, an array, an object or a container |
| `returned` | a copy returned |
| `expando` | a property that is no field, written on an owned value |
| `assigned-then-mutated` | a value assigned to an owned field and mutated afterwards |
| `plain-object` | an object literal where an owner class is declared |

`CHISEL_VALUES_LOG` (`1` for stderr, else a file) reports what the pass rewrote: the value types,
the owners and their flat fields, the sites by form, the owner known or not.
