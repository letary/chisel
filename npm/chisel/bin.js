#!/usr/bin/env node
// `npx chisel < request.json`: the binary for this platform, on this process's stdin, stdout and
// stderr, with its exit code.
const { spawnSync } = require("node:child_process")
const { binaryPath } = require("./index.js")

const binary = binaryPath()
if (!binary) {
  console.error(`chisel: no binary for ${process.platform}-${process.arch}: install @letary/chisel with its optional dependencies`)
  process.exit(2)
}
const run = spawnSync(binary, process.argv.slice(2), { stdio: "inherit", windowsHide: true })
if (run.error) {
  console.error(`chisel: ${run.error.message}`)
  process.exit(2)
}
process.exit(run.status ?? 2)
