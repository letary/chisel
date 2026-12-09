//! The bytecode back end: a bundle compiled by tsundere to a bytecode file, as a library (the
//! `chisel` binary of this crate is its thin `main`; a tool that bundles and runs a project calls
//! [`bundle`]). chisel hands over the tree it prints the bundle from (`chisel_core::Tree`), and the
//! engine (`tsundere-vm`, its `bundler` feature) compiles that, so the text is never parsed again,
//! and the file's positions are those of the modules the statements came from, with the functions'
//! real names: an error's `stack` reads
//! `at Player.update (/src/player.ts:42:7)` with no source map. A host loads the file with
//! `tsun_eval`, which verifies it. The file comes with the bundle, in the one answer (chisel-cli's
//! protocol).
//!
//! The declared number types (`f64` / `i32`, `chisel_core::types`) and the typed classes with
//! their predictions (`chisel_core::structs`) go with the tree: a class with fields declared
//! `f64` / `i32` as its `field_types` and the class hints (`Hint::Class`, `Hint::ClassArray`), one
//! that still says `implements Struct` as the engine's deprecated struct entries (`structs`, the
//! predictions, `Hint::Struct`, `Hint::StructArray`), which it reads as the same thing; the locals
//! chisel wrote out of a typed class's `f64` fields as `field_locals`; the function each member
//! site most likely reaches (`chisel_core::infer`'s targets) as `targets`, which the engine may
//! inline behind a guard ([`targets_report`], [`inlined`]). The engine compiles typed code where
//! the minified tree still bears a type out and drops the type where it does not, never an error
//! (`tsundere_vm::bundler::bytecode_tree`). Before linking, the modules that declare them
//! are checked by the same rules as written (`check`): an error there is the program's, and fails
//! the build. With `CHISEL_TYPES_LOG` set (`1`: on stderr, else the file to append to), the back
//! end reports what became of the types (`report`); with `CHISEL_TYPES_DUMP` (a file) it writes
//! the table itself, entry by entry (`chisel_core::types::dump`), for comparing it with another.
//!
//! The calls an app marks `comptime` are evaluated by the engine at build (`comptime.rs`): chisel
//! builds the program, the engine runs it in a fresh context per expression, and chisel writes the
//! values back into the bundle.
//!
//! The format's wrapper is text only: `Format::Iife` prints `(()=>{…})();` around the code, and
//! the engine compiles such a wrapper's body as the script's top level (its `wrapper.rs`), which
//! is what the tree is. One file serves both formats.
//!
//! A bundle's host imports (`import { setPosition } from "host:gl"`, chisel's README, "Host
//! imports") stay in the tree as chisel hoisted them, and the engine compiles them to its import
//! table, which the file carries and a host links at load: [`host_imports`] says what the request's
//! table says of each one the bundle keeps (its signature where the table gives one, whether a
//! host may lack it, each bridge's minimum level), in the engine's terms.

use std::collections::HashMap;

pub mod comptime;

use chisel_core::host::{self, Kind};
use chisel_core::types::{self, Checks, Hint, NumType, Signature, TargetKind, TargetSource, TypedArray};
use chisel_core::{Input, Output, Tree};
use tsundere_vm::bundler as engine;

/// How [`bytecode_with`] writes a file.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// With the engine's debug section: the functions' positions in the modules and their real
    /// names, which a stack reads (`true` by default; without it the file is smaller and a stack
    /// names a function by its place in the file).
    pub debug: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { debug: true }
    }
}

/// The back end as chisel-cli takes it: the `chisel` binary of this crate is
/// `chisel_cli::run(Some(BACK_END))`.
pub const BACK_END: chisel_cli::BackEnd = chisel_cli::BackEnd { bytecode, check, evaluate: comptime::evaluate };

/// A project bundled as the `chisel` binary of this crate bundles it, without the JSON: the bundle
/// of `input`, its modules' declared types checked by the engine's rules (an error fails the
/// build, `Output::error`), and with `file` the bundle's bytecode file, compiled from the tree the
/// bundle is printed from. Code the engine cannot compile is a diagnostic (`bytecode: <why>`) and
/// no file; the bundle is good either way.
pub fn bundle(input: Input, file: bool) -> (Output, Option<Vec<u8>>) {
    chisel_cli::build(input, Some(BACK_END), file, None)
}

fn num(t: NumType) -> engine::NumType {
    match t {
        NumType::F64 => engine::NumType::F64,
        NumType::I32 => engine::NumType::I32,
    }
}

fn typed(t: TypedArray) -> engine::TypedArray {
    match t {
        TypedArray::Int8 => engine::TypedArray::Int8,
        TypedArray::Uint8 => engine::TypedArray::Uint8,
        TypedArray::Uint8Clamped => engine::TypedArray::Uint8Clamped,
        TypedArray::Int16 => engine::TypedArray::Int16,
        TypedArray::Uint16 => engine::TypedArray::Uint16,
        TypedArray::Int32 => engine::TypedArray::Int32,
        TypedArray::Uint32 => engine::TypedArray::Uint32,
        TypedArray::Float32 => engine::TypedArray::Float32,
        TypedArray::Float64 => engine::TypedArray::Float64,
    }
}

fn hint(h: &Hint) -> engine::Hint {
    match h {
        Hint::Struct(p) => engine::Hint::Struct(*p),
        Hint::Class(p) => engine::Hint::Class(*p),
        Hint::Object(fields) => engine::Hint::Object(fields.iter().map(|(n, h)| (n.clone(), hint(h))).collect()),
        Hint::Dense(n) => engine::Hint::DenseArray(num(*n)),
        Hint::Elements(p) => engine::Hint::StructArray(*p),
        Hint::ClassArray(p) => engine::Hint::ClassArray(*p),
        Hint::Typed(t) => engine::Hint::TypedArray(typed(*t)),
        Hint::Array => engine::Hint::Array,
        Hint::String => engine::Hint::String,
        Hint::Number => engine::Hint::Number,
        Hint::TypedNumber(n) => engine::Hint::Typed(num(*n)),
    }
}

