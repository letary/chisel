//! The SDK's vocabulary: every SDK name a pass keys on.
//!
//! chisel's passes are algorithms over SDK-shaped code (UI factory calls and builder chains, signal
//! reads, date chains, component writes, the asset macro, the declared types and
//! the struct marker the inliner keys on: `inline.rs` reads the struct classes' methods from their
//! source, by no name; the compile-time evaluation's `comptime`). The NAMES they key
//! on belong to the SDK and change with it, so the SDK declares them in one manifest (LeCodes:
//! `sdk/src/chisel.ts`) and the bundler passes it as `Input.vocab`. A bundle with `vocab` uses the
//! manifest's entries in place of the built-in ones — a list the manifest gives replaces the default
//! list outright, nothing is merged. Without `vocab` (an SDK older than the manifest) the built-in
//! defaults below apply: they are the schema-1 manifest, kept for one release as that fallback
//! (and schema 2's `types`, the names an SDK that has them gives).
//!
//! Schema rule: `schema` is the manifest's contract version. A NEWER schema than [`SCHEMA`] is a hard
//! error (the SDK needs a newer chisel). A group, field or role the manifest omits takes its default
//! — that is how a manifest of an older schema, written before a group existed, stays readable (so
//! the defaults of a group stay as long as an older schema may lack it). A role is switched off by
//! mapping it to `""`, never by leaving it out. An unknown field is an error. A chisel release is
//! then needed only when a pass's algorithm changes or the schema grows; a rename in the SDK is a
//! manifest edit.
//!
//! What is NOT vocabulary, and stays in the passes: JS builtins and language (`Math.hypot`,
//! `Date.now`, `Float32Array`, `Object.assign`, `Array.prototype.map`, `undefined`, `typeof`
//! strings, the `default` export), chisel's own synthesized names (`__chisel_*`), and the
//! semantics of a lowering — the calling conventions of the helpers it emits (argument order, the
//! `__compOp` op codes), the string values a mirrored method body interprets (date
//! units), default arguments and native limits. Changing any of those changes what a pass computes,
//! which is an algorithm change.

use std::collections::HashMap;

use serde::Deserialize;

/// The manifest schema this chisel implements. Schema 2 added `types` (the struct marker among
/// them), which makes `fusion.vec3` needless; schema 3 added `comptime` (`comptime.rs`), which
/// makes `fusion.curve` needless, `types.shared` and `compWrite.read` (the owned values,
/// `values.rs`), which make `compWrite.write` / `op` needless.
pub const SCHEMA: u64 = 3;

/// The whole manifest. Every group is optional on the wire: a missing one takes its default.
#[derive(Debug, Clone, Deserialize)]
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
}

impl Vocab {
    /// The vocabulary of one bundle: `Input.vocab` when present, else the built-in defaults. The
    /// schema is read first, so a newer manifest fails with an upgrade message rather than whatever
    /// shape error its new fields would produce.
    pub fn from_input(raw: Option<&serde_json::Value>) -> anyhow::Result<Vocab> {
        let Some(raw) = raw else { return Ok(Vocab::builtin()) };
        let Some(given) = raw.get("schema") else {
            anyhow::bail!("vocab: missing `schema` (the manifest's integer contract version)");
        };
        let schema = given
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("vocab: `schema` must be a non-negative integer, got {given}"))?;
        if schema > SCHEMA {
            anyhow::bail!(
                "vocab: the SDK's vocabulary manifest is schema {schema}, this chisel implements schema {SCHEMA} — upgrade @letary/chisel"
            );
        }
        let mut v: Vocab = serde_json::from_value(raw.clone()).map_err(|e| anyhow::anyhow!("vocab: {e}"))?;
        // Schema 1's Vec3 class, its default when the manifest omits the group. A schema-2 manifest
        // needs none (its classes implement the marker); one that still names it (an SDK written
        // before schema 2 dropped the group) is read the same, the class a struct class already.
        if schema < 2 {
            v.fusion.vec3 = Some(v.fusion.vec3.take().unwrap_or_default());
        }
        Ok(v)
    }
}

