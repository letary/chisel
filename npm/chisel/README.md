# @letary/chisel

[chisel](https://github.com/letary/chisel), a TypeScript bundler written in Rust on SWC, for apps on
an SDK of classes injected as globals.

```js
import { compile } from "@letary/chisel"

const { code, error } = await compile({
  files: { "/main.ts": "console.log(1 + 2)" },
  entry: "/main.ts",
  minify: true,
})
// code: "console.log(3);"
```

- **`compile(request, { binary? })`** sends one request to the binary and resolves with its answer.
  A build that fails is an answer with `error` set; `compile` rejects only when chisel gives no
  answer (no binary, a request it cannot read, a crash). `binary` runs another binary than this
  platform's.
- **`binaryPath()`** is the absolute path of this platform's binary, or `null` when none is installed.
- **`npx chisel < request.json`** runs the binary from the command line: the request as JSON on
  stdin, the answer on stdout.

The package's types list every field of the request and of the answer; what each does:
[the request and the answer](https://github.com/letary/chisel/blob/main/docs/contract.md).

Installing the package pulls the binary for your OS and architecture through an optional
`@letary/chisel-<platform>` dependency, the mechanism esbuild uses, so there is no postinstall
download.
