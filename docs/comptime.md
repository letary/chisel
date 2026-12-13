# Compile-time evaluation (`comptime`)

```ts
export const hexColor = comptime((s: string): Color => parseHex(s))   // a declaration
hexColor("#ff0000")        // every argument constant: evaluated at build, the call is its value
hexColor(userInput)        // an ordinary call at run time, nothing said
const sinTable = comptime(() => buildSinTable(256))()                 // immediate: must evaluate
```

The SDK exports `comptime`, which is the identity at run time (`comptime(f)` is `f`); the vocabulary
names it (`comptime.function`). chisel evaluates at build what it marks, and nothing else: no pure
call is folded on its own, since the author vouches for what is marked (`comptime.rs`).

## What is evaluated

**Declarations** are `const g = comptime(f)`, a module's or a local one, and a property
`p: comptime(f)` of a module's object literal (`Color.toPackedRgb`). A call of one is evaluated when
every argument is a constant:

- a literal (not a bigint, not a regular expression), a template literal;
- an array or object literal of constants;
- a `const` binding of a constant or of an evaluated call, an enum member;
- `Math.PI` and the other constants of `Math` and `Number`;
- an operator over constants.

A chain on such a call (`curve(0.3).fade(0.15)`) is one evaluation when its links' arguments are
constant too, and runs at run time whole when one is not: a part of a chain is never folded.

**The immediate form**, `comptime(() => …)()`, must evaluate: if it fails for any reason, that is an
error of the build.

## What a value may be

- numbers (NaN, -0 and the infinities exactly), strings, booleans, `null`, `undefined`;
- arrays, plain objects, typed arrays and `ArrayBuffer`s;
- an instance of a typed class that `new C(f0, f1, …)` builds again from its fields
  (`inline::rebuildable`);
- an instance of any class with a method keyed by `comptime.emit`, which returns the plain data
  written in its place (the particle builders give their `{ _data }`).

Anything else (a function, a symbol, a cycle, an instance of another class) is an error at the call
that says which and where in the value.

A primitive is written in place. Any other value is held by one module-level `const`, one per
distinct value of a module, which the program must not change.

A value longer than `max(small, growth × the call)` (1 KB, 8×) is refused for a declaration, with a
diagnostic, and the call stays; the immediate form takes up to `maxBytes` (1 MB). An emitted value
bound to a variable whose methods the program calls or whose other members it reads, or any value
bound to one whose members it writes, stays a call: the chain goes on through the binding.

## Errors and the world

What the code throws is an error of the build at the call, with the message and where it was thrown
in its module, so a builder that validates reports at build.

At build there is no world:

- no host: a global the build does not have, or a module that touches one as it loads, is named in
  the error;
- no clock, no randomness, no time zone: `Math.random`, `Date.now`, `new Date()` without arguments or
  of local time, the local-time methods and `performance.now` throw where they are reached.

Each evaluation has limits: wall time (`timeMs`, 2 s) and memory (`memoryMb`, 512 MB).

## The request's `comptime`

```json
"comptime": { "evaluate": true, "timeMs": 2000, "memoryMb": 512, "growth": 8, "small": 1024, "maxBytes": 1048576 }
```

These are the defaults. Only a chisel with the engine evaluates; the wrappers go either way.

## How it runs

The pass builds one program: the linker's own tree-shaking from the expressions as roots, with every
module taken as free of side effects (what a module's top level does beyond the declarations the
expressions need does not run). It sits between a prelude that removes the world and a runtime that
lowers each value to data, and its loops and functions count their steps for the limits.

The evaluator is a hook, `Hooks::comptime`: [crates/chisel-tsundere](../crates/chisel-tsundere/README.md)
runs the program with the engine, each expression in a fresh context, and reads the value out with
one walk. Identical expressions are evaluated once a build, and a call in code that does not ship is
not evaluated. Without the hook nothing is evaluated: the wrappers go (`comptime(f)` is `f`, a
`[comptime.emit]` method goes), and the same program computes at run time.

The pass runs after the identities are unified, and before the inlining and the tree-shaking: a
folded typed-class instance can dissolve, and a function all of whose calls folded is dropped with
what only it needed.

`CHISEL_COMPTIME_LOG` reports each call, folded or kept and why ([debugging.md](debugging.md)).

## The particle curves

The particle curves (`curve()` / `colorCurve()`) are declarations of the SDK: a constant chain is its
payload in the bundle, `{ _data: new Float32Array([…]) }`. The builders validate as they go (a stop
outside 0..1 or out of order, more than 8 stops, `.from()` after a stop, an unknown mode, a color
that is none), so such a constant chain is an error of the build at its place, and any other throws
where it runs.
