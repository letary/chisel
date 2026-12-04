//! chisel-core — a method-granular bundler for TypeScript SDK-as-globals projects.
//!
//! Pipeline (built up across milestones): parse → graph → inject → resolve-types →
//! struct inlining and chain fusion → method-DCE → link → emit. M0 wires parse → strip → codegen for a single
//! entry file so the toolchain is proven end to end.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use swc_core::common::{Globals, GLOBALS};

pub mod comptime;
pub mod emit;
pub mod flatten_ui;
pub mod fusion;
pub mod graph;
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
    /// methods, signal factories, the date names, `comptime`, the struct marker, the component-write helpers, the
    /// asset macro). When present, its entries replace the built-in ones (a group or field it omits
    /// takes the default — how an older schema stays readable); absent, the built-in defaults (an
    /// SDK older than the manifest). A manifest with a newer `schema` than this chisel implements is
    /// a hard error. Shape and rules: [`vocab::Vocab`].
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
}

fn on() -> bool {
    true
}

/// Bundler output. `error` is `Some` on a hard failure (and `code` is empty).
#[derive(Debug, Serialize, Default)]
pub struct Output {
    pub code: String,
    /// Source map JSON (present only when `Input.sourcemap` was set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    pub diagnostics: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Scan-mode result (`Input.scan`): path → imports/hasExports per JS/TS module.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan: Option<HashMap<String, scan::ScanModule>>,
}

/// The bundle as a tree, for a back end that compiles it in place of its text ([`Hooks::tree`]):
/// what the printer prints, after the minifier; for a bundle with declared number types, a
/// minification of its own that keeps their functions' calls ([`types`], `emit.rs`).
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
}

/// A check of the modules' declared types before they are linked ([`Hooks::check`]): the
/// errors it returns (`path:line:col: message`) fail the build.
pub type Check<'a> = &'a dyn Fn(&types::Checks) -> Vec<String>;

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
}

/// Bundle a project, with what a back end hooks in (`Hooks::default()`: nothing). Never panics on
/// user error — failures surface in `Output::error`.
pub fn bundle(input: Input, hooks: Hooks) -> Output {
    if input.scan {
        return Output { scan: Some(scan::scan(&input.files)), ..Default::default() };
    }
    match bundle_inner(&input, hooks.check, hooks.tree, hooks.comptime) {
        Ok((code, map, diagnostics)) => Output { code, map, diagnostics, ..Default::default() },
        Err(e) => Output { error: Some(format!("{e:#}")), ..Default::default() },
    }
}

/// `(code, source map, diagnostics)`. Diagnostics are non-fatal build-time findings (a value of a
/// `comptime` call too large to write, an evaluator that could not run) — `path:line:col: message`.
fn bundle_inner(input: &Input, check: Option<Check>, back_end: Option<&mut dyn FnMut(Tree)>, evaluate: Option<comptime::Evaluate>) -> anyhow::Result<(String, Option<String>, Vec<String>)> {
    if !input.files.contains_key(&input.entry) {
        anyhow::bail!("Entrypoint not found: {}", input.entry);
    }
    for ij in &input.inject {
        if !input.files.contains_key(ij) {
            anyhow::bail!("Inject entry not found: {ij}");
        }
    }

    let vocab = vocab::Vocab::from_input(input.vocab.as_ref())?;
    let cm = parse::source_map();

    // The whole graph build + link runs inside one GLOBALS scope so every module's marks/contexts
    // are mutually consistent and `hygiene()` can finalize names across all of them.
    GLOBALS.set(&Globals::new(), || {
        let mut entries = vec![input.entry.clone()];
        entries.extend(input.inject.iter().cloned());

        let mut g = graph::build(&cm, &input.files, &entries, &input.assets, &input.define, input.reactive_ui, input.flatten_ui, &vocab)?;
        let entry_id = g.path_to_id[&input.entry];
        let inject_ids: Vec<usize> = input.inject.iter().map(|p| g.path_to_id[p]).collect();
        // The declared number types: the gates are the inject entries' functions; the modules as
        // parsed are checked before the linker merges them.
        g.types.gates = types::gates(&g, &inject_ids, &vocab.types);
        // The struct classes and the predictions, resolved across the modules.
        let s = structs::resolve(&g, &g.type_info, &inject_ids, &vocab.types, &|p: &str| input.files.contains_key(p));
        // What the inliner trusts of the declarations (`inline.rs`).
        g.declared = structs::declared(&g, &g.type_info, &inject_ids, &vocab.types, &|p: &str| input.files.contains_key(p));
        g.typing = Some(structs::Typing::take(&mut g, &inject_ids, input.files.keys().cloned().collect()));
        (g.types.structs, g.types.predicted, g.types.predicted_results) = (s.structs, s.predicted, s.predicted_results);
        (g.types.hints, g.types.hint_results, g.types.fields) = (s.hints, s.hint_results, s.fields);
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
        // predictions.
        let table = std::mem::take(&mut g.types);
        let (cm_of, names_of, types_of) = (&cm, &names, &table);
        let mut tree = back_end.map(|f| move |module: &swc_core::ecma::ast::Module| f(Tree { module, cm: cm_of, names: names_of, types: types_of }));
        let (code, map) = emit::codegen(&cm, &merged, input.minify, input.sourcemap, &table, tree.as_mut().map(|f| f as &mut dyn FnMut(&swc_core::ecma::ast::Module)))?;
        // The IIFE wrapper must not add a leading line, or every source-map line would shift by one.
        let code = match input.format {
            Format::Esm => code,
            Format::Iife => format!("(()=>{{{code}}})();\n"),
        };
        Ok((code, map, diagnostics))
    })
}
