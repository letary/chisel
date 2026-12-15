//! The vocabulary: every name of a client's SDK a pass keys on.
//!
//! Some of chisel's passes are algorithms over SDK-shaped code: UI factory calls and builder chains,
//! signal reads, date chains, native owners' component writes, the asset macro. The NAMES they key
//! on belong to the SDK and change with it, so the SDK declares them in one manifest (LeCodes:
//! `sdk/src/chisel.ts`) and the bundler passes it as `Input.vocab`; a list the manifest gives
//! replaces the default list outright, nothing is merged. Without a manifest, and for every group
//! or field a manifest leaves out, none of those passes keys on any name: a program's own `date`,
//! `asset`, `UIText` or `static _comps` is plain code.
//!
//! The other names are chisel's own and on by default with these spellings, because each one keys
//! only on what a program opts into by declaring it outside the bundle: `f64` / `i32` and the
//! struct marker `Struct` and `Shared<T>` are global types (a free type name, declared in a `.d.ts`
//! the bundle does not contain, or an inject entry's export; a module's own type of that name is
//! not one), and `comptime` and the gates `f64(x)` / `i32(x)` are inject entries' exports. A
//! program that declares none of them is untouched; a client that gives them (tsun's prelude, the
//! LeCodes SDK) passes nothing more. A manifest may rename them (`types`, `comptime`), or switch
//! one off with `""`.
//!
//! Schema rule: `schema` is the manifest's contract version. A NEWER schema than [`SCHEMA`] is a hard
//! error (the SDK needs a newer chisel); one OLDER than [`MIN_SCHEMA`] is a hard error too (the SDK
//! needs upgrading: schemas 1 and 2 named the Vec3 and particle-curve fusions and the component-write
//! helpers, which chisel no longer has). A group, field or role the manifest omits takes its
//! default — off for the SDK-shaped groups — which is how a manifest written before a group
//! existed stays readable, the group off. A role is switched off by mapping it to `""`. An unknown
//! field is an error. A chisel release is then needed only when a pass's algorithm changes or the
//! schema grows; a rename in the SDK is a manifest edit.
//!
//! What is NOT vocabulary, and stays in the passes: JS builtins and language (`Math.hypot`,
//! `Date.now`, `Float32Array`, `Object.assign`, `Array.prototype.map`, `undefined`, `typeof`
//! strings, the `default` export), chisel's own synthesized names (`__chisel_*`), and the
//! semantics of a lowering — the calling conventions of the helpers it emits, the string values a
//! mirrored method body interprets (date units), default arguments and native limits. Changing any
//! of those changes what a pass computes, which is an algorithm change.

use std::collections::HashMap;

use serde::Deserialize;

/// The manifest schema this chisel implements. Schema 2 added `types` (the struct marker among
/// them); schema 3 added `comptime` (`comptime.rs`), `types.shared` and `compWrite.read` (the
/// owned values, `values.rs`), and dropped `fusion.vec3`, `fusion.curve` and `compWrite.write` /
/// `op`; schema 4 added `aspects` (`aspects.rs`); schema 5 added `compWrite.whole` (a native owner's
/// whole-value writes, `values.rs`); schema 6 made `aspects.skip` optional (an SDK that skips a paused
/// class's batch itself names none, and its loops take no `paused`).
pub const SCHEMA: u64 = 6;

/// The oldest manifest schema this chisel reads: its fields are all this chisel's.
pub const MIN_SCHEMA: u64 = 3;

/// The whole manifest. Every group is optional on the wire: a missing one takes its default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Vocab {
    /// The manifest's contract version (checked by [`Vocab::from_input`] before anything else).
    pub schema: u64,
    pub ui: Ui,
    pub signals: Signals,
    pub fusion: Fusion,
    pub comp_write: CompWrite,
    pub assets: Assets,
    pub types: Types,
    pub comptime: Comptime,
    pub aspects: Aspects,
}

impl Vocab {
    /// The vocabulary of one bundle: `Input.vocab` when present, else the defaults (no SDK's
    /// names; chisel's own, see the module comment). The schema is read first, so a manifest of
    /// another schema fails with what to upgrade rather than whatever shape error its fields would
    /// produce.
    pub fn from_input(raw: Option<&serde_json::Value>) -> anyhow::Result<Vocab> {
        let Some(raw) = raw else { return Ok(Vocab::default()) };
        let Some(given) = raw.get("schema") else {
            anyhow::bail!("vocab: missing `schema` (the manifest's integer contract version)");
        };
        let schema = given
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("vocab: `schema` must be a non-negative integer, got {given}"))?;
        if schema > SCHEMA {
            anyhow::bail!(
                "vocab: the vocabulary manifest is schema {schema}, this chisel implements schema {SCHEMA} — upgrade @letary/chisel"
            );
        }
        if schema < MIN_SCHEMA {
            anyhow::bail!(
                "vocab: the vocabulary manifest is schema {schema}, this chisel reads schemas {MIN_SCHEMA} to {SCHEMA} — upgrade the SDK (its manifest names passes chisel no longer has)"
            );
        }
        serde_json::from_value(raw.clone()).map_err(|e| anyhow::anyhow!("vocab: {e}"))
    }
}

