# Fuse: typed classes, getters, date chains

`"fuse": true` turns on three passes: the typed classes' inlining and scalar replacement
(`inline.rs`), the getters read on `this` (`getters.rs`) and the `date()` chains (`fusion.rs`).

## Typed classes

```ts
class Vec3 {
  x: f64 = 0; y: f64 = 0; z: f64 = 0
  constructor(x = 0, y = 0, z = 0) { this.x = x; this.y = y; this.z = z }
  add(v: Vec3) { return new Vec3(this.x + v.x, this.y + v.y, this.z + v.z) }
  scale(s: f64) { return new Vec3(this.x * s, this.y * s, this.z * s) }
  dot(v: Vec3) { return this.x * v.x + this.y * v.y + this.z * v.z }
}

const d = a.add(b).scale(s).dot(c)   // arithmetic on numbers: no Vec3 is built
```

chisel replaces a typed class's method by its body where the call is on a known instance, and an
object that does not escape by its fields as locals. No method is known by name: the rule reads the
classes' source.

### What is a typed class

A class is **typed** when it declares an instance field, not optional, of type `f64` / `i32`,
`f64[]` / `i32[]`, or of another typed class (`Ray`'s `origin: Vec3`) (`structs.rs`,
`Types::typed`). Whether it says `implements Struct` does not matter here: that marker says only
that a field declared with the class is a value its owner holds ([owned-values.md](owned-values.md)).

Its `f64` / `i32` fields have initialisers (`x: f64 = 0`): that is the engine's rule, checked at
build. A constructor that assigns a field on every path (`Vec3`'s branches) makes the initialiser no
store.

### The contract

A typed class is a contract, trusted both ways.

**A declaration that names it holds one.** A binding, a parameter, a field, an array's elements or a
result declared `Vec3` holds a `Vec3`, or an instance of a class below it. So does what chisel's
inference proves of a receiver before the pass: a field nobody annotated, a call's result, a loop's
element (`inline::Known`).

**Its methods are its own.** A member is inlined unless the program visibly says otherwise
(`inline::Proof`). It says so when:

- a class below overrides the member, another member of the chain has its name, or a class of the
  chain is out of view;
- its name, or a name the program does not spell, is written, defined or deleted on what is known
  to be an instance of the class or of a class above or below it (`this` in their code, `new C`, a
  value the inference types so);
- it is written on the prototype (`C.prototype.m = f`, `Object.defineProperty(C.prototype, "m", d)`),
  or on the class itself for a static member;
- the prototype is taken as a value off what is known to be the class's (`C.prototype` passed
  somewhere, `Object.getPrototypeOf(c)` of a known instance and not merely compared), or the class
  itself is used as a value, for a static member.

A write through a reference nothing types (`any`, `object`, an unknown parameter: `o[k] = v`,
`o.scale = v`, `Object.assign(o, src)`) is trusted not to reach a typed class, its prototype or its
class object, as a declaration is trusted to hold one. Where the rule refuses, the member stays a
call, and `CHISEL_INLINE_SITES` says why.

`CHISEL_INLINE_STRICT=1` holds the members to every write of the program instead: a write through
a reference nothing types reaches any object, and a prototype or a constructor taken off one, any
class's. chisel's inference narrows what such a write's object and key may be by the declarations
(`inline::Program`).

An ordinary class's `this.m(…)` is inlined too, under a rule of its own: no write anywhere spells
`m`.

### Inlining

`recv.m(args)` on a known instance becomes the method's body. A known instance is `new C(...)`,
`this` in `C`'s methods, a binding, a result, a field or an array's elements declared exactly `C`, a
local a fixpoint proves holds one, or the result of a method or a function that builds one.

The body may be:

- a straight line;
- branches and early returns (`if`, a `switch` whose cases return), made one expression of `?:` and
  `,` from the first statement that holds a `return`. An `if` that returns on one side takes the
  code after it on the other, so nothing is written twice; a `switch` is a chain of `===` tests in
  its cases' order;
