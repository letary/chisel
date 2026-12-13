# chisel

[![npm version](https://img.shields.io/npm/v/%40letary%2Fchisel)](https://www.npmjs.com/package/@letary/chisel)

chisel is a TypeScript bundler written in Rust on [SWC](https://swc.rs). It is built for apps on an
SDK of classes delivered as injected globals, like the LeCodes SDK. Besides bundling, it drops the
class methods an app does not use, turns math classes into plain arithmetic, and can compile the
bundle to [tsundere](https://github.com/letary/tsundere) bytecode.

## Features

**Unused methods are dropped.** A general bundler keeps a class whole once one of its methods is
used; chisel keeps only the methods the app calls. Minified, against a TypeScript 3D / 2D engine SDK:

| entry | esbuild | chisel |
|---|--:|--:|
| `Mat4.perspective(...)` | 15.4 KB | **0.7 KB** |
| `new Vec3().add(...)` | 5.3 KB | **0.4 KB** |
| `Quat.fromEuler(...)` | 9.7 KB | **1.2 KB** |
| `Mesh.box({size:1})` | 35.0 KB | **11.7 KB** |
| `Sprite` (tiny 2D) | 12.8 KB | **4.6 KB** |

**Math classes become arithmetic** (`"fuse": true`). A class with `f64` / `i32` fields has its
methods inlined, and an object that does not escape becomes local numbers:

```ts
const d = a.add(b).scale(s).dot(c)   // no Vec3 is allocated
```

**Fields hold values.** A field whose class says `implements Struct` is part of its owner, and
reading it gives a copy:

```ts
class Ship { pos = new Vec3() }
const p = ship.pos                   // a copy: changing p does not move the ship
```

**Compile-time evaluation.** A call marked `comptime` with constant arguments is computed at build:

```ts
const hexColor = comptime((s: string) => parseHex(s))
hexColor("#ff0000")                  // the bundle holds the color itself
```

**Host functions as imports.** A native host's functions are imported like a module's, and a check
for a function every target host has is removed:

```ts
import { setPosition } from "host:gl"
```

The SDK's components and UI get passes of their own: [aspects](docs/aspects.md) and
[UI rewrites](docs/ui.md).

## Install

```sh
npm i @letary/chisel
```

npm installs the prebuilt binary for your platform: macOS, Linux or Windows, x64 or arm64.

## Use

chisel is a command-line binary: it reads a JSON request on stdin and writes the bundle as JSON on
stdout. From Node:

```js
const { spawnSync } = require("node:child_process")
const { binaryPath } = require("@letary/chisel")

const request = {
  files: {
    "/main.ts": `import { greet } from "./greet"\ngreet("world")`,
    "/greet.ts": `export function greet(name: string) { console.log("hello, " + name) }`,
  },
  entry: "/main.ts",
  minify: true,
}

const out = spawnSync(binaryPath(), [], { input: JSON.stringify(request), encoding: "utf8" })
const { code, error } = JSON.parse(out.stdout)
// code: 'console.log("hello, world");'
```

`code` is the bundle, and `error` is set when the build fails. Every option of the request and every
field of the answer: [docs/contract.md](docs/contract.md).

## Build from source

```sh
cd crates/chisel-tsundere && cargo build --release   # the binary npm ships, with the bytecode back end
cargo build --release                                # at the root: chisel without the back end
```

## Documentation

- [How it works](docs/how-it-works.md): modules, tree-shaking, minification
- [The request and the answer](docs/contract.md)
- [Typed classes, getters, date chains](docs/fuse.md)
- [Owned values](docs/owned-values.md)
- [Compile-time evaluation](docs/comptime.md)
- [Host imports](docs/host-imports.md)
- [Aspects](docs/aspects.md)
- [UI rewrites](docs/ui.md)
- [Debugging](docs/debugging.md)
- [Tests](docs/testing.md)
- [The bytecode back end](crates/chisel-tsundere/README.md)
