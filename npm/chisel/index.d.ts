// The request and the answer of the chisel binary. Every field: docs/contract.md in the repository,
// https://github.com/letary/chisel/blob/main/docs/contract.md. The fields of `CompileRequest` and
// `CompileAnswer` are checked against the binary's (crates/chisel-cli/tests/npm.rs).

/** Absolute path to the chisel binary for this platform, or null when none is installed for it. */
export function binaryPath(): string | null

/**
 * One request to the chisel binary, answered. A build that fails is an answer, with `error` set; a
 * run that gives no answer rejects: no binary, a request chisel cannot read, a crash, an answer over
 * 256 MB.
 */
export function compile(request: CompileRequest, options?: CompileOptions): Promise<CompileAnswer>

export interface CompileOptions {
  /** The binary to run. Default: `binaryPath()`. */
  binary?: string
}

export interface CompileRequest {
  /** Path → source. Paths are absolute (`/main.ts`); relative imports resolve against them. */
  files: Record<string, string>
  /** The entry module, a key of `files`. Required unless `scan`. */
  entry?: string
  /** Modules whose every export is a global that code uses without an import (esbuild's `inject:`). */
  inject?: string[]
  /** Default `"esm"`; `"iife"` is a script that runs itself. */
  format?: "esm" | "iife"
  /** The SWC minifier: compress, and mangle the top level. */
  minify?: boolean
  /** A v3 source map in the answer's `map`. */
  sourcemap?: boolean
  /** A free identifier a key names becomes the value, parsed as a number (esbuild's `define:`). */
  define?: Record<string, string>
  /** Asset path → URL, for `import x from "./x.png"` and the SDK's asset macro. */
  assets?: Record<string, string>
  /** Instance-method names the host calls by name: kept on every class that defines them. A `*` at the end is a prefix. */
  keep?: string[]
  /** The imports the client resolves itself: importer → specifier as written → the key in `files`. */
  resolved?: Record<string, Record<string, string>>
  /** Typed classes inlined, getters on `this` written out, `date()` chains fused. Default false. */
  fuse?: boolean
  /** Owned values: a field of a value type is its owner's numbers. Default true. */
  values?: boolean
  /** The compile-time evaluation's switch and limits. */
  comptime?: ComptimeOptions
  /** The host's bridges, for `import { f } from "host:<bridge>"`. */
  host?: HostTable
  /** The SDK's reactive UI desugaring. Needs `vocab`. */
  reactive_ui?: boolean
  /** The SDK's UI factory calls lowered to its raw builders. Needs `vocab`. */
  flatten_ui?: boolean
  /** The SDK's vocabulary manifest: the names its passes key on. */
  vocab?: Vocabulary
  /** Name tables and key gates: what a string selects at run time. */
  names?: Names
  /** `number` declarations handed to the bytecode engine as hints. Default false. */
  number_hints?: boolean
  /** No bundle: each module's imports, in the answer's `scan`. */
  scan?: boolean
  /** The bundle's bytecode file too, in the answer's `bytecode`. Only the binary with the bytecode back end. Default false. */
  bytecode?: boolean
}

export interface ComptimeOptions {
  /** Default true. */
  evaluate?: boolean
  /** Wall time of one evaluation, ms. Default 2000. */
  timeMs?: number
  /** Memory one evaluation may take, MB. Default 512. */
  memoryMb?: number
  /** A declaration's value is refused when longer than `growth` × the call and than `small` bytes. Defaults 8 and 1024. */
  growth?: number
  small?: number
  /** The hard cap of a value's text, bytes. Default 1048576. */
  maxBytes?: number
}

export interface HostTable {
  /** Each bridge by its name, the `<name>` of `host:<name>`. */
  bridges?: Record<string, HostBridge>
  /** A member read by name on a bridge's global is that member's import. */
  compat?: boolean
}

export interface HostBridge {
  /** The global object a JS host installs for the bridge. */
  global: string
  /** The lowest level of the bridge a host the build targets has. Default 0. */
  min?: number
  members?: Record<string, HostMember>
}

export interface HostMember {
  /** The level the member came in. Default 1. */
  since?: number
  /** A host may lack it, whatever its level. */
  optional?: boolean
  /** A data property, read on the global on every access: never an import. */
  property?: boolean
  /** `i8` `u8` `i16` `u16` `i32` `u32` `i64` `u64` `f32` `f64` `bool` `string`, a typed array or `ArrayBuffer` by its JS name, `function`, `any`, `rest`; `?` after one, a value that may be missing. */
  params?: string[]
  /** As a parameter's, or `void`. */
  result?: string
  /** Report its calls' constant arguments in the answer's `host`. */
  args?: boolean
}

/** The SDK's vocabulary manifest; its groups: docs/contract.md. */
export interface Vocabulary {
  schema: number
  [group: string]: unknown
}

export interface Names {
  tables?: { module: string, name: string }[]
  gates?: { module: string, name: string, key: string, otherwise: string }[]
}

export interface CompileAnswer {
  /** The bundle; `""` when the build fails, and in scan mode. */
  code: string
  /** The source map, as JSON text, with `sourcemap`. */
  map?: string
  /** What is no error, as text: `path:line:col: message` each. */
  diagnostics: string[]
  /** The failure, as text: one message a line. */
  error?: string
  /** `error`, structured. */
  errors?: Problem[]
  /** `diagnostics`, structured. */
  warnings?: Problem[]
  /** The modules the bundle is made of, in the order of their code in it. */
  modules?: { path: string, json?: true }[]
  /** What the bundle uses of each host bridge. */
  host?: Record<string, HostUse>
  /** In scan mode, each module's imports. */
  scan?: Record<string, ScanModule>
  /** The bytecode file, base64, with `bytecode`. */
  bytecode?: string
}

export interface Problem {
  path?: string
  /** From 1, of the module as written. */
  line?: number
  /** From 1, in characters. */
  col?: number
  message: string
  kind?: "syntax" | "host-unknown-member"
}

export interface HostUse {
  /** The members the bundle imports. */
  imports: string[]
  /** The bundle also reads the bridge's global itself. */
  global?: true
  /** For each member marked `args`: the distinct lists of constant arguments it is called with. */
  args?: Record<string, { calls: (string | number | boolean | null)[][], dynamic?: true }>
}

export interface ScanModule {
  /** The resolved paths of the modules it imports or re-exports from. */
  imports: string[]
  hasExports: boolean
  /** Why it does not parse. */
  error?: string
}