/// chisel's table of the declared types (`Tree::types`) as the engine's, what [`bytecode_with`]
/// hands the engine beside the tree: for a caller that calls `tsundere_vm::bundler` itself.
pub fn table(t: &types::Types) -> engine::TypeTable {
    let each = |m: &HashMap<_, NumType>| m.iter().map(|(at, t)| (*at, num(*t))).collect();
    let structs = t.structs.iter().map(|(at, fields)| (*at, fields.iter().map(|(n, k)| (n.clone(), k.map(num))).collect())).collect();
    engine::TypeTable {
        bindings: each(&t.bindings),
        results: each(&t.results),
        gates: each(&t.gates),
        structs,
        predictions: t.predicted.clone(),
        result_predictions: t.predicted_results.clone(),
        hints: t.hints.iter().map(|(at, h)| (*at, hint(h))).collect(),
        result_hints: t.hint_results.iter().map(|(at, h)| (*at, hint(h))).collect(),
        field_hints: t.fields.iter().map(|(at, f)| (*at, f.iter().map(|(n, h)| (n.clone(), hint(h))).collect())).collect(),
        field_types: t.field_types.iter().map(|(at, f)| (*at, f.iter().map(|(n, k)| (n.clone(), num(*k))).collect())).collect(),
        // A local chisel made of a typed class's `f64` field is named by its class's place
        // (`inline::field_local`).
        field_locals: t.typed.iter().filter(|(_, f)| f.iter().any(|(_, k)| *k == Some(NumType::F64))).map(|(at, _)| (*at, engine::NumType::F64)).collect(),
        // The function each member site reaches (`chisel_core::infer`'s targets), which the engine
        // may inline behind a guard: a hint, never trusted.
        targets: t.targets.iter().map(|(at, t)| (*at, engine::Target { func: t.func, kind: target_kind(t.kind) })).collect(),
    }
}

fn target_kind(k: TargetKind) -> engine::TargetKind {
    match k {
        TargetKind::Method => engine::TargetKind::Method,
        TargetKind::Getter => engine::TargetKind::Getter,
    }
}

fn signature(s: &Signature) -> engine::Signature {
    engine::Signature { params: s.params.iter().map(|t| t.map(num)).collect(), result: s.result.map(num) }
}

/// The host imports a bundle keeps (`chisel_core::Tree::host`) as the engine's declarations, what
/// [`bytecode_with`] compiles the tree's import declarations with: each function by its bridge and
/// its name, optional unless every host the build targets has it (`host::Import::required`: its
/// `since` at most its bridge's `min`, and not `optional`), its signature when the table gives both
/// its parameters and its result, and each bridge's minimum level, the least the program needs.
pub fn host_imports(imports: &[host::Import]) -> engine::HostImports {
    let mut out = engine::HostImports::default();
    for i in imports {
        let f = host_function(i.params.as_deref(), i.result, !i.required());
        out.functions.entry(i.bridge.clone()).or_default().insert(i.member.clone(), f);
        out.levels.insert(i.bridge.clone(), i.min);
    }
    out
}

/// The whole table as the engine's declarations (every member but the data properties), what
/// [`check`] checks the modules as written with: a module imports from a bridge what it names.
pub fn host_table(table: &host::Host) -> engine::HostImports {
    let mut out = engine::HostImports::default();
    for (name, b) in &table.bridges {
        let functions = out.functions.entry(name.clone()).or_default();
        for (member, m) in b.members.iter().filter(|(_, m)| !m.property) {
            functions.insert(member.clone(), host_function(m.params.as_deref(), m.result, !m.present(b.min)));
        }
        out.levels.insert(name.clone(), b.min);
    }
    out
}

fn host_function(params: Option<&[host::Type]>, result: Option<host::Type>, optional: bool) -> engine::HostFunction {
    // A signature is declared whole or not at all: the link compares every parameter and the
    // result, so half of one would make the host's function fail to match for what the table
    // does not say.
    let signature = match (params, result) {
        (Some(params), Some(result)) => Some(engine::HostSignature { params: params.iter().map(|t| host_param(*t)).collect(), result: host_param(result) }),
        _ => None,
    };
    engine::HostFunction { signature, optional }
}

/// A type of the table (`chisel_core::host::Kind`) as the engine declares it (`HostType`). Each has
/// its counterpart (`any` is `Value`, a value the program does not describe) but two: `ArrayBuffer`
/// is a value too (the engine has no buffer type, and reads an ambient declaration's `ArrayBuffer`
/// so; a host that takes a buffer's bytes as `&[u8]` is declared `Uint8Array`), and the `?` of
/// `rest` and of `void` is dropped (a rest may take no argument anyway, and `void` is no value that
/// could be missing), which the engine would refuse.
fn host_param(t: host::Type) -> engine::HostParam {
    use engine::{HostElem as E, HostType as H};
    let ty = match t.kind {
        Kind::F64 => H::F64,
        Kind::F32 => H::F32,
        Kind::I32 => H::I32,
        Kind::U32 => H::U32,
        Kind::I16 => H::I16,
        Kind::U16 => H::U16,
        Kind::I8 => H::I8,
        Kind::U8 => H::U8,
        Kind::I64 => H::I64,
        Kind::U64 => H::U64,
        Kind::Bool => H::Bool,
        Kind::String => H::String,
        Kind::Function => H::Function,
        Kind::Rest => H::Rest,
        Kind::Void => H::Void,
        Kind::Int8Array => H::TypedArray(E::Int8),
        Kind::Uint8Array => H::TypedArray(E::Uint8),
        Kind::Uint8ClampedArray => H::TypedArray(E::Uint8Clamped),
        Kind::Int16Array => H::TypedArray(E::Int16),
        Kind::Uint16Array => H::TypedArray(E::Uint16),
        Kind::Int32Array => H::TypedArray(E::Int32),
        Kind::Uint32Array => H::TypedArray(E::Uint32),
        Kind::Float32Array => H::TypedArray(E::Float32),
        Kind::Float64Array => H::TypedArray(E::Float64),
        Kind::BigInt64Array => H::TypedArray(E::BigInt64),
        Kind::BigUint64Array => H::TypedArray(E::BigUint64),
        // `any`, `ArrayBuffer`, and a kind of a later chisel's.
        _ => H::Value,
    };
    engine::HostParam { ty, optional: t.optional && !matches!(ty, H::Rest | H::Void) }
}

/// The bytecode file of the bundle's tree, with its debug section, or the compile error
/// (`<file>:<line>:<column>: <what>`, the place in the module it came from): what
/// `chisel_core::Hooks::tree` hands over, compiled by the engine.
pub fn bytecode(tree: Tree) -> Result<Vec<u8>, String> {
    bytecode_with(tree, &Options::default())
}

