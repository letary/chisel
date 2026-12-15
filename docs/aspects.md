# Aspects

An SDK with attachable classes (components a node carries, systems a scene carries) keeps each
instance twice on its host: in a store by its class (`node.get(Body)`), and as a property under the
class's accessor name (`static aspect = "body"`, so `node.body`). Every frame it calls each
instance's update methods.

The pass (`aspects.rs`) knows these classes as a whole: it runs once the identities are unified,
when every class of the program is in view. The names it keys on are the vocabulary's `aspects`
group: the base class, the lookups, the host fields, the store, the update methods and the static
fields their loops go in.

## Lookups

```ts
this.node.get(Body)      // this.node.body
n.get(Body)              // (n._aspects !== void 0 ? n.body : n.get(Body))
n.has(Shape)             // (n._aspects !== void 0 && n.shape !== void 0 && n.shape.constructor === Shape ? true : n.has(Shape))
```

`R.get(C)` / `R.has(C)` of an aspect class `C` with a literal accessor name becomes the property,
behind the tests that make the property the store's answer; where a test fails, the call is made.

- **The receiver must be a host.** `this.node` / `this.scene` in an aspect's own code is one. A
  binding (`n`, `bot.node`) is tested by the field only hosts have, `n._aspects !== void 0`, so a
  `Map` keyed by classes still answers itself. Any other receiver stays the call.
- **The property must be the class's.** It is when no other aspect class has the name. A class that
  something extends shares its name with its subclasses, and is tested by the instance's class:
  `n.body.constructor === Body`.

## Loops

The SDK ticks a phase class by class. For each aspect class that declares an update method, the pass
leaves the class's loop beside it:

```js
static _tickUpdate = [this.prototype.update, function (items, n, dt) { … }]
```

It is the SDK's generic loop with the method's body in place of the call (`this` written as the
loop's instance, a `return` as the next turn). The SDK uses it while the class's method is the one
named beside it, so an override, or a prototype changed at run time, ticks through the generic loop.

A body that cannot move (`arguments`, a `var`, a declaration of a function or a class, more than
600 nodes, more than one parameter, a `super` that is not the call below) is called from the loop,
which still meets one class. A class the SDK attaches one of (a system) gets no loop.

**`super.update(dt)`**, as a statement of the method, is the parent's method written in its place
(the nearest class above that declares it), when that one can move too and names no private
member; its own `super` call the same, up to four classes:

```js
up0: { let dt$up0 = dt; /* the parent's body: `this` the loop's instance, a `return` a `break up0` */ }
```

The loop then says how many classes up it reaches, `[method, loop, 1]`, and the SDK uses it only
while each of those methods is the one its class's own loop was made from (a prototype patched or
re-parented at run time: the generic loop, which calls what is there).

**A class that inherits its update method** and has typed fields gets a loop of its own, the same
code: its instances have another layout than the parent's, and an engine proves a field's guard
for one layout at a site. Not when the method names a private member (the class cannot hold that
code).

Both are for an SDK whose vocabulary is schema 6 or newer (it names no `skip`): an older one does
not read the third element.

## Measured

On the LeCodes SDK, 400 nodes of four aspects each, x64, ns:

| | tsundere interpreter | V8 |
|---|--:|--:|
| one `update` | 34.6 → 13.8 | 2.5 → 1.7 |
| a neighbour read through a getter (`get body() { return this.node.get(Body) }`) | 53 → 30 | 6 → 2 |

In a game (fps-demo: 71 aspect classes) 156 of 163 lookups are rewritten (the getters written out by
[the getters pass](fuse.md#getters-read-on-this) bring 62 of them into view), and 20 classes get a
loop, 19 of them with the body written in.

`CHISEL_ASPECTS_LOG=1` prints the counts.
