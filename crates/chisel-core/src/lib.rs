//! chisel-core — a method-granular bundler for TypeScript SDK-as-globals projects.
//!
//! Pipeline (built up across milestones): parse → graph → inject → resolve-types →
//! struct inlining and chain fusion → method-DCE → link → emit. M0 wires parse → strip → codegen for a single
//! entry file so the toolchain is proven end to end.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use swc_core::common::{Globals, GLOBALS};

pub mod aspects;
pub mod comptime;
pub mod emit;
pub mod flatten_ui;
pub mod fusion;
pub mod getters;
pub mod graph;
pub mod host;
pub mod infer;
pub mod inline;
pub mod link;
pub mod parse;
pub mod reactive_ui;
pub mod real_names;
pub mod resolve;
pub mod scan;
pub mod structs;
pub mod text_code;
pub mod tla;
pub mod types;
pub mod values;
pub mod vocab;

/// Output module format.
#[derive(Debug, Clone, Copy, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// ES module (what the platform ships).
    #[default]
    Esm,
    /// Self-running script that reads `_creator*` host primitives as free globals (local renderer).
    Iife,
}

/// Bundler input: an in-memory file map + an entrypoint.
#[derive(Debug, Deserialize)]
pub struct Input {
    /// path → source. Paths are absolute-ish (`/main.ts`); relative imports resolve against them.
    pub files: HashMap<String, String>,
    /// The entry path (must exist in `files`). Required unless `scan` is set.
    #[serde(default)]
    pub entry: String,
    /// Scan mode: no bundling — parse every JS/TS module in `files` and return `Output.scan`
    /// (resolved local imports + hasExports per file). All other options are ignored.
    #[serde(default)]
    pub scan: bool,
    /// Inject entries (esbuild `inject:` semantics): every export becomes an ambient global that
    /// user code may reference without importing. Usually the SDK's `inject.ts`.
    #[serde(default)]
    pub inject: Vec<String>,
    #[serde(default)]
    pub format: Format,
    #[serde(default)]
    pub minify: bool,
    /// Enable the value-type passes: struct classes' methods inlined and their objects replaced by
    /// their fields (`inline.rs`), date chains fused (`fusion.rs`). Off by default. (The calls an
    /// app marks `comptime` are evaluated whether or not, `comptime.rs`.)
    #[serde(default)]
    pub fuse: bool,
    /// Hand the engine the places declared `number` as hints (`types::Hint::Number`: a field of an
    /// ordinary class, a property of an object type, a variable, a parameter, a result), which it
    /// reads as numbers in arithmetic. Off by default: compiled by the engine's JIT such code
    /// runs about twice as fast, interpreted up to a quarter slower (each read is converted by an
    /// instruction of its own), so it is for a build whose hosts compile.
    #[serde(default)]
    pub number_hints: bool,
    /// Owned values (`values.rs`): a field declared with a struct class's type is a value its
    /// object owns (a read is a copy, a write through the owner the owner's). On by default; off
    /// (`false`) bundles the classes as written, references all.
    #[serde(default = "on")]
    pub values: bool,
    /// Asset path → URL map. `import x from './hero.png'` and `asset('./hero.png')` are resolved to
    /// the mapped URL (a compile-time string), mirroring the production loader. Unmapped paths fall
    /// back to the path itself (fine for local testing; the backend supplies real URLs).
    #[serde(default)]
    pub assets: HashMap<String, String>,
    /// Compile-time global substitutions (esbuild `define:` semantics). A free identifier matching a
    /// key is replaced by the value parsed as a numeric literal — e.g. `DEG2RAD` → `0.0174…`. Only
    /// numeric values are supported (all the SDK needs); non-numeric entries are ignored.
    #[serde(default)]
    pub define: HashMap<String, String>,
    /// Emit a source map (`Output.map`, standard JSON). `sources` are the original module paths; no
    /// `sourcesContent` is inlined (the editor already has the files). Fusion-synthesized nodes have
    /// no original span and map to their nearest real ancestor.
    #[serde(default)]
    pub sourcemap: bool,
    /// Instance-method names the host calls by name (so they have no in-bundle caller and would
    /// otherwise be tree-shaken). They're kept on any *reached* class that defines them. An entry
    /// ending in `*` is a prefix — e.g. `"_*"` keeps every underscore-prefixed method.
    #[serde(default)]
    pub keep: Vec<String>,
    /// Reactive-UI desugaring: memoize `.map` inside children bindings (`__uiMap`) and auto-wrap
    /// signal-reading text/style expressions in arrows (every part of a text; a container's
    /// template child becomes a reactive text). Keys on free references to the SDK's injected
    /// globals, so it only ever fires in user code. Off by default.
    #[serde(default)]
    pub reactive_ui: bool,
    /// Flatten literal array arguments of UI factory calls into variadic arguments
    /// (`UIColumn([a, b])` → `UIColumn(a, b)`) — the runtime flattens array arguments one level
    /// anyway, so this saves an array allocation per call site. Requires an SDK with variadic
    /// factory dispatch (`buildUI`). Off by default.
    #[serde(default)]
    pub flatten_ui: bool,
    /// The SDK's vocabulary manifest — every SDK name the passes key on (UI factories and builder
    /// methods, signal factories, the date names, the native owners' hooks, the asset macro) and
    /// chisel's own names it may rename (`f64` / `i32`, the struct marker, `Shared`, `comptime`).
    /// A group or field it omits takes the default, and absent, the defaults: no SDK's name (those
    /// passes key on nothing) and chisel's own names as spelled. A manifest of a schema this chisel
    /// does not read is a hard error; `reactive_ui` / `flatten_ui` without one too. Shape and
    /// rules: [`vocab::Vocab`].
    #[serde(default)]
    pub vocab: Option<serde_json::Value>,
    /// What a run-time string selects in the SDK: the name tables whose members are kept by string
    /// presence, and the functions gated on a property key ([`link::Names`]). Absent = none: every
    /// table bundles whole.
    #[serde(default)]
    pub names: Option<link::Names>,
    /// The compile-time evaluation's limits and switch ([`comptime::Options`]: `evaluate`,
    /// `timeMs`, `memoryMb`, `growth`, `small`, `maxBytes`). It evaluates only with an evaluator
    /// hooked in ([`Hooks::comptime`]); the wrappers are removed either way.
    #[serde(default)]
    pub comptime: comptime::Options,
    /// The host's bridges ([`host::Host`]): what `import { … } from "host:<bridge>"` names, each
    /// bridge's global, the minimum level the build targets, each member's level, whether it may be
    /// missing, and its signature; and the compatibility mode (`compat`), in which a member read on
    /// a bridge's global (`_creator.setPosition`) is that import. Absent: a host import is an error,
    /// and the globals are the code as written.
    #[serde(default)]
    pub host: Option<host::Host>,
}