/// [`bytecode`] with options: `Options { debug: false }` writes the file without its debug
/// section. The tree's host imports become the file's import table ([`host_imports`]).
pub fn bytecode_with(tree: Tree, options: &Options) -> Result<Vec<u8>, String> {
    let options = engine::Options { debug: options.debug, host: host_imports(tree.host) };
    let (bytes, used) = engine::bytecode_tree(tree.module, tree.cm, tree.names, &table(tree.types), &options).map_err(|e| e.to_string())?;
    // `CHISEL_TYPES_DUMP=<file>`: the table the engine was handed, entry by entry (`types::dump`),
    // written over the file: a debugging aid, for comparing it with another table.
    if let Some(path) = std::env::var_os("CHISEL_TYPES_DUMP") {
        let _ = std::fs::write(path, types::dump(tree.types, tree.cm));
    }
    // `CHISEL_TYPES_LOG=1`: the report on stderr; any other value is a file it is appended to.
    if let Some(log) = std::env::var_os("CHISEL_TYPES_LOG").filter(|_| tree.types.declared() || !tree.types.targets.is_empty()) {
        let mut text = report(&tree, &used);
        text += &targets_report(&tree, &bytes);
        if log == "1" {
            eprint!("{text}");
        } else if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = std::io::Write::write_all(&mut f, text.as_bytes());
        }
    }
    Ok(bytes)
}

/// What became of the declared types: how many the modules declared, how many have their node in
/// the minified tree (each one that has not, by its place in the module), how many the file is
/// typed by, and each one the engine dropped, with why.
pub fn report(tree: &Tree, used: &engine::TableReport) -> String {
    let present = types::present(tree.module, tree.types);
    let mut gone: Vec<_> = tree.types.bindings.keys().chain(tree.types.results.keys()).filter(|at| !present.contains(at)).collect();
    gone.sort();
    let mut out = format!(
        "types: {} declared, {} in the tree, {} typed, {} dropped; {} gate functions called\n",
        tree.types.bindings.len() + tree.types.results.len(),
        present.len(),
        used.kept,
        used.dropped.len(),
        used.gates
    );
    for at in gone {
        let loc = tree.cm.lookup_char_pos(*at);
        out += &format!("  not in the tree: {}:{}:{}\n", loc.file.name, loc.line, loc.col_display + 1);
    }
    if !tree.types.structs.is_empty() {
        let (classes, predictions, made) = chisel_core::structs::present(tree.module, tree.types);
        out += &format!(
            "structs: {} declared, {} in the tree, {} compiled as structs; predictions: {} declared ({} bindings, {} results), {} in the tree, {} taken; guarded field reads {} ({} of them a helper's call or a `??`), writes {}; field reads the bundler made {}, {} of them guarded, {} alone in untyped code (property reads)\n",
            tree.types.structs.len(),
            classes,
            used.structs,
            tree.types.predicted.len() + tree.types.predicted_results.len(),
            tree.types.predicted.len(),
            tree.types.predicted_results.len(),
            predictions,
            used.predictions,
            used.field_reads,
            used.folded_reads,
            used.field_writes,
            made,
            used.synthetic_reads,
            used.synthetic_property_reads,
        );
    }
    if !tree.types.typed.is_empty() {
        out += &format!(
            "typed classes: {} ({} of them say `implements Struct`, {} hand over their `field_types`)
",
            tree.types.typed.len(),
            tree.types.typed.keys().filter(|c| tree.types.structs.contains_key(c)).count(),
            tree.types.typed.keys().filter(|c| tree.types.field_types.contains_key(c)).count(),
        );
    }
    let hints = tree.types.hints.len() + tree.types.hint_results.len() + tree.types.fields.len() + tree.types.field_types.len();
    if hints > 0 {
        out += &format!(
            "hints: {} declared ({} bindings, {} results, {} classes' fields, {} classes' typed fields), {} in the tree, {} taken; dense stores {}; guarded element reads {}, writes {}; member receivers read {}\n",
            hints,
            tree.types.hints.len(),
            tree.types.hint_results.len(),
            tree.types.fields.len(),
            tree.types.field_types.len(),
            chisel_core::structs::hints_present(tree.module, tree.types),
            used.hints,
            used.dense_stores,
            used.element_reads,
            used.element_writes,
            used.member_reads,
        );
    }
    out += &format!(
        "inference: {} locals typed, {} converting reads; regions {} (each with its code as written)\n",
        used.inferred, used.converting_reads, used.regions
    );
    for (_, why) in &used.dropped {
        out += &format!("  dropped: {why}\n");
    }
    out
}

/// What the engine inlined of a bytecode file's member sites (`inlined`): its guards.
#[derive(Clone, Debug, Default)]
pub struct Inlined {
    /// The calls inlined (`GuardFn`) and the reads (`GuardGetter`).
    pub methods: usize,
    pub getters: usize,
    /// Each inlined function's guards, by its real name (`get Wheel.spin`), where the file has its
    /// debug section, else its name in the file.
    pub by_callee: HashMap<String, usize>,
}

/// The guards of a bytecode file: each a site whose call or read the engine put its target's body
/// at (`TypeTable::targets`). The engine reports none, so they are counted in the file's
/// disassembly (`tsundere_vm::file::disassemble`, which loads and verifies it): a measurement's
/// cost, `None` when the file does not load.
pub fn inlined(file: &[u8]) -> Option<Inlined> {
    let text = tsundere_vm::file::disassemble(file).ok()?;
    let mut names: HashMap<usize, String> = HashMap::new();
    let mut guards: Vec<usize> = Vec::new();
    let mut out = Inlined::default();
    for line in text.lines() {
        // A function: `fn #<index> <name> `<real name>` (params …`.
        if let Some(rest) = line.strip_prefix("fn #") {
            let Some((index, rest)) = rest.split_once(' ') else { continue };
            let Ok(index) = index.parse() else { continue };
            let head = rest.split(" (params").next().unwrap_or(rest);
            let name = match head.split_once(" `") {
                Some((_, real)) => real.trim_end_matches('`'),
                None => head,
            };
            names.insert(index, name.to_string());
            continue;
        }
        let mut words = line.split_whitespace();
        let op = words.nth(1);
        let (Some("GuardFn" | "GuardGetter"), Some(f)) = (op, line.split(" fn#").nth(1)) else { continue };
        if op == Some("GuardFn") {
            out.methods += 1;
        } else {
            out.getters += 1;
        }
        if let Some(f) = f.split_whitespace().next().and_then(|n| n.parse().ok()) {
            guards.push(f);
        }
    }
    for f in guards {
        *out.by_callee.entry(names.get(&f).cloned().unwrap_or_else(|| format!("#{f}"))).or_default() += 1;
    }
    Some(out)
}