impl Default for Vocab {
    fn default() -> Self {
        Vocab {
            schema: SCHEMA,
            ui: Ui::default(),
            signals: Signals::default(),
            fusion: Fusion::default(),
            comp_write: CompWrite::default(),
            assets: Assets::default(),
            types: Types::default(),
            comptime: Comptime::default(),
        }
    }
}

impl Vocab {
    /// The built-in defaults, as an SDK without a manifest needs them: schema 1's, its Vec3 class
    /// among them.
    pub fn builtin() -> Vocab {
        let mut v = Vocab::default();
        v.fusion.vec3 = Some(LegacyVec3::default());
        v
    }
}

/// `flatten_ui` + `reactive_ui`: the UI factories and the builder API.
#[derive(Debug, Clone, Deserialize)]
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

impl Default for Ui {
    fn default() -> Self {
        const CONTAINERS: &[&str] = &["UIColumn", "UIRow", "UIBox", "UIButton", "UIScrollable", "UIScreen", "UIWidget"];
        Ui {
            factories: strings(&[
                "UIColumn", "UIRow", "UIBox", "UIButton", "UIScrollable", "UIScreen", "UIWidget",
                "UIModal", "UIPopover", "UIBottomSheet", "UIPager",
            ]),
            raw: CONTAINERS.iter().map(|f| (f.to_string(), format!("__{f}"))).collect(),
            leaves: strings(&["UIText", "UIImage", "UIVideo", "UIInput", "UITextArea", "UISpacer"]),
            containers: strings(CONTAINERS),
            text: "UIText".into(),
            chain: strings(&[
                "style", "animateTo", "animateFrom", "class", "named",
                "onClick", "onTouchStart", "onLongPress", "onMouseEnter", "onLayout", "onOpen", "onClose", "onBack",
                "onScroll", "onScrollRelease", "onOverscroll", "onRefresh", "onSubmit",
                "onSelect", "onChange", "onFocus", "onBlur", "onOverlayTap", "onDetent",
                "onEndReached", "onStartReached",
                "append", "insert", "remove", "setContent", "keepAlive",
            ]),
            set_content: "setContent".into(),
            binding_methods: strings(&["style", "class"]),
            map_helper: "__uiMap".into(),
        }
    }
}

/// `reactive_ui`'s signal-type inference.
#[derive(Debug, Clone, Deserialize)]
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

impl Default for Signals {
    fn default() -> Self {
        Signals { factories: strings(&["signal", "computed"]), chain: vec![], value: "value".into() }
    }
}

/// The chain fuser (`fusion.rs`: date chains), and schema 1's Vec3 class.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Fusion {
    /// Schema 1's (see [`LegacyVec3`]); schema 2 has no need of it, and reads it where it is given.
    pub vec3: Option<LegacyVec3>,
    pub date: Date,
    /// Schemas 1 and 2 named the particle curve builders here, whose chains chisel lowered by role.
    /// They are `comptime` functions since schema 3, their chains evaluated (`comptime.rs`): a
    /// manifest that still names them is read, and the group ignored.
    pub curve: Option<serde_json::Value>,
}

/// Schema 1's `fusion.vec3`: the Vec3 class and the role map of the chain fusion that lowered its
/// methods by role. chisel no longer has role lowerings: it inlines the methods of struct classes
/// and replaces their objects by their fields (`inline.rs`), a class being one by what it
/// implements (`types.struct`, schema 2). An SDK of schema 1 predates the marker; the class it
/// names here is taken as a struct class by the inliner (not by the engine, which it is never
/// handed to), so its chains stay fused. Only `class` is read; the other fields are accepted and
/// ignored. Without a manifest (an SDK older than it) the class is `Vec3`, as before.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LegacyVec3 {
    pub class: String,
    pub fields: serde_json::Value,
    pub statics: serde_json::Value,
    pub returning: serde_json::Value,
    pub methods: serde_json::Value,
}