fn on() -> bool {
    true
}

impl Default for Input {
    /// A bundle of nothing yet, with every option at its default (as the JSON protocol's are when a
    /// request leaves them out): `Input { files, entry, ..Default::default() }`.
    fn default() -> Input {
        Input {
            files: HashMap::new(),
            entry: String::new(),
            scan: false,
            inject: Vec::new(),
            format: Format::default(),
            minify: false,
            fuse: false,
            number_hints: false,
            values: true,
            assets: HashMap::new(),
            define: HashMap::new(),
            sourcemap: false,
            keep: Vec::new(),
            reactive_ui: false,
            flatten_ui: false,
            vocab: None,
            names: None,
            comptime: comptime::Options::default(),
            host: None,
        }
    }
}

/// Bundler output. `error` is `Some` on a hard failure (and `code` is empty).
#[derive(Debug, Serialize, Default)]
pub struct Output {
    pub code: String,
    /// Source map JSON (present only when `Input.sourcemap` was set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    /// The build's findings that are no error, each `path:line:col: message` where it has a place.
    pub diagnostics: Vec<String>,
    /// The failure: its messages one a line, each `path:line:col: message` where it has a place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `error`'s messages, structured ([`Problem`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<Problem>,
    /// `diagnostics`, structured.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Problem>,
    /// The modules the bundle is made of ([`BundledModule`]), in the order the linker put their code
    /// in it: the entry, the inject entries and every module they import, each once (a module whose
    /// code the tree-shaking dropped too: its text was read, and a change to it may change the
    /// bundle); not a module only types are imported from (never parsed: nothing of it is in the
    /// bundle). Empty when the build fails, and in scan mode.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<BundledModule>,
    /// With a `host` table, what the bundle uses of each bridge ([`host::Shipped`]): the members it
    /// imports (`imports`, by name, what ships after the tree-shaking), whether it also reads the
    /// bridge's global itself (`global`: a whole-bridge test, a data property, a read no import
    /// stands for), and the constant arguments of the calls of the members the table marks `args`
    /// (`args`, [`host::Args`]). A bridge the bundle does not use is not there. What a client tells
    /// a bundle's engines by, where the text names an import by its minified local.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub host: std::collections::BTreeMap<String, host::Shipped>,
    /// Scan-mode result (`Input.scan`): path → imports/hasExports per JS/TS module.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan: Option<HashMap<String, scan::ScanModule>>,
}

