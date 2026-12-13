// The chisel binary for the current platform, and `compile`, one request to it. The binary ships in
// one of the optional `@<scope>/chisel-<platform>` packages (esbuild-style: each has `os`/`cpu`
// filters, so npm installs only the matching one). The request and the answer: docs/contract.md.
const { join, dirname } = require("node:path")
const { existsSync } = require("node:fs")
const { spawn } = require("node:child_process")

const SCOPE = "@letary" // keep in sync with scripts/npm-publish.mjs

/** The most an answer may be: a larger one is a failure, so a runaway build cannot fill memory. */
const MAX_ANSWER = 256 * 1024 * 1024

/** Absolute path to the chisel binary for this platform, or null if unsupported / not installed. */
function binaryPath() {
  const key = `${process.platform}-${process.arch}` // e.g. "darwin-arm64", "linux-x64", "win32-x64"
  const bin = process.platform === "win32" ? "chisel.exe" : "chisel"
  try {
    const pkgDir = dirname(require.resolve(`${SCOPE}/chisel-${key}/package.json`))
    const p = join(pkgDir, bin)
    return existsSync(p) ? p : null
  } catch {
    return null
  }
}

/**
 * One request to the chisel binary, answered. A build that fails is an answer, with `error` set; a
 * run that gives no answer rejects: no binary, a request chisel cannot read (exit code 2), a crash,
 * an answer over 256 MB. The binary runs as a process of its own, so the caller's event loop goes
 * on, and several compiles run side by side.
 */
function compile(request, options = {}) {
  const binary = options.binary ?? binaryPath()
  if (!binary) {
    return Promise.reject(new Error(`chisel: no binary for ${process.platform}-${process.arch}: install @letary/chisel with its optional dependencies, or pass { binary }`))
  }
  return new Promise((resolve, reject) => {
    const out = []
    const err = []
    let size = 0
    let failure = null
    let settled = false
    const settle = (f) => {
      if (settled) return
      settled = true
      f()
    }
    const child = spawn(binary, [], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true })
    const take = (into) => (chunk) => {
      size += chunk.length
      if (size <= MAX_ANSWER) {
        into.push(chunk)
      } else if (!failure) {
        failure = new Error("chisel: its answer is over 256 MB")
        child.kill()
      }
    }
    child.stdout.on("data", take(out))
    child.stderr.on("data", take(err))
    // A chisel that exits before it has read the request (a crash, a missing library) closes the
    // pipe: the exit status and stderr say why, the EPIPE adds nothing.
    child.stdin.on("error", () => {})
    child.on("error", (e) => settle(() => reject(new Error(`chisel: ${e.message}`))))
    child.on("close", (status) => settle(() => {
      if (failure) return reject(failure)
      const stdout = Buffer.concat(out).toString("utf8")
      let answer = null
      try {
        answer = JSON.parse(stdout)
      } catch {
        // no answer: what stderr says
      }
      if (answer && (status === 0 || status === 1)) return resolve(answer)
      if (answer && status === 2) return reject(new Error(`chisel: ${answer.error ?? "bad request"}`))
      const stderr = Buffer.concat(err).toString("utf8").trim()
      reject(new Error(`chisel exited with ${status}: ${stderr || stdout.slice(0, 200) || "no answer"}`))
    }))
    child.stdin.end(JSON.stringify(request))
  })
}

module.exports = { binaryPath, compile }