/// The report's lines on the member sites' targets (`chisel_core::infer`'s, `Types::targets`): how
/// many were named and by what, the calls and the reads of the tree the engine got by whether they
/// have a target and why not, and the sites the engine inlined (`inlined`: counted in `file`).
pub fn targets_report(tree: &Tree, file: &[u8]) -> String {
    let t = &tree.types.targets;
    let count = |f: &dyn Fn(&types::Target) -> bool| t.values().filter(|x| f(x)).count();
    let mut out = format!(
        "targets: {} named ({} by the receiver's class, {} by a unique name; {} methods, {} getters; {} with an override below the class)\n",
        t.len(),
        count(&|x| x.source == TargetSource::Class),
        count(&|x| x.source == TargetSource::Name),
        count(&|x| x.kind == TargetKind::Method),
        count(&|x| x.kind == TargetKind::Getter),
        count(&|x| x.overridden),
    );
    // The handed tree's sites, by what the pass made of their place.
    for call in [true, false] {
        let (mut total, mut class, mut name) = (0, 0, 0);
        let mut why: HashMap<&str, usize> = HashMap::new();
        for (at, c) in chisel_core::infer::member_sites(tree.module) {
            if c != call {
                continue;
            }
            total += 1;
            let kind = if call { TargetKind::Method } else { TargetKind::Getter };
            match (t.get(&at), tree.types.member_sites.get(&at)) {
                (Some(x), _) if x.kind == kind && x.source == TargetSource::Class => class += 1,
                (Some(x), _) if x.kind == kind => name += 1,
                (Some(_), _) => *why.entry("named for the other kind").or_default() += 1,
                (None, Some((_, Some(w)))) => *why.entry(w).or_default() += 1,
                (None, _) => *why.entry(if at.is_dummy() { "no place (a node the bundler made)" } else { "not in the linked tree" }).or_default() += 1,
            }
        }
        let mut why: Vec<(&str, usize)> = why.into_iter().collect();
        why.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let why: Vec<String> = why.iter().map(|(w, n)| format!("{w} {n}")).collect();
        out += &format!(
            "  {} in the tree: {total}, {} named ({class} by the class, {name} by a unique name); not named: {}\n",
            if call { "calls" } else { "reads" },
            class + name,
            why.join(", ")
        );
    }
    if let Some(i) = inlined(file) {
        out += &format!("  inlined by the engine: {} sites ({} calls, {} getter reads)\n", i.methods + i.getters, i.methods, i.getters);
    }
    out
}