/// A module of a bundle ([`Output::modules`]): on the wire `{ path, json? }`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BundledModule {
    /// Its key in the file map (`Input.files`, or what the client's loader gave).
    pub path: String,
    /// A JSON module: the file's text is JSON, imported as its value (absent on the wire when
    /// false; a `.json` key whose text is a module is that module, not JSON).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub json: bool,
}

/// A message of the build, structured: where it is (a module's key in the file map, the line and
/// the column of the module as written, both 1-based, the column in characters as an editor shows
/// them) and what it says. A message of the build as a whole has no place. On the wire it is
/// `{ path?, line?, col?, message, kind? }`, `kind` what [`Problem::kind`] gives ([`ProblemKind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: Option<String>,
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub message: String,
}

/// What a [`Problem`] is, for a client that acts on one kind without reading the text. On the
/// wire, its name in kebab case (`"syntax"`, `"host-unknown-member"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum ProblemKind {
    /// A module's text does not parse (its TypeScript; a `.json` file's JSON): `syntax error:
    /// <the parser's message>`, at the place the parser stopped.
    Syntax,
    /// A warning: in the host table's compatibility mode, a member read on a bridge's global that
    /// the table does not name (one a plugin or a host shell registers at run time), left a read of
    /// the global when it runs (``host: unknown member: "x" of `_creator` (the bridge "gl") is not
    /// in the host's table: …``, [`host::UNKNOWN_MEMBER`]), at the read. A client that wants every
    /// member its own code reads in the table turns the ones in its files (by `path`) into errors.
    HostUnknownMember,
}

impl Problem {
    /// What the message is, by the label it starts with ([`parse::SYNTAX_ERROR`],
    /// [`host::UNKNOWN_MEMBER`]); `None` for a message with no label.
    pub fn kind(&self) -> Option<ProblemKind> {
        if self.message.starts_with(parse::SYNTAX_ERROR) {
            Some(ProblemKind::Syntax)
        } else if self.message.starts_with(host::UNKNOWN_MEMBER) {
            Some(ProblemKind::HostUnknownMember)
        } else {
            None
        }
    }
}

impl Serialize for Problem {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            path: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            line: Option<usize>,
            #[serde(skip_serializing_if = "Option::is_none")]
            col: Option<usize>,
            message: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            kind: Option<ProblemKind>,
        }
        Wire { path: self.path.as_deref(), line: self.line, col: self.col, message: &self.message, kind: self.kind() }.serialize(s)
    }
}

/// The messages of `text` (chisel's, the back end's: one a line, `path:line:col: message` where it
/// has a place, the path one of `paths`, the files' keys), structured. An indented line that names
/// no place goes on the message before it (a stack under a message); any other is a message with
/// no place.
pub fn problems<'p>(text: &str, paths: impl IntoIterator<Item = &'p str>) -> Vec<Problem> {
    let mut paths: Vec<&str> = paths.into_iter().collect();
    paths.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let place = |line: &str| -> Option<Problem> {
        paths.iter().find_map(|p| {
            let rest = line.strip_prefix(p)?.strip_prefix(':')?;
            let (l, rest) = rest.split_once(':')?;
            let (c, message) = rest.split_once(':')?;
            Some(Problem { path: Some(p.to_string()), line: Some(l.parse().ok()?), col: Some(c.parse().ok()?), message: message.trim_start().to_string() })
        })
    };
    let mut out: Vec<Problem> = Vec::new();
    for line in text.lines() {
        match place(line) {
            Some(p) => out.push(p),
            None if line.trim().is_empty() => {}
            None => match out.last_mut() {
                Some(last) if line.starts_with(char::is_whitespace) => {
                    last.message.push('\n');
                    last.message.push_str(line);
                }
                _ => out.push(Problem { path: None, line: None, col: None, message: line.to_string() }),
            },
        }
    }
    out
}

