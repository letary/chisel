// The declared number types `f64` and `i32`, exposed to user code as globals (types and functions).
//
// For TypeScript both are `number`, so a program that declares them type-checks and runs as any
// other. The tsundere engine reads them: a variable, a parameter or a function's result declared
// `f64` / `i32` is compiled to unchecked number instructions (a double, an int32), after the
// engine has checked every flow into it — a literal, arithmetic on typed values, another typed
// place, or a gate. The rules (a typed function is declared at the module's top level and only
// called by name, `i32 + i32` is an `f64` unless written `i32(a + b)`, ...) are the engine's; a
// build reports a break of them as an error at its place (chisel checks the modules), and a type
// the bundle's minifier no longer bears out is dropped, never an error. chisel knows these names
// through the vocabulary (`chisel.ts`, `types`).
//
// The gates are what a value of any other kind enters typed code through: `f64(x)` is `+x`,
// `i32(x)` is `x | 0` (ToInt32: wraps, truncates, NaN is 0) — here, in a browser and on every
// engine; the tsundere engine compiles a call of one to the conversion itself. Keep them function
// declarations with this one statement: the engine recognises a gate by its form.

/** A double. For TypeScript, a `number`; typed code holds it as a double, unchecked. */
export type f64 = number
/** An int32. For TypeScript, a `number`; typed code holds it as an int32, unchecked. */
export type i32 = number

/** `x` as an `f64`: `+x`, the gate into typed code for any other value. */
export function f64(x: number): number { return +x }

/** `x` as an `i32`: `x | 0` (ToInt32), the gate into typed code for any other value. */
export function i32(x: number): number { return x | 0 }

// A typed field: `x: f64 = 0` on a field of any class. The tsundere engine keeps its contract
// (every store converts, a read off a value the program says is probably an instance is an
// unchecked number behind a guard), and chisel inlines the methods of a class with such fields (or
// with `f64[]` fields, or fields of another such class) and replaces its objects that do not
// escape by their fields. A typed field has an initialiser (an error of the build at its place
// without one); a constructor that assigns the field on every path makes it no extra store.
//
// A value type: `class Vec3 implements Struct { x: f64 = 0; ... }`. For TypeScript an ordinary
// class (the marker is an empty interface). The marker says one thing: a field declared with the
// class, in any class, holds a VALUE its object owns (see "Owned values" below). Its fields are
// `f64` / `i32` or values of other value types (`class Ray implements Struct { origin: Vec3; dir:
// Vec3 }`); a class with any other field (`Mat4`'s `f64[]`) is no value type. chisel knows the name
// through the vocabulary (`chisel.ts`, `types.struct`).

/** The marker of a value type (see above): `class V implements Struct`. Its fields are `f64` / `i32`,
 *  or values of other value types (`class Ray implements Struct { origin: Vec3; dir: Vec3 }`). */
export interface Struct {}

// Owned values. A class field declared with a value type as its type (`pos: Vec3`, in any class)
// is a VALUE its object owns, not a reference: a read of it is a copy (`const p = ship.pos` changes
// nothing in the ship when `p` changes), a write through the owner is the owner's
// (`ship.pos.x += 1`, `ship.pos.set(1, 2, 3)`), an assignment copies the components in
// (`ship.pos = p`, `ship.pos = [1, 2, 3]`). chisel lays the value out as the owner's own numbers;
// `JSON.stringify` gives the nested shape. A field stays a reference when it is optional, nullable,
// a union or an array, when its name starts with `_`, or when it is declared `Shared<T>` below.
// chisel knows the name through the vocabulary (`chisel.ts`, `types.shared`).

/** A field of a value type's type that holds a REFERENCE the author shares (see above): for
 *  TypeScript it is `T`. `target: Shared<Vec3>` keeps the object assigned to it. */
export type Shared<T> = T