/// The errors of the declared types in the modules chisel checks before linking, by the engine's
/// rules (`tsundere_vm::bundler::check_with`), each `<file>:<line>:<column>: <what>` in its module:
/// what `chisel_core::Hooks::check` calls. A module's host imports are what the request's table
/// says of them ([`host_table`]): a typed function's result is typed there as in the file.
pub fn check(checks: &Checks) -> Vec<String> {
    let types = table(checks.types);
    let host = checks.host.map(host_table).unwrap_or_default();
    let mut errors = Vec::new();
    for m in &checks.modules {
        let imports = m.imports.iter().map(|(name, s)| (name.clone(), signature(s))).collect();
        errors.extend(engine::check_with(m.module, checks.cm, &types, &imports, &host));
    }
    errors
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chisel_core::{Format, Hooks, Input, Output, Tree};
    use tsundere_vm::bundler as engine;

    fn input(files: &[(&str, &str)], minify: bool) -> Input {
        let files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        let inject = if files.contains_key("/sdk/inject.ts") { vec!["/sdk/inject.ts".to_string()] } else { vec![] };
        Input { files, entry: "/main.ts".into(), scan: false, inject, format: Format::Esm, minify, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: None, names: None, comptime: Default::default(), host: None }
    }

    /// The bundle of `files` (minified, as a build ships it) and what `compile` makes of its tree.
    fn build<T>(files: &[(&str, &str)], compile: impl Fn(Tree) -> T) -> (String, T) {
        let mut made = None;
        let out = chisel_core::bundle(input(files, true), Hooks { tree: Some(&mut |tree: Tree| made = Some(compile(tree))), ..Default::default() });
        assert!(out.error.is_none(), "{:?}", out.error);
        (out.code, made.expect("the back end saw the tree"))
    }

    /// The bundle of `files` as chisel-cli makes it with this back end: checked, and its tree to a
    /// file.
    fn checked(files: &[(&str, &str)]) -> (Output, Option<Result<Vec<u8>, String>>) {
        let mut file = None;
        let out = chisel_core::bundle(input(files, true), Hooks { check: Some(&super::check), tree: Some(&mut |tree: Tree| file = Some(super::bytecode(tree))), ..Default::default() });
        (out, file)
    }

    fn has(bytes: &[u8], text: &str) -> bool {
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    }

    const PLAYER: &str = "export class Player {\n  hits = 0;\n  update(n: number) {\n    this.hits += n;\n    if (this.hits > 3) throw new Error(\"too many: \" + this.hits);\n  }\n}\n";
    const MAIN: &str = "import { Player } from \"./player\";\nfunction runGame(p: Player, n: number) {\n  for (let i = 0; i < n; i++) p.update(i);\n}\nconst p = new Player();\nrunGame(p, 2);\nrunGame(p, 5);\n";

    /// The file names the modules and the functions' real names in its debug section, and only
    /// there: the file without it (`bytecode_with`, `debug: false`) holds none of them. (A class
    /// member's is given as its class's name, `Player` for `Player.update`, which the module part
    /// has as well.)
    #[test]
    fn a_bundle_becomes_a_file_with_its_modules_and_real_names() {
        let (code, (file, bare)) = build(&[("/main.ts", MAIN), ("/player.ts", PLAYER)], |tree| {
            let bare = super::bytecode_with(tree, &super::Options { debug: false }).unwrap();
            // What the engine writes of the same tree and table, called directly.
            let direct = engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options { debug: false, ..Default::default() }).unwrap().0;
            assert_eq!(bare, direct);
            (super::bytecode(tree).unwrap(), bare)
        });
        assert!(tsundere_vm::file::is_bytecode(&file));
        assert_eq!(tsundere_vm::file::preamble(&file), Some(""));
        // The minifier renamed the function the stack calls `runGame`.
        assert!(!code.contains("runGame"), "{code}");
        for text in ["/main.ts", "/player.ts", "runGame"] {
            assert!(has(&file, text), "{text}");
            assert!(!has(&bare, text), "{text} without the debug section");
        }
        assert!(file.starts_with(&bare) && bare.len() < file.len());
    }

    #[test]
    fn an_error_of_the_engine_names_its_module() {
        let f = "export function f() {\n  const k = Math.random();\n  // @ts-ignore\n  k = 2;\n  console.log(k);\n}\n";
        let (_, file) = build(&[("/main.ts", "import { f } from \"./f\";\nf();\nf();\n"), ("/f.ts", f)], super::bytecode);
        let e = file.unwrap_err();
        assert!(e.starts_with("/f.ts:"), "{e}");
    }

    /// The SDK's side: the aliases and the gates, `+x` and `x | 0`.
    const TYPED_SDK: &str = "export type f64 = number;\nexport type i32 = number;\nexport function f64(x: number): number { return +x; }\nexport function i32(x: number): number { return x | 0; }\n";
    const SDK_INJECT: &str = "export { f64, i32 } from \"./typed\";\n";
    const SUM: &str = "export function sum(n: i32, w: number): f64 {\n  let s: f64 = 0;\n  for (let i: i32 = 0; i < n; i++) s = s + i * f64(w);\n  return s;\n}\n";
    const TYPED_MAIN: &str = "import { sum } from \"./sum\";\nconst a: f64 = sum(10, \"0.5\");\nconst b: f64 = sum(1000, 2);\nconst c: i32 = i32(a + b);\nconsole.log(a, b, c, i32(\"7.9\"));\n";

    /// A typed program: its types reach the engine through the minifier (the function they are
    /// declared on and the gates stay calls) and type its bytecode; the check finds nothing.
    #[test]
    fn declared_types_reach_the_engine() {
        let files = [("/main.ts", TYPED_MAIN), ("/sum.ts", SUM), ("/sdk/inject.ts", SDK_INJECT), ("/sdk/typed.ts", TYPED_SDK)];
        let mut seen = None;
        let out = chisel_core::bundle(input(&files, true), Hooks { comptime: None, resolve: None, load: None, check: Some(&super::check), tree: Some(&mut |tree: Tree| {
            let (typed, used) = engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options::default()).unwrap();
            let (untyped, _) = engine::bytecode_tree(tree.module, tree.cm, tree.names, &engine::TypeTable::default(), &engine::Options::default()).unwrap();
            let declared = tree.types.bindings.len() + tree.types.results.len();
            seen = Some((typed, untyped, used, declared, chisel_core::types::present(tree.module, tree.types).len()));
        }) });
        assert!(out.error.is_none(), "{:?}", out.error);
        let (typed, untyped, used, declared, present) = seen.unwrap();
        // `n`, `s`, `i` and the result of `sum`; `a`, `b`, `c`: every one in the minified tree, every
        // one typed, and both gates known.
        assert_eq!((declared, present, used.kept, used.dropped.len(), used.gates), (7, 7, 7, 0, 2), "{:?}\n{}", used.dropped, out.code);
        assert_ne!(typed, untyped);
        // The text is the minifier's own, as without the types: a gate inlined (`0|x`).
        assert!(out.code.contains("0|") && !out.code.contains("f64"), "{}", out.code);
    }

    /// A program that declares no type bundles as it did, its text and its file the same with the
    /// check and the table as without them: the table has nothing but the member sites' targets
    /// (`p.update(i)` on the parameter declared `Player`), which go to the engine either way.
    #[test]
    fn a_program_without_declared_types_is_bundled_as_before() {
        let files = [("/main.ts", MAIN), ("/player.ts", PLAYER), ("/sdk/inject.ts", SDK_INJECT), ("/sdk/typed.ts", TYPED_SDK)];
        let (out, file) = checked(&files);
        let (code, plain) = build(&files, |tree| {
            assert!(!tree.types.declared());
            assert_eq!(tree.types.targets.len(), 1);
            let targets = engine::TypeTable { targets: super::table(tree.types).targets, ..Default::default() };
            engine::bytecode_tree(tree.module, tree.cm, tree.names, &targets, &engine::Options::default()).unwrap().0
        });
        assert_eq!(out.code, code);
        assert_eq!(file.unwrap().unwrap(), plain);
    }

    /// An error of the rules in a module as written fails the build, at its place in the module; a
    /// type the minified tree no longer bears out does not.
    #[test]
    fn an_error_of_the_declared_types_fails_the_build_at_its_place() {
        let half = "export function half(x: unknown): f64 {\n  return x / 2;\n}\nexport function twice(v: f64): f64 { return v * 2; }\n";
        let main = "import { half, twice } from \"./half\";\nlet h: f64 = half(3);\nconst t = twice;\nconsole.log(h + t(1));\n";
        let files = [("/main.ts", main), ("/half.ts", half), ("/sdk/inject.ts", SDK_INJECT), ("/sdk/typed.ts", TYPED_SDK)];
        let (out, _) = checked(&files);
        let e = out.error.expect("the check fails the build");
        let lines: Vec<&str> = e.lines().collect();
        assert_eq!(lines.len(), 2, "{e}");
        assert!(lines.iter().any(|l| l.starts_with("/half.ts:2:10: the result is f64, but this value is dynamic")), "{e}");
        assert!(lines.iter().any(|l| l.starts_with("/main.ts:3:11: `twice` has typed parameters or a typed result")), "{e}");
        // Without the check (a chisel without the back end) the build goes on, and the engine
        // drops what does not hold.
        let (_, used) = build(&files, |tree| engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options::default()).unwrap().1);
        assert!(!used.dropped.is_empty());
    }

    /// The SDK's side of struct classes: the marker and `f64` in a module of their own, a struct
    /// class that imports them, its field helper, and the inject entry that makes them global.
    const STRUCT_TYPED: &str = "export type f64 = number;\nexport type i32 = number;\nexport function f64(x: number): number { return +x; }\nexport function i32(x: number): number { return x | 0; }\nexport interface Struct {}\n";
    const STRUCT_VEC: &str = "import type { f64, Struct } from \"./typed\";\n\
export type Vec3Like = Vec3 | readonly [number, number, number] | number[];\n\
export const cx = (v: { x?: number } | ArrayLike<number>): number => (v as { x?: number }).x ?? (v as ArrayLike<number>)[0];\n\
export const cy = (v: { y?: number } | ArrayLike<number>): number => (v as { y?: number }).y ?? (v as ArrayLike<number>)[1];\n\
export class Vec3 implements Struct {\n  x: f64;\n  y: f64;\n  z: f64;\n\
  constructor(x = 0, y = 0, z = 0) { this.x = x; this.y = y; this.z = z; }\n\
  add(v: Vec3Like): Vec3 { return new Vec3(this.x + cx(v), this.y + cy(v), this.z); }\n\
  dot(v: Vec3Like): number { return this.x * cx(v) + this.y * cy(v); }\n}\n";
    const STRUCT_INJECT: &str = "export { f64, i32, type Struct } from \"./typed\";\nexport { Vec3, cx, cy, type Vec3Like } from \"./vec\";\n";
    /// The app: the global alias in one module, the class and the alias imported in another.
    const STRUCT_MAIN: &str = "import { spin } from \"./spin\";\n\
function sum(a: Vec3Like, b: Vec3Like): number { return cx(a) * 2 + cy(b) * 3; }\n\
const v = new Vec3(1, 2, 3).add([4, 5, 6]);\n\
console.log(sum(v, [1, 2, 3]), v.dot(v), spin(v).x);\n";
    const STRUCT_SPIN: &str = "import { Vec3, type Vec3Like } from \"./sdk/vec\";\nexport function spin(v: Vec3Like): Vec3 { return new Vec3(-cy(v), cx(v), 0); }\n";

    fn struct_files() -> Vec<(&'static str, &'static str)> {
        vec![("/main.ts", STRUCT_MAIN), ("/spin.ts", STRUCT_SPIN), ("/sdk/inject.ts", STRUCT_INJECT), ("/sdk/typed.ts", STRUCT_TYPED), ("/sdk/vec.ts", STRUCT_VEC)]
    }

    /// A struct class reaches the engine: found through the marker the module imports, its fields
    /// `f64` through the alias it imports, the predictions resolved across the modules (a global
    /// alias, an imported one, a method's result); the engine compiles it as a struct, with guarded
    /// reads (the helper's calls among them). The text is the minifier's, as without the table.
    #[test]
    fn struct_classes_reach_the_engine() {
        let files = struct_files();
        let mut seen = None;
        let out = chisel_core::bundle(input(&files, true), Hooks { comptime: None, resolve: None, load: None, check: Some(&super::check), tree: Some(&mut |tree: Tree| {
            let (_, used) = engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options::default()).unwrap();
            let fields: Vec<Vec<(String, Option<chisel_core::types::NumType>)>> = tree.types.structs.values().cloned().collect();
            let t = tree.types;
            let bindings = t.predicted.keys().filter(|at| !t.inferred.contains_key(*at)).count();
            let results = t.predicted_results.keys().filter(|at| !t.inferred.contains_key(*at)).count();
            let inferred = t.predicted.keys().filter(|at| t.inferred.contains_key(*at)).count();
            seen = Some((used, fields, bindings, results, inferred));
        }) });
        assert!(out.error.is_none(), "{:?}", out.error);
        let (used, fields, bindings, results, inferred) = seen.unwrap();
        let f64 = Some(chisel_core::types::NumType::F64);
        assert_eq!(fields, vec![vec![("x".to_string(), f64), ("y".to_string(), f64), ("z".to_string(), f64)]]);
        // Declared: `v` of add, dot, sum (two), spin; the results of add and spin. Inferred
        // (`chisel_core::infer`): the app's `v`, which `add`'s result is.
        assert_eq!((bindings, results, inferred), (5, 2, 1));
        assert_eq!(used.structs, 1, "{:?}", used.dropped);
        assert!(used.dropped.is_empty(), "{:?}", used.dropped);
        assert!(used.field_reads >= 6 && used.folded_reads >= 4, "{used:?}");
        let (plain, _) = build(&files, |_| ());
        assert_eq!(out.code, plain);
        assert!(!out.code.contains("Struct") && !out.code.contains("f64"), "{}", out.code);
    }

    /// Inlining composes with the struct classes: an object that stays one (it escapes) is held by
    /// a local whose prediction is its class (its name's place survives the minifier, which splits
    /// a declaration from its value), so the field reads the inlined methods make on it are
    /// guarded reads; the objects that do not escape are their fields, plain locals.
    #[test]
    fn inlined_field_reads_are_guarded() {
        let main = "function f(k: number, out: Vec3[]) {
  const a = new Vec3(k, 2, 3);
  a.x = a.x * 2;
  out.push(a);
  const b = a.add([4, 5, 6]);
  return b.dot(a) * k;
}
const out: Vec3[] = [];
console.log(f(1, out), f(2, out), out.length);
";
        let mut files = struct_files();
        files[0] = ("/main.ts", main);
        let mut i = input(&files, true);
        i.fuse = true;
        let mut seen = None;
        let out = chisel_core::bundle(i, Hooks { comptime: None, resolve: None, load: None, check: Some(&super::check), tree: Some(&mut |tree: Tree| {
            seen = Some(engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options::default()).unwrap().1);
        }) });
        assert!(out.error.is_none(), "{:?}", out.error);
        assert!(!out.code.contains(".dot(") && !out.code.contains(".add("), "{}", out.code);
        let used = seen.unwrap();
        assert!(used.dropped.is_empty(), "{:?}", used.dropped);
        // `a.x`, `a.y`, `a.z` of `add`, `a.x`, `a.y` of `dot`: `a` escaped, its reads are guarded
        // (the ones the inlined code keeps the method's places for, and those it made).
        assert!(used.field_reads + used.synthetic_reads >= 5 && used.predictions >= 1, "{used:?}
{}", out.code);
    }

    /// The struct class's rules are gone with the engine's struct kind: a class that says
    /// `implements Struct` is an ordinary class with typed fields, which may have a field of another
    /// type and lose one to `delete`, and builds. A typed field with no initialiser in a class that
    /// does not say so fails the build at its place in the module (`x: f64 = 0`).
    #[test]
    fn a_struct_class_is_an_ordinary_class_and_a_typed_field_has_an_initialiser() {
        let named = "export class Named implements Struct {
  x: f64 = 0;
  name: string = \"\";
}
export function drop(n: Named) {
  delete (n as any).name;
  delete (n as any).x;
}
";
        let main = "import { Named, drop } from \"./bad\";