/// `flatten_ui` + `reactive_ui`: the UI factories and the builder API (none by default).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Ui {
    /// Every factory whose runtime goes through the SDK's variadic `buildUI` dispatch (plus
    /// `UIPager`, which flattens tab arguments the same way) — the array-splice targets.
    pub factories: Vec<String>,
    /// Factory → its dispatch-free builder (`UIColumn` → `__UIColumn`, an inject export) — the
    /// raw-lowering targets.
    pub raw: HashMap<String, String>,
    /// The other free calls that return a node (argument provability: `UIText`, `UIImage`, …).
    /// A node-returning call is one of `factories`, `leaves`, or a `raw` builder.
    pub leaves: Vec<String>,
    /// Container factories whose function-valued children argument is a reactive children binding
    /// (and whose string children are anonymous texts: a signal-reading template child becomes a
    /// reactive `text` call).
    pub containers: Vec<String>,
    /// The text factory, variadic: every argument — and every element of a literal array
    /// argument — is a part, and a binding position (a function part is a reactive run; a lone
    /// function is the text's reactive content). reactive_ui also emits a call of it for a
    /// container's signal-reading template child.
    pub text: String,
    /// Builder methods that return the node (`this`): a chain rooted at a node factory stays a
    /// node. A conservative whitelist — an unlisted method blocks provability.
    pub chain: Vec<String>,
    /// The children setter: `x.setContent(() => …)`'s closure is a children-position closure.
    pub set_content: String,
    /// Member calls whose object-literal argument holds bindings (`.style({…})`, `.class({…})`):
    /// their top-level values are auto-wrapped like a factory's style argument.
    pub binding_methods: Vec<String>,
    /// The memoized children-map helper (`__uiMap(list, fn, slot)`, an inject export).
    pub map_helper: String,
}

impl Ui {
    /// A free call to `name` provably returns a node.
    pub fn returns_node(&self, name: &str) -> bool {
        has(&self.factories, name) || has(&self.leaves, name) || self.raw.values().any(|r| r == name)
    }
}

/// `reactive_ui`'s signal-type inference (none by default).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Signals {
    /// Free calls that root the inference (`signal(…)`, `computed(…)`).
    pub factories: Vec<String>,
    /// Methods of a signal that return it (`signal(0).stored("key")`): a call of one on a signal
    /// expression is a signal expression.
    pub chain: Vec<String>,
    /// The property a signal read goes through (`s.value`).
    pub value: String,
}

/// The chain fuser (`fusion.rs`: date chains).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Fusion {
    pub date: Date,
}

/// `date()` chain fusion (single scalar: epoch ms); off by default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Date {
    /// The factory global (`date(value?)`, an inject export).
    pub factory: String,
    /// The value class: an escaping chain materializes as `new DateValue(ms)`.
    pub class: String,
    /// `toMs(value): number` — the lowering normalizes any date input through it.
    pub to_ms: String,
    /// `formatImpl(ms, pattern, locale?)` — what a fused `.format()` calls.
    pub format_impl: String,
    /// `timeAgoImpl(ms, locale, nowMs)` — what a fused `.timeAgo()` calls.
    pub time_ago_impl: String,
    /// A value's epoch-ms field (a date-typed local `d` decomposes to `d.t`).
    pub field: String,
    /// Methods that return a date — local type inference (broader than the fused set:
    /// `startOf` / `endOf` yield a date the pass can read through `field` but not lower).
    pub returning: Vec<String>,
    /// The methods the pass lowers, by role.
    pub methods: DateMethods,
}

/// A date method the fuser lowers (the lowering of each role mirrors that method's body in the SDK:
/// the algorithm; the manifest only names it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOp {
    Add,
    Subtract,
    Format,
    TimeAgo,
    ValueOf,
    Unix,
    Diff,
    IsBefore,
    IsAfter,
    IsSame,
}

/// The SDK name of each [`DateOp`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct DateMethods {
    pub add: String,
    pub subtract: String,
    pub format: String,
    pub time_ago: String,
    pub value_of: String,
    pub unix: String,
    pub diff: String,
    pub is_before: String,
    pub is_after: String,
    pub is_same: String,
}

impl DateMethods {
    /// The role `name` plays, if the fuser lowers it.
    pub fn op(&self, name: &str) -> Option<DateOp> {
        use DateOp::*;
        [
            (&self.add, Add),
            (&self.subtract, Subtract),
            (&self.format, Format),
            (&self.time_ago, TimeAgo),
            (&self.value_of, ValueOf),
            (&self.unix, Unix),
            (&self.diff, Diff),
            (&self.is_before, IsBefore),
            (&self.is_after, IsAfter),
            (&self.is_same, IsSame),
        ]
        .into_iter()
        .find(|(n, _)| n.as_str() == name)
        .map(|(_, op)| op)
    }
}