impl Default for LegacyVec3 {
    fn default() -> Self {
        LegacyVec3 { class: "Vec3".into(), fields: Default::default(), statics: Default::default(), returning: Default::default(), methods: Default::default() }
    }
}

/// `date()` chain fusion (single scalar: epoch ms).
#[derive(Debug, Clone, Deserialize)]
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

impl Default for Date {
    fn default() -> Self {
        Date {
            factory: "date".into(),
            class: "DateValue".into(),
            to_ms: "toMs".into(),
            format_impl: "formatImpl".into(),
            time_ago_impl: "timeAgoImpl".into(),
            field: "t".into(),
            returning: strings(&["add", "subtract", "startOf", "endOf"]),
            methods: DateMethods::default(),
        }
    }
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
#[derive(Debug, Clone, Deserialize)]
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

impl Default for DateMethods {
    fn default() -> Self {
        DateMethods {
            add: "add".into(),
            subtract: "subtract".into(),
            format: "format".into(),
            time_ago: "timeAgo".into(),
            value_of: "valueOf".into(),
            unix: "unix".into(),
            diff: "diff".into(),
            is_before: "isBefore".into(),
            is_after: "isAfter".into(),
            is_same: "isSame".into(),
        }
    }
}

/// The owners whose values live in the native engine (`values.rs`): a class that lists vector
/// properties its accessors answer from native storage, and the hooks that read and write one
/// component of them. (Owned values of every other class are chisel's, by the declared types.)
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CompWrite {
    /// Schemas 1 and 2: the SDK's helpers `__compWrite` / `__compOp`, which the component writes
    /// were lowered to. The helpers are chisel's own since schema 3 (`values.rs`): a manifest that
    /// names them is read, and the names ignored.
    pub write: String,
    pub op: String,
    /// The owner's instance hook that writes one component (`_writeComp(prop, axis, v)`).
    pub hook: String,
    /// The owner's instance hook that reads one (`_readComp(prop, axis)`), if it has one: without
    /// it a component is read through the property's getter.
    pub read: String,
    /// The owner's static list of routed props (`static _comps = ["velocity"]`), stripped once read.
    pub list: String,
    /// The components of a routed prop whose getter declares no struct class as its result.
    pub axes: Vec<String>,
}

impl Default for CompWrite {
    fn default() -> Self {
        CompWrite {
            write: "__compWrite".into(),
            op: "__compOp".into(),
            hook: "_writeComp".into(),
            read: "_readComp".into(),
            list: "_comps".into(),
            axes: strings(&["x", "y", "z", "w"]),
        }
    }
}

/// The asset macro (`graph.rs`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Assets {
    /// `asset("./x")` → the asset's URL string, at compile time.
    #[serde(rename = "macro")]
    pub macro_name: String,
}

impl Default for Assets {
    fn default() -> Self {
        Assets { macro_name: "asset".into() }
    }
}

/// The declared number types (`types.rs`): the SDK's names of `f64` and `i32`, each both a type
/// (an alias of `number`, global to the app's code) and a value, the gate function that
/// converts to it (an inject export, `+x` / `x | 0`); of the struct marker (`structs.rs`), an
/// empty interface a struct class implements; and (schema 3) of the alias that keeps a field of a
/// struct class's type a reference, `type Shared<T> = T` (`values.rs`: any other such field is a
/// value its object owns).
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

/// Compile-time evaluation (`comptime.rs`): the SDK's marker function, identity at run time, and
/// the name of the symbol a class's method is keyed by to say what its instance is as data.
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

/// `list` contains `name`.
pub fn has(list: &[String], name: &str) -> bool {
    list.iter().any(|s| s == name)
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}