drop(new Named());
";
        let mut files = struct_files();
        files[0] = ("/main.ts", main);
        files.push(("/bad.ts", named));
        let (out, file) = checked(&files);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert!(file.unwrap().is_ok());
        let bad = "export class Bare {
  x: f64;
  constructor() { this.x = 1; }
}
";
        files[0] = ("/main.ts", "import { Bare } from \"./bad\";
console.log(new Bare().x);
");
        files.pop();
        files.push(("/bad.ts", bad));
        let (out, _) = checked(&files);
        let e = out.error.expect("the check fails the build");
        assert!(e.lines().any(|l| l.starts_with("/bad.ts:2:3: the field `x` is declared f64: a typed field has an initialiser")), "{e}");
        assert_eq!(e.lines().count(), 1, "{e}");
    }

    /// A matrix class of the SDK's kind: its field `f64[]`, its typed code behind the gates it
    /// imports by name from the module that declares them (as the SDK's own modules do).
    const MAT: &str = "import { f64, i32 } from \"./typed\";\n\
export type MatLike = Mat | number[] | Float32Array;\n\
const arr = (m: MatLike): ArrayLike<number> => (m as { m?: ArrayLike<number> }).m ?? (m as ArrayLike<number>);\n\
export class Mat {\n  m: f64[];\n\
  constructor(src?: MatLike) { if (src === undefined) { this.m = [1, 0, 0, 1]; return; } const s = arr(src); this.m = [s[0], s[1], s[2], s[3]]; }\n\
  mul(b: MatLike): Mat {\n    const a = this.m, o = arr(b), out: f64[] = new Array(4);\n\
    const a0: f64 = f64(a[0]), a1: f64 = f64(a[1]), a2: f64 = f64(a[2]), a3: f64 = f64(a[3]);\n\
    for (let i: i32 = 0; i < 4; i = i32(i + 2)) { const b0: f64 = f64(o[i]), b1: f64 = f64(o[i + 1]); out[i] = b0 * a0 + b1 * a2; out[i + 1] = b0 * a1 + b1 * a3; }\n\
    const r = new Mat(); r.m = out; return r;\n  }\n}\n";
    const MAT_INJECT: &str = "export { f64, i32, type Struct } from \"./typed\";\nexport { Mat } from \"./mat\";\n";
    const DENSE_MAIN: &str = "function sum(a: f64[], n: i32): f64 { let s: f64 = 0; for (let i: i32 = 0; i < n; i++) s = s + f64(a[i] * 2); return s; }\n\
function grey(p: Uint8ClampedArray, n: i32): void { for (let i: i32 = 0; i < n; i++) p[i] = p[i] * 0.5; }\n\
const zeros: f64[] = new Array(3);\n\
const img = new Uint8ClampedArray([200, 101, 7]);\n\
grey(img, 3);\n\
const m = new Mat([1, 2, 3, 4]).mul(new Float32Array([2, 0, 0, 2]));\n\
console.log(sum(zeros, 3), sum(m.m, 4), JSON.stringify(m.m), Array.from(img).join());\n";

    fn dense_files() -> Vec<(&'static str, &'static str)> {
        vec![("/main.ts", DENSE_MAIN), ("/sdk/inject.ts", MAT_INJECT), ("/sdk/typed.ts", STRUCT_TYPED), ("/sdk/mat.ts", MAT)]
    }

    /// The hints reach the engine: a variable and a parameter declared `f64[]`, a typed array's
    /// class, a class's field `f64[]` (its instances predicted, its methods' `this.m` dense); the
    /// SDK-like module that imports the gates by name passes the check; the engine makes guarded
    /// element reads and writes and the stores that convert. The text is the minifier's.
    #[test]
    fn dense_hints_reach_the_engine() {
        let files = dense_files();
        let mut seen = None;
        let out = chisel_core::bundle(input(&files, true), Hooks { comptime: None, resolve: None, load: None, check: Some(&super::check), tree: Some(&mut |tree: Tree| {
            let (_, used) = engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options::default()).unwrap();
            let text = super::report(&tree, &used);
            seen = Some((used, tree.types.hints.clone(), tree.types.fields.clone(), chisel_core::structs::hints_present(tree.module, tree.types), text));
        }) });
        assert!(out.error.is_none(), "{:?}", out.error);
        let (used, hints, fields, present, report) = seen.unwrap();
        use chisel_core::types::{Hint, NumType, TypedArray};
        assert!(hints.values().any(|h| *h == Hint::Dense(NumType::F64)), "{hints:?}");
        assert!(hints.values().any(|h| *h == Hint::Typed(TypedArray::Uint8Clamped)), "{hints:?}");
        assert!(hints.values().any(|h| matches!(h, Hint::Class(_))), "the `MatLike` parameters: {hints:?}");
        assert_eq!(fields.values().next(), Some(&vec![("m".to_string(), Hint::Dense(NumType::F64))]));
        assert!(present >= 5 && used.hints >= 5, "{present} {used:?}");
        assert!(used.dense_stores >= 3 && used.element_reads >= 6 && used.element_writes >= 1, "{report}
{}", out.code);
        assert!(used.dropped.is_empty(), "{:?}", used.dropped);
        let (plain, _) = build(&files, |_| ());
        assert_eq!(out.code, plain);
    }

    /// What the engine infers reaches it with nothing of chisel's: a struct class's methods declare
    /// their parameters and results (`f64`), which the check takes (a method's typed parameters
    /// are gates at its entry), and the locals in them and in the app declare nothing; the engine
    /// types them from the declarations (`inferred`, the converting reads of the fields and the
    /// elements). The text is the minifier's, as without the table.
    #[test]
    fn declarations_alone_type_the_code_inside() {
        let vec = "import type { f64, Struct } from \"./typed\";\n\
export class V implements Struct {\n  x: f64;\n  y: f64;\n\
  constructor(x = 0, y = 0) { this.x = x; this.y = y; }\n\
  scaled(k: f64): V { const x = this.x * k, y = this.y * k; return new V(x, y); }\n\
  dot(o: V): f64 { return this.x * o.x + this.y * o.y; }\n}\n";
        let inject = "export { f64, i32, type Struct } from \"./typed\";\nexport { V } from \"./vec\";\n";
        let main = "function spread(ps: V[], c: V): number {\n  let s = 0;\n  for (let i = 0; i < ps.length; i++) {\n    const p = ps[i];\n    const dx = p.x - c.x, dy = p.y - c.y;\n    s += Math.sqrt(dx * dx + dy * dy) + p.dot(c);\n  }\n  return s;\n}\n\
const ps: V[] = [new V(1, 2), new V(3, 4).scaled(0.5)];\nconsole.log(spread(ps, new V(0, 1)));\n";
        let files = [("/main.ts", main), ("/sdk/inject.ts", inject), ("/sdk/typed.ts", STRUCT_TYPED), ("/sdk/vec.ts", vec)];
        let mut seen = None;
        let out = chisel_core::bundle(input(&files, true), Hooks { comptime: None, resolve: None, load: None, check: Some(&super::check), tree: Some(&mut |tree: Tree| {
            seen = Some(engine::bytecode_tree(tree.module, tree.cm, tree.names, &super::table(tree.types), &engine::Options::default()).unwrap().1);
        }) });
        assert!(out.error.is_none(), "{:?}", out.error);
        let used = seen.unwrap();
        assert!(used.dropped.is_empty(), "{:?}", used.dropped);
        // `s`, `i`, `dx`, `dy` of `spread` (the minifier folds `scaled`'s into its `new V`).
        assert!(used.inferred >= 4, "{used:?}\n{}", out.code);
        assert!(used.converting_reads >= 4, "{used:?}");
        let (plain, _) = build(&files, |_| ());
        assert_eq!(out.code, plain);
    }

    /// Every type of the host table reaches the file's import table as the engine declares it, the
    /// two with no counterpart of their own as `host_param` says (`ArrayBuffer` a value, the `?` of
    /// `rest` and `void` dropped); the bundle does not read the bridge's global.
    #[test]
    fn every_host_type_reaches_the_import_table() {
        use tsundere_vm::{TypeDesc, TypeKind as K};
        let names = [
            "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "f32", "f64", "bool", "string", "any", "function", "Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array",
            "Int32Array", "Uint32Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array", "ArrayBuffer", "f32?", "string?", "Float32Array?", "rest?",
        ];
        let host: chisel_core::host::Host = serde_json::from_value(serde_json::json!({ "bridges": {
            "t": { "global": "_creatorTest", "min": 1, "members": { "all": { "params": names, "result": "void?" }, "len": { "params": ["string"], "result": "u32?" } } }
        } }))
        .unwrap();
        let main = "import { all, len } from \"host:t\";\nall(1, 2, 3);\nconsole.log(len(\"x\"));\n";
        let mut i = input(&[("/main.ts", main)], true);
        i.host = Some(host);
        let mut file = None;
        let out = chisel_core::bundle(i, Hooks { tree: Some(&mut |tree: Tree| file = Some(super::bytecode(tree))), ..Default::default() });
        assert!(out.error.is_none(), "{:?}", out.error);
        let file = file.unwrap().unwrap();
        let table = tsundere_vm::file::imports(&file).unwrap();
        let d = |kind, elem, optional: bool| (kind, elem, if optional { TypeDesc::OPTIONAL } else { 0 });
        let mut want = vec![
            d(K::I8, 0, false),
            d(K::U8, 0, false),
            d(K::I16, 0, false),
            d(K::U16, 0, false),
            d(K::I32, 0, false),
            d(K::U32, 0, false),
            d(K::I64, 0, false),
            d(K::U64, 0, false),
            d(K::F32, 0, false),
            d(K::F64, 0, false),
            d(K::Bool, 0, false),
            d(K::String, 0, false),
            d(K::Value, 0, false),
            d(K::Callback, 0, false),
        ];
        // The typed arrays by their element kinds, in the engine's order (`HostElem`).
        want.extend((0..11).map(|e| d(K::View, e, false)));
        want.extend([d(K::Value, 0, false), d(K::F32, 0, true), d(K::String, 0, true), d(K::View, 7, true), d(K::Rest, 0, false)]);
        let all = table.functions.iter().find(|f| f.name == "all").unwrap();
        let sig = all.sig.as_ref().expect("a signature");
        assert_eq!(sig.params.iter().map(|t| (t.kind, t.elem, t.flags)).collect::<Vec<_>>(), want);
        assert_eq!((sig.result.kind, sig.result.flags), (K::Undefined, 0));
        let len = table.functions.iter().find(|f| f.name == "len").unwrap().sig.as_ref().unwrap();
        assert_eq!((len.result.kind, len.result.flags), (K::U32, TypeDesc::OPTIONAL));
        assert!(!has(&file, "_creatorTest"), "the bundle reads no global");
    }

    /// A dense array's hole-makers and a literal with something else than numbers fail the build
    /// at their place in the module.
    #[test]
    fn a_dense_array_s_holes_fail_the_build_at_their_place() {
        let bad = "export function f(): number {\n  const a: f64[] = [1, \"2\"];\n  const b: i32[] = [1, 2];\n  delete b[0];\n  b[b.length + 2] = 1;\n  return a.length + b.length;\n}\n";
        let mut files = dense_files();
        files[0] = ("/main.ts", "import { f } from \"./bad\";\nconsole.log(f());\n");
        files.push(("/bad.ts", bad));
        let (out, _) = checked(&files);
        let e = out.error.expect("the check fails the build");
        assert!(e.lines().any(|l| l.starts_with("/bad.ts:2:24: a dense array's element is a number")), "{e}");
        assert!(e.lines().any(|l| l.starts_with("/bad.ts:4:10: an element of a dense array cannot be deleted")), "{e}");
        assert!(e.lines().any(|l| l.starts_with("/bad.ts:5:3: a write past the end of a dense array makes a hole")), "{e}");
        assert_eq!(e.lines().count(), 3, "{e}");
    }
}