/// The bundle as a tree, for a back end that compiles it in place of its text ([`Hooks::tree`]):
/// what the printer prints, after the minifier; for a bundle with declared number types, a
/// minification of its own that keeps their functions' calls ([`types`], `emit.rs`). References
/// only: a back end may hand it on and keep it.
#[derive(Clone, Copy)]
pub struct Tree<'a> {
    /// The program: the linked modules' statements, minified when `Input.minify` is. The text of
    /// `Format::Iife` wraps these in `(()=>{…})();`, which changes nothing a script observes: the
    /// tree is the program of either format.
    pub module: &'a swc_core::ecma::ast::Module,
    /// The source map the tree's spans belong to: a node's file (the module paths, as a source
    /// map's `sources`), line and column. A node the bundler or the minifier made has a dummy span.
    pub cm: &'a swc_core::common::sync::Lrc<swc_core::common::SourceMap>,
    /// The functions' real names ([`real_names`]): by where a function's node starts, the name a
    /// stack should show for it, as the modules wrote it.
    pub names: &'a HashMap<swc_core::common::BytePos, String>,
    /// The modules' declared number types and the gate functions ([`types`]), by where their nodes
    /// start, as `names`: what the text does not say.
    pub types: &'a types::Types,
    /// The host imports the bundle keeps ([`host::Import`]), in the order of the module's import
    /// declarations (`import { setPosition as a } from "host:gl"`, at the module's top: the tree has
    /// them, where the text has their JS lowering, [`host::lower`]), each with its level, its
    /// bridge's minimum, whether it may be missing and its signature. Empty for a bundle with none.
    pub host: &'a [host::Import],
}

/// A check of the modules' declared types before they are linked ([`Hooks::check`]): the
/// errors it returns (`path:line:col: message`) fail the build.
pub type Check<'a> = &'a dyn Fn(&types::Checks) -> Vec<String>;

/// A client's resolver ([`Hooks::resolve`]): `(importer, specifier)`, the key of the importing
/// module in `Input.files` and the specifier as written, to the module it names.
pub type Resolve<'a> = &'a dyn Fn(&str, &str) -> resolve::Resolved;

/// A client's loader ([`Hooks::load`]): the text of the file under a key `Input.files` does not
/// have, or `None` when there is none.
pub type Load<'a> = &'a dyn Fn(&str) -> Option<String>;

pub use resolve::Resolved;

/// What a back end hooks into a bundle ([`bundle`]); `Hooks::default()` hooks nothing, a plain
/// bundle.
#[derive(Default)]
pub struct Hooks<'a> {
    /// Called with the modules that declare number types or import a function that does
    /// ([`types::checks`]), as parsed, before linking: an error it returns fails the build. A
    /// program that declares no types is not checked.
    pub check: Option<Check<'a>>,
    /// Called with the bundle's tree ([`Tree`]) before it is printed: how a back end compiles what
    /// the text says without parsing the text again.
    pub tree: Option<&'a mut dyn FnMut(Tree)>,
    /// The evaluator of `comptime` ([`comptime::Evaluate`]): runs the program the pass builds and
    /// gives each expression's value as data. Without it nothing is evaluated at build, and the
    /// program is the same, computed at run time.
    pub comptime: Option<comptime::Evaluate<'a>>,
    /// The client's resolver: asked once for each specifier a module writes (the imports and
    /// re-exports of values and of types; the scan's too), with the importer's key in the file
    /// map. [`Resolved::File`] names the module by its key (which the map must have),
    /// [`Resolved::Default`] leaves the import to chisel's own rules (a relative or absolute path
    /// in the map, `.ts` / `.js` / `/index.ts` tried after it; an asset), [`Resolved::Error`]
    /// fails the build at the import with the client's message. Without it, chisel's rules alone,
    /// and a bare specifier is an error.
    pub resolve: Option<Resolve<'a>>,
    /// The client's loader: asked, once, for the text of a file the map (`Input.files`) does not
    /// have, the entry's, an inject entry's, a key the resolver named or chisel's rules try, so a
    /// client hands over the entry alone and the bundle reads what it imports. A key it gives no
    /// text for is no file.
    pub load: Option<Load<'a>>,
}