- loops and other statements before the first `return`, where the call starts its statement.

A body with a closure, `arguments`, `super`, a private name, `delete`, `var`, a label, `yield` or
`await`, or one that recurses, stays a call. A test the arguments decide (their kinds, literals
compared) takes its branch only: `Quat.fromEuler(x, y, z)` is its default order's case.

The order of evaluation is the call's:

- The receiver and each argument are evaluated once, in order, the receiver first. One that is not
  inert (a literal, `this`, a binding nothing can change meanwhile) goes into a temp: a `const`
  before the statement, where everything the statement evaluates before it is inert, else a `let`
  assigned in a comma expression at the call's place (a loop's test, a branch of `?:`).
- A parameter read once, as the first thing its body evaluates, takes its argument in place.
- Defaults run after every argument, as in JS.
- A receiver that may be null throws where the call looked the method up: the body's first effect
  is a read of its field, or the inlined code reads the method's name off it first.

Getters, static members and top-level functions whose binding never changes (where they concern a
typed class: `fromArray`, an author's `dir(a, b)`) follow the same rules; setters do not.

The **`*Like` helpers** are recognised by form, `(p) => p.F ?? p[N]`. On a known instance with a
field `F` a call folds to `p.F`, on an array literal to `p[N]`; on anything else (a tuple held in a
variable, a `Float32Array`) it stays the call, which computes what it did.

Inlining runs before the tree-shaking, so a method no call reaches any more is dropped from the
bundle.

### Scalar replacement

A `const` / `let` initialised with `new C(...)` (or a `?:` of two, an array literal, a sealed tuple's
`.slice()`) is never built when chisel can model its constructor at that site and its object does
not escape. The constructor is run on what is known of its arguments. An `if` the arguments do not
decide is two paths where its values are small; the fields are then `let`s assigned on each, as for
a `?:` whose sides build the object unlike each other.

Then:

- its fields are locals, and a write to one (an element's by a constant index too) is a local's
  assignment;
- `v = new C(...)` assigns the locals, under any control flow, in a switch case's statements too;
- another name for it (`const e = d`) is the same object;
- an escape later in the block (passed to a call not inlined, returned, thrown, stored, captured by
  a closure, a member that is no field) builds the object once, there, from the locals, and it is
  the object from then on.

An object read once for a field (`m.transformDirection(d).y`) is that field's value, and an array
read once by index is its element: `p.mul(m).m[8]` is four products. An object one of chisel's own
temps holds in an expression (a receiver or an argument of a body inlined where no statement can
come before it: after a call, in a branch of `?:`), assigned once and read only for its fields in
that comma expression, is its fields too: `let`s assigned where it was built.

A module-level `const` array literal only ever read or written by a constant index, measured or
copied is *sealed*: `IDENTITY.slice()` is its sixteen constants, so `new Mat4()` builds nothing and
`a.mul(b).mul(c)` builds one array, the result's.

### Size

A site is as big as what it adds once expanded (a trial pass inlines everything and counts):

| size | where it is inlined |
|---|---|
| up to 40 nodes (`Vec3.add` is 21, `cross` 40) | everywhere |
| up to 120 | only where an object dissolves thanks to it |
| more (`Mat4.mul`: 354) | only where two do, at the start of its statement, at no more than two such sites per method (the links of one chain count once) |

On a real game (drift) the code grows 2.4 % in brotli over no inlining, its bytecode 2.6 % (2.5 %
in brotli).

### Results and correctness

On the vector benchmarks (1,000 bodies pulled toward a point; chains of `cross` / `add` /
`normalize`) the code runs 2.4–4.2x faster on QuickJS and on node without its JIT, and the chains
allocate nothing. So do rotations built with `fromAxisAngle` / `normalize`, and matrix chains.

The result is **bit-identical** on every engine: the same expressions are substituted, never
reassociated. `tests/inline.rs` runs each program with the pass and without, readable and minified,
on node: among them randomized values through every inlined method of the SDK's math, and through
the branches, loops, aliases and `Mat4` chains.

An inlined body keeps its spans: a position in it (the bytecode's debug section, the text's source
map) is the method's line, in the caller's frame. TypeScript's declarations are trusted as the
engine's hints trust them: a declared `Vec3` is taken to hold one, an `f64[]`'s elements to be
numbers (or undefined past its end). The bindings that stay objects keep their class hints.

`CHISEL_INLINE_LOG` reports what the pass did, `CHISEL_INLINE_SITES` each call kept and each object
left, with its code ([debugging.md](debugging.md)).

### What the engine is told

A local that stands for an `f64` field of an object written out is named by its class's place
(`inline::field_local`), and the engine's table lists those classes (`TypeTable::field_locals`).
The engine types the local as the field was, and converts a value written to it as the field's
write did. Without it the object's removal took the field's type with it: `new Vec3(0, 0, 1)` left
three integers, and every operation after them was generic (a ray tracer's main function: 108
generic arithmetic instructions, 3 with it). `crates/chisel-tsundere/tests/bytecode.rs` holds the
whole chain to it, from the source to the bytecode.

## Getters read on `this`

```ts
class Brain {
  get body() { return this.node.get(Body) }
  get lostFor() { return Sim.time - this.lastSeen }
  step(dt) { if (this.lostFor > 3) this.body.stop() }   // (Sim.time - this.lastSeen) > 3, this.node.get(Body).stop()
}
```

A class reaches what it is made of through getters, read on `this` all over its code, each read a
call. A read `this.g` in a class's instance code (its methods and accessors, its constructor, its
fields' values, the arrows in them) is replaced by the getter's expression when:

- the getter is `get g() { return E }`, with no `super`, no `arguments`, and at most 40 nodes;
- nothing else can answer the read: no other class of the chain above has a member named `g` (a
  field there is the instance's own property), none below has one (an override), none of them has a
  member under a computed key, the chain above ends at a class that extends nothing, and every class
  below is a declaration (not a class expression, not a mixin's).

What `E` reads on `this` is written out in turn. A use that is no plain read stays as written:
`this.g()` (which passes `this` to the function the getter returns), `this.g++`, `delete this.g`,
and a pattern's target. A getter with an effect still runs once per read, where the read is.

One thing is taken from the declarations, not proved: that a class's accessors are the ones its
declaration has. A program that redefines one at run time (`Object.defineProperty` on a prototype or
an instance) is not seen.

The pass runs before the aspects pass, which then reads what it wrote out: `this.node.get(Body)`
of a getter becomes `this.node.body` ([aspects.md](aspects.md)). On the LeCodes SDK a read of a
neighbour inside a method (`this.body.intent`, the getter a lookup by class) takes 3 ns on the
tsundere interpreter with this pass and the aspects pass, 10 with the getter still called, and 21
with the getter written out and the lookup still a call. fps-demo has 502 such reads written out,
for 0.4 % more code.

`CHISEL_INLINE_OFF=getters` turns the pass off; `CHISEL_GETTERS_LOG=1` prints its counts.

## Date chains

```ts
date(x).add(1, "day").format(p)   // formatImpl(toMs(x) + 86400000, p)
```

A `date()` value is one number, its epoch milliseconds, and a chain of them is fused by role (the
vocabulary's `fusion.date`, `fusion.rs`):

- the roots are the `date(...)` factory, or a typed local;
- `add` / `subtract` of a linear unit (ms to week) become arithmetic on the milliseconds;
- the scalar terminals (`diff`, `valueOf`, `unix`, `isBefore`, …) allocate nothing;
- the terminals that make a value, `format` / `timeAgo`, lower to the SDK's module-private
  `formatImpl` / `timeAgoImpl(ms, …)`;
- a linear chain that escapes rebuilds exactly one wrapper, `new DateValue(ms)`.

Calendar units (`month`, `year`) and the local time zone's `startOf` / `endOf` have no closed form,
so those chains stay calls. The pass runs only when the SDK's date module declares the helpers it
lowers to.
