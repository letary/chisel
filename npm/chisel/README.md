# @letary/chisel

The platform-binary resolver for [chisel](https://github.com/letary/chisel), a bundler written in
Rust on SWC for TypeScript apps on an SDK of classes injected as globals.

Installing this package pulls the binary for your OS/arch via an optional
`@letary/chisel-<platform>` dependency (the same per-platform mechanism esbuild uses), so there's no
postinstall download.

```js
const { binaryPath } = require("@letary/chisel")
const bin = binaryPath() // absolute path to the chisel binary, or null if this platform isn't supported
```

The binary reads one JSON request on stdin and writes one JSON answer on stdout:
[the request and the answer](https://github.com/letary/chisel/blob/main/docs/contract.md).