/// Bundle a project, with what a back end hooks in (`Hooks::default()`: nothing). Never panics on
/// user error — failures surface in `Output::error`.
pub fn bundle(input: Input, hooks: Hooks) -> Output {
    let resolver = resolve::Resolver::new(&input.files, hooks.resolve, hooks.load);
    if input.scan {
        return Output { scan: Some(scan::scan_with(&input.files, &resolver)), ..Default::default() };
    }
    let result = bundle_inner(&input, &resolver, hooks.check, hooks.tree, hooks.comptime);
    let keys = resolver.keys();
    let paths = || keys.iter().map(String::as_str);
    match result {
        Ok(Built { code, map, diagnostics, modules, host }) => {
            let warnings = diagnostics.iter().flat_map(|d| problems(d, paths())).collect();
            Output { code, map, diagnostics, warnings, modules, host, ..Default::default() }
        }
        Err(e) => {
            let error = format!("{e:#}");
            Output { errors: problems(&error, paths()), error: Some(error), ..Default::default() }
        }
    }
}

/// What a bundle made: the code, the source map, the diagnostics (non-fatal build-time findings, a
/// value of a `comptime` call too large to write, an evaluator that could not run: `path:line:col:
/// message`) and the modules it is made of.
struct Built {
    code: String,
    map: Option<String>,
    diagnostics: Vec<String>,
    modules: Vec<BundledModule>,
    host: std::collections::BTreeMap<String, host::Shipped>,
}