/// The owners whose values live in the native engine (`values.rs`): a class that lists vector
/// properties its accessors answer from native storage, and the hooks that read and write one
/// component of them (none by default). (Owned values of every other class are chisel's, by the
/// declared types.)
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CompWrite {
    /// The owner's instance hook that writes one component (`_writeComp(prop, axis, v)`).
    pub hook: String,
    /// The owner's instance hook that reads one (`_readComp(prop, axis)`), if it has one: without
    /// it a component is read through the property's getter.
    pub read: String,
    /// (Schema 5) The owner's instance hook that writes a whole routed prop from its components, in
    /// their order (`_writeVec(prop, x, y, z)`), if it has one: `o.velocity = [a, b, c]` (or
    /// `{ x: a, … }`, `new Vec3(a, b, c)`) as a statement is then a call of it, no value made.
    /// Without it, or empty, a whole value is written through the setter as the source says.
    pub whole: String,
    /// The owner's static list of routed props (`static _comps = ["velocity"]`), stripped once read.
    pub list: String,
    /// The components of a routed prop whose getter declares no struct class as its result.
    pub axes: Vec<String>,
}

impl Default for CompWrite {
    /// No owner: no hook and no list name. The axes are the lowering's, inert without them.
    fn default() -> Self {
        CompWrite { hook: String::new(), read: String::new(), whole: String::new(), list: String::new(), axes: strings(&["x", "y", "z", "w"]) }
    }
}

/// The asset macro (`graph.rs`); none by default (an asset is then imported: `import x from
/// "./x.png"`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Assets {
    /// `asset("./x")` → the asset's URL string, at compile time.
    #[serde(rename = "macro")]
    pub macro_name: String,
}

/// The declared number types (`types.rs`): the names of `f64` and `i32`, each both a type (an
/// alias of `number`, global to the program's code) and a value, the gate function that converts
/// to it (an inject export, `+x` / `x | 0`); of the struct marker (`structs.rs`), an empty
/// interface a struct class implements; and (schema 3) of the alias that keeps a field of a
/// struct class's type a reference, `type Shared<T> = T` (`values.rs`: any other such field is a
/// value its object owns). On by default with these spellings (the module comment says why).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Types {
    pub f64: String,
    pub i32: String,
    #[serde(rename = "struct")]
    pub struct_name: String,
    pub shared: String,
}

impl Default for Types {
    fn default() -> Self {
        Types { f64: "f64".into(), i32: "i32".into(), struct_name: "Struct".into(), shared: "Shared".into() }
    }
}

/// Compile-time evaluation (`comptime.rs`): the marker function, identity at run time (an inject
/// entry's export: without one nothing is evaluated), and the name of the symbol a class's method
/// is keyed by to say what its instance is as data. On by default with these spellings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Comptime {
    /// `comptime(f)` — an inject export: `const g = comptime(f)` declares `g` evaluated at build
    /// where every argument is constant, `comptime(f)()` evaluates `f` at build.
    #[serde(rename = "function")]
    pub function: String,
    /// `comptime.<emit>`: a symbol, the key of a class's method that returns its instance as
    /// plain data (`[comptime.emit]() { return { … } }`), the value a build writes in its place.
    pub emit: String,
}

impl Default for Comptime {
    fn default() -> Self {
        Comptime { function: "comptime".into(), emit: "emit".into() }
    }
}

/// The attachable classes (`aspects.rs`): none by default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Aspects {
    /// The base class every aspect class extends (an inject export): `Aspect`. Empty: the pass
    /// is off.
    pub base: String,
    /// The base of the classes a host carries one of (a scene's systems): `System`. They get no
    /// loop.
    pub single: String,
    /// The static field that holds a class's accessor name: `aspect` (`static aspect = "body"`).
    pub name: String,
    /// The lookups by class on a host: `get` (the instance or undefined) and `has`.
    pub get: String,
    pub has: String,
    /// The fields of an aspect that hold its host: `node`, `scene`.
    pub hosts: Vec<String>,
    /// The field every host has and nothing else does, its store: `_aspects`. Empty: only the
    /// lookups on `this.<host>` are rewritten.
    pub store: String,
    /// Each update method and the static field its class's loop is left in: `update` →
    /// `_tickUpdate`.
    pub ticks: std::collections::BTreeMap<String, String>,
    /// The instance field that keeps an aspect ticking in a paused frame, of an SDK that asks each
    /// instance (schemas 4 and 5: `updateWhilePaused`). Empty: the SDK skips a paused class's batch
    /// itself, and a loop has no `paused` parameter.
    pub skip: String,
}

/// `list` contains `name`.
pub fn has(list: &[String], name: &str) -> bool {
    list.iter().any(|s| s == name)
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}