fn bundle_inner(input: &Input, resolver: &resolve::Resolver, check: Option<Check>, back_end: Option<&mut dyn FnMut(Tree)>, evaluate: Option<comptime::Evaluate>) -> anyhow::Result<Built> {
    if !resolver.has(&input.entry) {
        anyhow::bail!("Entrypoint not found: {}", input.entry);
    }
    for ij in &input.inject {
        if !resolver.has(ij) {
            anyhow::bail!("Inject entry not found: {ij}");
        }
    }

    if let Some(h) = &input.host {
        h.check().map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let vocab = vocab::Vocab::from_input(input.vocab.as_ref())?;
    // The UI rewrites key on an SDK's names alone: asked for with no manifest to name them, the
    // request is an SDK's that predates the manifest, which the defaults (no SDK's names) would
    // bundle without its native owners' component writes.
    if input.vocab.is_none() && (input.reactive_ui || input.flatten_ui) {
        anyhow::bail!(
            "`reactive_ui` and `flatten_ui` rewrite an SDK's UI calls by the names of its vocabulary manifest (`vocab`), and the request has none: pass the SDK's manifest (an SDK that predates the manifest is to be upgraded)"
        );
    }
    let cm = parse::source_map();

    // The whole graph build + link runs inside one GLOBALS scope so every module's marks/contexts
    // are mutually consistent and `hygiene()` can finalize names across all of them.
    GLOBALS.set(&Globals::new(), || {
        let mut entries = vec![input.entry.clone()];
        entries.extend(input.inject.iter().cloned());

        let mut g = graph::build(&cm, resolver, &entries, &input.assets, &input.define, input.reactive_ui, input.flatten_ui, &vocab, input.host.as_ref())?;
        let entry_id = g.path_to_id[&input.entry];
        let inject_ids: Vec<usize> = input.inject.iter().map(|p| g.path_to_id[p]).collect();
        // The declared number types: the gates are the inject entries' functions; the modules as
        // parsed are checked before the linker merges them.
        g.types.gates = types::gates(&g, &inject_ids, &vocab.types);
        // The typed classes (the struct classes among them), the predictions and the hints,
        // resolved across the modules.
        let s = structs::resolve(&g, &g.type_info, &inject_ids, &vocab.types);
        // What the inliner trusts of the declarations (`inline.rs`).
        g.declared = structs::declared(&g, &g.type_info, &inject_ids, &vocab.types);
        g.typing = Some(structs::Typing::take(&mut g, &inject_ids, &vocab.types));
        (g.types.structs, g.types.predicted, g.types.predicted_results) = (s.structs, s.predicted, s.predicted_results);
        (g.types.hints, g.types.hint_results, g.types.fields, g.types.field_types, g.types.typed) = (s.hints, s.hint_results, s.fields, s.field_types, s.typed);
        if !input.number_hints {
            g.types.strip_numbers();
        }
        for (at, n) in s.numbers {
            g.types.bindings.entry(at).or_insert(n);
        }
        for (at, n) in s.number_results {
            g.types.results.entry(at).or_insert(n);
        }
        g.typed.extend(s.modules);
        if let Some(check) = check.filter(|_| g.types.declared()) {
            let errors = check(&types::checks(&g, &cm, &g.types, &g.typed));
            if !errors.is_empty() {
                anyhow::bail!("{}", errors.join("\n"));
            }
        }
        // The real names, before the linker renames what clashes and the minifier the rest.
        let names = match back_end {
            Some(_) => real_names::collect(g.modules.iter().map(|m| &m.module)),
            None => HashMap::new(),
        };

        let mut diagnostics = Vec::new();
        let merged = link::link(&mut g, entry_id, &inject_ids, link::Passes { fuse: input.fuse, values: input.values }, &input.keep, &vocab, &input.names.clone().unwrap_or_default(), &cm, &mut diagnostics, (&input.comptime, evaluate))?;
        // After the linker: the inliner adds the locals it proves hold a struct's instance to the
        // predictions, and the inference what flows into the places nobody annotated
        // (`infer.rs`): for a back end, the one reader of the table.
        // With them the function each member site reaches, for the engine to inline
        // (`Types::targets`; `CHISEL_TARGETS=0` turns them off, an A/B measurement's switch).
        if back_end.is_some() {
            if let Some(typing) = &g.typing {
                let targets = std::env::var("CHISEL_TARGETS").map_or(true, |v| v != "0");
                infer::run(&merged, &mut g.types, typing, input.number_hints, infer::Rules::from_env(), targets);
                // `CHISEL_SITES_DUMP=<file>`: a measurement of the member sites (`infer::sites`),
                // each with its target or why it has none.
                if let Some(path) = std::env::var_os("CHISEL_SITES_DUMP") {
                    let _ = std::fs::write(path, infer::sites(&merged, typing, &cm, &names, &g.types));
                }
            }
        }
        let table = std::mem::take(&mut g.types);
        let imports: Vec<host::Import> = g.host.as_ref().map(|h| h.imports.clone()).unwrap_or_default();
        let globals = input.host.as_ref().map(host::Host::globals);
        let (cm_of, names_of, types_of, host_of) = (&cm, &names, &table, imports.as_slice());
        let mut tree = back_end.map(|f| {
            move |module: &swc_core::ecma::ast::Module| {
                // With `CHISEL_SITES_DUMP`, the member sites of the tree the back end gets, beside it.
                if let Some(mut path) = std::env::var_os("CHISEL_SITES_DUMP") {
                    path.push(".min");
                    let _ = std::fs::write(path, infer::site_keys(module));
                }
                f(Tree { module, cm: cm_of, names: names_of, types: types_of, host: host_of })
            }
        });
        let (code, map) = emit::codegen(&cm, &merged, input.minify, input.sourcemap, &table, globals.as_ref(), tree.as_mut().map(|f| f as &mut dyn FnMut(&swc_core::ecma::ast::Module)))?;
        // The IIFE wrapper must not add a leading line, or every source-map line would shift by one.
        let code = match input.format {
            Format::Esm => code,
            Format::Iife => format!("(()=>{{{code}}})();\n"),
        };
        // (A host bridge's module is no file.)
        let modules = g.order.iter().filter(|&&id| g.modules[id].host.is_none()).map(|&id| BundledModule { path: g.modules[id].path.clone(), json: g.modules[id].json }).collect();
        let host = g.host.map(|h| h.shipped).unwrap_or_default();
        Ok(Built { code, map, diagnostics, modules, host })
    })
}
