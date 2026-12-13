//! Host imports: a host's native functions reached as named imports of a module that is no file,
//! `import { setPosition, getLayer } from "host:gl"` (modelled on WebAssembly's imports).
//!
//! **The table** ([`Host`], the request's `host`): each bridge by its name (`gl` in `host:gl`), the
//! global object the JS hosts install for it (`_creator`), the minimum level the build targets
//! (`min`), and its members, each with the level it came in (`since`, 1 by default), whether a host
//! may lack it whatever its level (`optional`), whether it is a data property read on the global
//! (`property`: `_creator.backend`, which a host may change in place, so never an import), and its
//! signature (`params`, `result`: the [`Kind`] vocabulary, `?` after a type for one that may be
//! missing; a member without them is untyped). A member whose `since` is at most the bridge's `min`
//! and that is not `optional` is *present*: every host the build targets has it.
//!
//! **In the module graph** each bridge an import names is a module of its
//! own (`host:gl`, a module of the graph with no file, [`crate::graph::ModuleInfo::host`]): one
//! binding per member a module names, `const setPosition = _creator.setPosition`, exported as the
//! member. The linker treats it as any module, so the imports of every module are one binding
//! (deduplicated), renamed, re-exported, tree-shaken (an import nothing reaches is dropped) and
//! minified as bindings are. What ships of these bindings becomes, after the tree-shaking, the
//! bundle's import declarations (`import { setPosition } from "host:gl"`, at its top: [`hoist`]):
//! the tree a back end compiles ([`crate::Tree`], with [`Tree::host`](crate::Tree::host)) has them
//! as written, for its own import table; the text is the JS lowering ([`lower`]).
//!
//! **The JS lowering**: every import the bundle keeps is read once, before any module's code runs,
//! into a bundle-level `const` (`const $0 = typeof _creator > "u" ? void 0 : _creator, a =
//! $0?.setPosition, …`): a call is a call of a local, with no lookup of the global or of the member.
//! A bridge whose global the host does not define (a host built without that engine) leaves its
//! imports `undefined`: the bundle loads, a presence test is false, and a call fails where it is
//! made (`a is not a function`). The function is called with `this` undefined, as an imported
//! function is: the hosts' bridge functions do not read `this`. What it costs: the reads at load
//! (one per import the bundle keeps), and a member a host would install on the global after the
//! bundle has started is not seen; a data property is never cached (it is not an import).
//!
//! **Presence tests folded by level** ([`fold`]): after the identities are unified, a test of a
//! present import (`if (getLayer)`, `getLayer ? a : b`, `getLayer?.(x)`, `typeof getLayer ===
//! "function"`, `!getLayer`, `getLayer && …`, `getLayer || …`, `getLayer ?? …`, `getLayer != null`,
//! the same against `undefined`) is its value, and the branch it rules out goes with the define
//! folding's pass ([`crate::graph::ConstFold`]); a test of any other import stays.
//!
//! **What reads a global** ([`scan`]): code that calls a bridge on its global object
//! (`_creator.setPosition(…)`, `typeof _creatorNav`) is the code as written; what ships of it is
//! noted, so the answer says the bundle reads the global itself ([`Shipped::global`]).
//!
//! **Constant arguments** ([`args`]): for a member the table marks `args` (`local`, whose literal
//! arguments name the files a client fetches ahead), the distinct lists of constant arguments
//! ([`Const`]) of its calls in what ships, and whether any use of it is no such call
//! ([`Shipped::args`], [`Args`]): what a client cannot read in the text, which names an import by
//! its minified local.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use swc_core::atoms::Atom;
use swc_core::common::sync::Lrc;
use swc_core::common::{SourceMap, Span, Spanned, SyntaxContext, DUMMY_SP};
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitMut, VisitMutWith, VisitWith};

/// The scheme of a host import's specifier: `host:<bridge>`.
pub const SCHEME: &str = "host:";

/// The bridge a specifier names, when it is a host import's (`host:gl` → `gl`).
pub fn bridge_of(specifier: &str) -> Option<&str> {
    specifier.strip_prefix(SCHEME)
}

/// The request's `host`: the bridges a build may import from.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// Each bridge by its name, the `<name>` of `host:<name>`.
    #[serde(default)]
    pub bridges: BTreeMap<String, Bridge>,
}

/// A bridge: its global object on the JS hosts, the minimum level the build targets, its members.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Bridge {
    /// The global object a JS host installs for the bridge (`_creator`): what the JS lowering reads
    /// the imports from.
    pub global: String,
    /// The lowest level of the bridge a host this build targets has (0, the default: none is
    /// known, the bridge itself may be absent): a member whose `since` is at most this, and that is
    /// not `optional`, is on every such host, and a test of its presence is `true`.
    #[serde(default)]
    pub min: u32,
    /// The members, by name.
    #[serde(default)]
    pub members: BTreeMap<String, Member>,
}

/// A member of a bridge.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// The level the member came in (1, the default, and up): the bridge's level is its members'
    /// highest.
    #[serde(default = "first_level")]
    pub since: u32,
    /// A host may lack it whatever its level (a feature some hosts have, `motionSample`): never
    /// present, its tests stay.
    #[serde(default)]
    pub optional: bool,
    /// A data property of the global (`backend`), read on every access (a host may change it in
    /// place): never an import, a read of it stays a read of the global.
    #[serde(default)]
    pub property: bool,
    /// The parameters' types, in order (absent: not declared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Vec<Type>>,
    /// The result's type (absent: not declared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Type>,
    /// Collect the member's constant arguments: [`Shipped::args`] reports, for the bundle that
    /// ships, the distinct lists of constant arguments it is called with and whether any use of it
    /// is no such call ([`args`]). Not for a `property`.
    #[serde(default)]
    pub args: bool,
}

fn first_level() -> u32 {
    1
}

impl Default for Member {
    fn default() -> Member {
        Member { since: 1, optional: false, property: false, params: None, result: None, args: false }
    }
}

impl Member {
    /// Whether every host of a bridge whose minimum level is `min` has it.
    pub fn present(&self, min: u32) -> bool {
        !self.optional && !self.property && self.since <= min
    }
}

impl Bridge {
    /// The bridge's level: its members' highest `since` (0 for a bridge with no member).
    pub fn level(&self) -> u32 {
        self.members.values().map(|m| m.since).max().unwrap_or(0)
    }
}

/// A type of a host function's parameter or result: a [`Kind`], and whether the value may be
/// missing (`"string?"`: a parameter that may be left out, a result that may be `null` or
/// `undefined`). On the wire, its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Type {
    pub kind: Kind,
    pub optional: bool,
}

/// The types the table names: numbers by their width, `bool`, `string`, the typed arrays and
/// `ArrayBuffer` by their JS names, `function` (a callback), `any` (a JS value as it is: an object,
/// a host object, a union), `rest` (the last parameter only: `...args`), `void` (a result only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
    Bool,
    String,
    Void,
    Any,
    Function,
    Rest,
    Int8Array,
    Uint8Array,
    Uint8ClampedArray,
    Int16Array,
    Uint16Array,
    Int32Array,
    Uint32Array,
    Float32Array,
    Float64Array,
    BigInt64Array,
    BigUint64Array,
    ArrayBuffer,
}

const KINDS: [(Kind, &str); 28] = [
    (Kind::I8, "i8"),
    (Kind::U8, "u8"),
    (Kind::I16, "i16"),
    (Kind::U16, "u16"),
    (Kind::I32, "i32"),
    (Kind::U32, "u32"),
    (Kind::I64, "i64"),
    (Kind::U64, "u64"),
    (Kind::F32, "f32"),
    (Kind::F64, "f64"),
    (Kind::Bool, "bool"),
    (Kind::String, "string"),
    (Kind::Void, "void"),
    (Kind::Any, "any"),
    (Kind::Function, "function"),
    (Kind::Rest, "rest"),
    (Kind::Int8Array, "Int8Array"),
    (Kind::Uint8Array, "Uint8Array"),
    (Kind::Uint8ClampedArray, "Uint8ClampedArray"),
    (Kind::Int16Array, "Int16Array"),
    (Kind::Uint16Array, "Uint16Array"),
    (Kind::Int32Array, "Int32Array"),
    (Kind::Uint32Array, "Uint32Array"),
    (Kind::Float32Array, "Float32Array"),
    (Kind::Float64Array, "Float64Array"),
    (Kind::BigInt64Array, "BigInt64Array"),
    (Kind::BigUint64Array, "BigUint64Array"),
    (Kind::ArrayBuffer, "ArrayBuffer"),
];

impl Kind {
    /// Its name in the table.
    pub fn name(self) -> &'static str {
        KINDS.iter().find(|(k, _)| *k == self).map(|(_, n)| *n).unwrap_or("any")
    }

    /// The kind a name names.
    pub fn parse(name: &str) -> Option<Kind> {
        KINDS.iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
    }
}

impl TryFrom<String> for Type {
    type Error = String;
    fn try_from(text: String) -> Result<Type, String> {
        let (name, optional) = match text.strip_suffix('?') {
            Some(n) => (n, true),
            None => (text.as_str(), false),
        };
        match Kind::parse(name) {
            Some(kind) => Ok(Type { kind, optional }),
            None => Err(format!("unknown host type \"{text}\" (the types: {}, each with `?` for a value that may be missing)", KINDS.iter().map(|(_, n)| *n).collect::<Vec<_>>().join(", "))),
        }
    }
}

impl From<Type> for String {
    fn from(t: Type) -> String {
        format!("{}{}", t.kind.name(), if t.optional { "?" } else { "" })
    }
}

/// Whether `name` is an identifier JS can write (a member name, a global's).
fn ident_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$') && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

const RESERVED: &[&str] = &[
    "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "enum", "export", "extends", "false", "finally", "for",
    "function", "if", "implements", "import", "in", "instanceof", "interface", "let", "new", "null", "package", "private", "protected", "public", "return", "static", "super",
    "switch", "this", "throw", "true", "try", "typeof", "var", "void", "while", "with", "yield", "arguments", "eval", "undefined",
];

/// The name of a member's binding in its bridge's module: the member's own, but for a word a
/// binding cannot be (`delete` → `delete$`).
fn binding_name(member: &str) -> String {
    if RESERVED.contains(&member) {
        format!("{member}$")
    } else {
        member.to_string()
    }
}

impl Host {
    /// The table's errors, one a line: a bridge's global or a member's name that is no identifier,
    /// two bridges of one global, a level of 0, a property with a signature or `args`, `void` as a
    /// parameter.
    pub fn check(&self) -> Result<(), String> {
        let mut errors = Vec::new();
        let mut globals: HashMap<&str, &str> = HashMap::new();
        for (name, b) in &self.bridges {
            if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '`') {
                errors.push(format!("host: the bridge name \"{name}\" is not one a specifier can name (`host:<name>`)"));
            }
            if !ident_name(&b.global) {
                errors.push(format!("host: the global of the bridge \"{name}\", \"{}\", is not an identifier", b.global));
            } else if let Some(other) = globals.insert(&b.global, name) {
                errors.push(format!("host: the bridges \"{other}\" and \"{name}\" have one global, `{}`", b.global));
            }
            for (m, member) in &b.members {
                if !ident_name(m) {
                    errors.push(format!("host: the member \"{m}\" of \"{name}\" is not an identifier"));
                }
                if member.since == 0 {
                    errors.push(format!("host: the member \"{m}\" of \"{name}\" has `since: 0`: levels start at 1"));
                }
                if member.property && (member.params.is_some() || member.result.is_some()) {
                    errors.push(format!("host: the member \"{m}\" of \"{name}\" is a property and has a signature"));
                }
                if member.property && member.args {
                    errors.push(format!("host: the member \"{m}\" of \"{name}\" is a property and has `args`: a property is read, not called"));
                }
                let params = member.params.as_deref().unwrap_or_default();
                if params.iter().any(|t| t.kind == Kind::Void) {
                    errors.push(format!("host: the member \"{m}\" of \"{name}\" has a `void` parameter"));
                }
                if params.iter().rev().skip(1).any(|t| t.kind == Kind::Rest) || member.result.is_some_and(|t| t.kind == Kind::Rest) {
                    errors.push(format!("host: the member \"{m}\" of \"{name}\" has `rest` elsewhere than as its last parameter"));
                }
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
    }

    /// Each bridge's global, by the bridge's name: what [`lower`] reads the imports from.
    pub fn globals(&self) -> BTreeMap<String, String> {
        self.bridges.iter().map(|(n, b)| (n.clone(), b.global.clone())).collect()
    }
}

// ---- the bridges' modules ------------------------------------------------------------------------

/// A bridge's module in the graph ([`Linked`]): its id, the contexts of its bindings and of its
/// free names, the members it binds.
#[derive(Debug, Clone)]
pub struct HostModule {
    pub bridge: String,
    pub id: usize,
    pub top: SyntaxContext,
    pub unresolved: SyntaxContext,
    pub members: BTreeSet<String>,
}

/// What a build does with the host table: the table, the bridges' modules, what the passes found
/// (`stats`) and what ships (`shipped`, `imports`; after the linker).
#[derive(Debug, Clone, Default)]
pub struct Linked {
    pub table: Host,
    /// The bridges' modules, by bridge name.
    pub modules: BTreeMap<String, HostModule>,
    /// Each member's binding, by its identity: the bridge and the member.
    pub keys: HashMap<(Atom, SyntaxContext), (String, String)>,
    pub stats: Stats,
    /// What ships of each bridge ([`Shipped`]), after the linker.
    pub shipped: BTreeMap<String, Shipped>,
    /// The imports that ship, in the order of the bundle's import declarations.
    pub imports: Vec<Import>,
    /// How many references to the globals [`hoist`] put after the declarations for `hygiene`.
    pub marks: usize,
    /// Where a member the table marks `args` is used other than by a call of constants, or its
    /// bridge's global is taken as a value (`path:line:col: bridge.member: what`, once a place):
    /// what makes [`Args::dynamic`], for `CHISEL_HOST_LOG`.
    pub dynamic: Vec<String>,
}

/// What the passes did: the presence tests, the members named.
#[derive(Debug, Clone, Default)]
pub struct Stats {
    /// Presence tests folded (the member present), and kept.
    pub folded: usize,
    pub kept: usize,
    /// The members the modules name, each once (every module's, what ships or not).
    pub members: usize,
}

/// What ships of a bridge: the members imported, whether the bundle also reads the global itself
/// (a call on it, a data property, a test of the whole bridge), and the calls of the
/// members the table marks `args`.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Shipped {
    pub imports: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub global: bool,
    /// For each member the table marks `args` ([`Member::args`]) that the bundle calls or could
    /// call, by name: its calls' constant arguments ([`Args`]). Empty, and absent on the wire,
    /// with no member marked.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Args>,
}

/// The calls of a member the table marks `args`, in the bundle that ships (after the
/// tree-shaking): what [`args`] finds. On the wire `{ "calls": [["lit"], …], "dynamic": true }`.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Args {
    /// The distinct lists of arguments of its calls whose every argument is a constant
    /// ([`Const`]), in order: lexicographically, a list before the longer ones it begins.
    pub calls: Vec<Vec<Const>>,
    /// Whether `calls` may not be all: a call with an argument that is no constant or a spread, a
    /// use of the member that is no call (its value taken, passed on, `new`, a tagged template, a
    /// read on the global not called), or the bridge's global itself taken as a value or read by a
    /// computed member (any member may be called through it). Absent on the wire when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
}

/// An argument the bundle has as a constant where a member is called ([`Args`]): what the
/// bundle's text has at that point as a literal, the earlier passes' folding included (a `define`
/// substituted, a `comptime` call folded), and no more: a string literal and a template literal
/// with no substitution (as their value; one with a lone surrogate is none), a number literal and
/// its negation, `true` / `false`, `null`. Not a name, even a `const` of a literal, nor any other
/// expression (`"a" + "b"`, `undefined`, `void 0`, a bigint, an array). Ordered `null`, the
/// booleans, the numbers, the strings (by their code points). On the wire, the JSON value; a
/// number that is an integer (and no `-0`) as one.
#[derive(Debug, Clone)]
pub enum Const {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
}

impl Const {
    /// The constant `e` is, parentheses aside.
    pub fn of(e: &Expr) -> Option<Const> {
        let number = |n: &Number, sign: f64| n.value.is_finite().then_some(Const::Num(sign * n.value));
        match unparen(e) {
            Expr::Lit(Lit::Str(s)) => s.value.as_str().map(|s| Const::Str(s.to_string())),
            Expr::Lit(Lit::Num(n)) => number(n, 1.0),
            Expr::Lit(Lit::Bool(b)) => Some(Const::Bool(b.value)),
            Expr::Lit(Lit::Null(_)) => Some(Const::Null),
            Expr::Unary(u) if u.op == UnaryOp::Minus => match unparen(&u.arg) {
                Expr::Lit(Lit::Num(n)) => number(n, -1.0),
                _ => None,
            },
            Expr::Tpl(t) if t.exprs.is_empty() => match t.quasis.as_slice() {
                [q] => q.cooked.as_ref()?.as_str().map(|s| Const::Str(s.to_string())),
                _ => None,
            },
            _ => None,
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Const::Null => 0,
            Const::Bool(_) => 1,
            Const::Num(_) => 2,
            Const::Str(_) => 3,
        }
    }
}

impl Ord for Const {
    fn cmp(&self, other: &Const) -> std::cmp::Ordering {
        match (self, other) {
            (Const::Bool(a), Const::Bool(b)) => a.cmp(b),
            (Const::Num(a), Const::Num(b)) => a.total_cmp(b),
            (Const::Str(a), Const::Str(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

impl PartialOrd for Const {
    fn partial_cmp(&self, other: &Const) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Const {
    fn eq(&self, other: &Const) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Const {}

impl Serialize for Const {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Const::Null => s.serialize_unit(),
            Const::Bool(b) => s.serialize_bool(*b),
            // An integer as one (`1`, not `1.0`), within the range a double holds every integer of.
            Const::Num(n) if n.fract() == 0.0 && n.abs() < 9007199254740992.0 && !(*n == 0.0 && n.is_sign_negative()) => s.serialize_i64(*n as i64),
            Const::Num(n) => s.serialize_f64(*n),
            Const::Str(t) => s.serialize_str(t),
        }
    }
}

/// An import the bundle keeps, with what the table says of it: what a back end that links the
/// imports itself needs beside the tree's declarations ([`crate::Tree::host`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub bridge: String,
    pub member: String,
    /// The bridge's global on the JS hosts (what [`lower`] reads the import from).
    pub global: String,
    /// The member's level, and the bridge's minimum the build targets.
    pub since: u32,
    pub min: u32,
    pub optional: bool,
    pub params: Option<Vec<Type>>,
    pub result: Option<Type>,
}

/// Each bridge's global, by the bridge's name, of the imports `imports` (a tree's,
/// [`crate::Tree::host`]): what a back end that does not link the imports itself lowers them with
/// ([`lower`]).
pub fn globals_of(imports: &[Import]) -> BTreeMap<String, String> {
    imports.iter().map(|i| (i.bridge.clone(), i.global.clone())).collect()
}

impl Import {
    /// Every host the build targets has it: a host without it cannot run the bundle; any other
    /// import may be missing, and is then `undefined` (a test of it false, a call a `TypeError`).
    pub fn required(&self) -> bool {
        !self.optional && self.since <= self.min
    }
}

impl Linked {
    /// The table's bridges with fresh contexts for their modules (inside the build's `GLOBALS`).
    pub fn new(table: &Host) -> Linked {
        use swc_core::common::Mark;
        let mut modules = BTreeMap::new();
        for name in table.bridges.keys() {
            let top = SyntaxContext::empty().apply_mark(Mark::new());
            let unresolved = SyntaxContext::empty().apply_mark(Mark::new());
            modules.insert(name.clone(), HostModule { bridge: name.clone(), id: usize::MAX, top, unresolved, members: BTreeSet::new() });
        }
        Linked { table: table.clone(), modules, ..Default::default() }
    }

    /// The identity of a member's binding.
    pub fn key(&self, bridge: &str, member: &str) -> Option<(Atom, SyntaxContext)> {
        Some((Atom::from(binding_name(member)), self.modules.get(bridge)?.top))
    }

    /// The source of a bridge's module: a binding per member it binds, `const m = <global>.m`,
    /// exported as the member; and its exports.
    pub(crate) fn module_of(&mut self, bridge: &str) -> (Module, HashMap<String, String>) {
        let global = &self.table.bridges[bridge].global;
        let hm = &self.modules[bridge];
        let mut body = Vec::new();
        let mut exports = HashMap::new();
        for member in &hm.members {
            let local = binding_name(member);
            let init = Expr::Member(MemberExpr {
                span: DUMMY_SP,
                obj: Box::new(Expr::Ident(Ident::new(Atom::from(global.as_str()), DUMMY_SP, hm.unresolved))),
                prop: MemberProp::Ident(IdentName::new(Atom::from(member.as_str()), DUMMY_SP)),
            });
            body.push(ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(VarDecl {
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                kind: VarDeclKind::Const,
                declare: false,
                decls: vec![VarDeclarator {
                    span: DUMMY_SP,
                    name: Pat::Ident(BindingIdent { id: Ident::new(Atom::from(local.as_str()), DUMMY_SP, hm.top), type_ann: None }),
                    init: Some(Box::new(init)),
                    definite: false,
                }],
            })))));
            exports.insert(member.clone(), local.clone());
            self.keys.insert((Atom::from(local), hm.top), (bridge.to_string(), member.clone()));
        }
        (Module { span: DUMMY_SP, body, shebang: None }, exports)
    }

    /// Whether the binding `key` is a member's that every host the build targets has (`Some(true)`),
    /// one that may be missing (`Some(false)`), or no member's (`None`).
    fn present(&self, key: &(Atom, SyntaxContext)) -> Option<bool> {
        let (bridge, member) = self.keys.get(key)?;
        let b = &self.table.bridges[bridge];
        Some(b.members.get(member).is_some_and(|m| m.present(b.min)))
    }
}

// ---- presence tests folded by level -----------------------------------------------------------

/// Folds the presence tests of present imports in every module but the bridges' own (after the
/// identities are unified: a member's every reference is its binding's identity), then the
/// branches they decide; counts what it folded and what it kept in `linked.stats`.
pub(crate) fn fold(graph: &mut crate::graph::ModuleGraph) {
    let Some(mut linked) = graph.host.take() else { return };
    let (mut folded, mut kept) = (0, 0);
    for m in graph.modules.iter_mut().filter(|m| m.host.is_none()) {
        let mut f = Fold { linked: &linked, changed: false, folded: 0, kept: 0 };
        m.module.visit_mut_with(&mut f);
        folded += f.folded;
        kept += f.kept;
        if f.changed {
            m.module.visit_mut_with(&mut crate::graph::ConstFold);
        }
    }
    linked.stats.folded += folded;
    linked.stats.kept += kept;
    graph.host = Some(linked);
}

struct Fold<'a> {
    linked: &'a Linked,
    changed: bool,
    folded: usize,
    kept: usize,
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => unparen(&p.expr),
        other => other,
    }
}

fn boolean(value: bool, span: Span) -> Expr {
    Expr::Lit(Lit::Bool(Bool { span, value }))
}

/// `undefined`, `void 0`, `null`: what a member's value is compared with to test it.
fn nullish(e: &Expr) -> Option<bool /* null */> {
    match unparen(e) {
        Expr::Lit(Lit::Null(_)) => Some(true),
        Expr::Ident(id) if id.sym == "undefined" => Some(false),
        Expr::Unary(u) if u.op == UnaryOp::Void && matches!(unparen(&u.arg), Expr::Lit(_)) => Some(false),
        _ => None,
    }
}

impl Fold<'_> {
    /// Whether `e` (parentheses aside) is an import: present or not; `None` for anything else.
    fn import(&self, e: &Expr) -> Option<bool> {
        match unparen(e) {
            Expr::Ident(id) => self.linked.present(&(id.sym.clone(), id.ctxt)),
            _ => None,
        }
    }

    /// `e` tested: `Some(true)` folds it, `Some(false)` is a test that stays, `None` no test.
    fn tested(&mut self, e: &Expr) -> bool {
        match self.import(e) {
            Some(true) => {
                self.folded += 1;
                self.changed = true;
                true
            }
            Some(false) => {
                self.kept += 1;
                false
            }
            None => false,
        }
    }

    /// The value of a comparison that tests an import's presence, when the import is present:
    /// `typeof X === "function"` (and `"undefined"`), `X != null`, `X === undefined`, either way
    /// round, `==` / `!=` / `===` / `!==` (a function is neither `null` nor `undefined`).
    fn comparison(&mut self, b: &BinExpr) -> Option<bool> {
        let negated = match b.op {
            BinaryOp::EqEq | BinaryOp::EqEqEq => false,
            BinaryOp::NotEq | BinaryOp::NotEqEq => true,
            _ => return None,
        };
        for (x, y) in [(&b.left, &b.right), (&b.right, &b.left)] {
            // `typeof X === "<what>"`
            if let (Expr::Unary(u), Expr::Lit(Lit::Str(s))) = (unparen(x), unparen(y)) {
                if u.op == UnaryOp::TypeOf && self.import(&u.arg).is_some() {
                    let what = s.value.as_str()?;
                    if (what != "function" && what != "undefined") || !self.tested(&u.arg) {
                        return None;
                    }
                    return Some((what == "function") != negated);
                }
            }
            // `X == null`, `X === undefined`, …
            if self.import(x).is_some() && nullish(y).is_some() {
                return self.tested(x).then_some(negated);
            }
        }
        None
    }
}

impl VisitMut for Fold<'_> {
    fn visit_mut_expr(&mut self, e: &mut Expr) {
        e.visit_mut_children_with(self);
        let span = e.span();
        let folded: Option<Expr> = match e {
            Expr::Unary(u) if u.op == UnaryOp::Bang && self.tested(&u.arg) => Some(boolean(false, span)),
            Expr::Bin(b) if b.op == BinaryOp::LogicalAnd && self.tested(&b.left) => Some(*b.right.clone()),
            Expr::Bin(b) if matches!(b.op, BinaryOp::LogicalOr | BinaryOp::NullishCoalescing) && self.tested(&b.left) => Some(*b.left.clone()),
            Expr::Bin(b) => self.comparison(b).map(|v| boolean(v, span)),
            Expr::Cond(c) if self.tested(&c.test) => Some(*c.cons.clone()),
            // `X?.(…)`, `X?.y`: the chain's first link on a present import is no optional one.
            Expr::OptChain(o) if o.optional => match &*o.base {
                OptChainBase::Call(c) if self.tested(&c.callee) => {
                    Some(Expr::Call(CallExpr { span: c.span, ctxt: c.ctxt, callee: Callee::Expr(c.callee.clone()), args: c.args.clone(), type_args: c.type_args.clone() }))
                }
                OptChainBase::Member(m) if self.tested(&m.obj) => Some(Expr::Member(m.clone())),
                _ => None,
            },
            _ => None,
        };
        if let Some(f) = folded {
            *e = f;
        }
    }

    fn visit_mut_if_stmt(&mut self, s: &mut IfStmt) {
        s.visit_mut_children_with(self);
        if self.tested(&s.test) {
            *s.test = boolean(true, s.test.span());
        }
    }
}

// ---- after the linker: the declarations, and what reads a global ------------------------------

/// `item`, when it is a member's binding in its bridge's module (`const m = G.m`): the binding,
/// its bridge and its member.
fn host_decl<'i, 'l>(item: &'i ModuleItem, linked: &'l Linked) -> Option<(&'i Ident, &'l (String, String))> {
    let ModuleItem::Stmt(Stmt::Decl(Decl::Var(v))) = item else { return None };
    let [d] = v.decls.as_slice() else { return None };
    let Pat::Ident(b) = &d.name else { return None };
    Some((&b.id, linked.keys.get(&(b.id.sym.clone(), b.id.ctxt))?))
}

/// The bridges' bindings that ship (`const m = G.m` of a bridge's module, in the linked `body`)
/// become the bundle's import declarations, at its top, one a bridge (`import { m } from
/// "host:gl"`; the binding's identity stays the import's local name); what ships is noted in
/// `linked` (`shipped`, `imports`).
pub(crate) fn hoist(body: &mut Vec<ModuleItem>, linked: &mut Linked) {
    let mut by_bridge: BTreeMap<String, Vec<(String, Ident)>> = BTreeMap::new();
    body.retain(|item| {
        let Some((id, (bridge, member))) = host_decl(item, linked) else { return true };
        by_bridge.entry(bridge.clone()).or_default().push((member.clone(), id.clone()));
        false
    });
    let mut decls = Vec::new();
    // A reference to each bridge's global after the declarations, for `hygiene` alone (it renames a
    // top-level binding of the global's name, which would hide the global from the lowering), taken
    // out after it ([`unmark`]).
    let mut marks = Vec::new();
    for (bridge, mut members) in by_bridge {
        let global = Ident::new(Atom::from(linked.table.bridges[&bridge].global.as_str()), DUMMY_SP, linked.modules[&bridge].unresolved);
        marks.push(ModuleItem::Stmt(Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(Expr::Ident(global)) })));
        members.sort_by(|a, b| a.0.cmp(&b.0));
        let b = &linked.table.bridges[&bridge];
        let shipped = linked.shipped.entry(bridge.clone()).or_default();
        let mut specifiers = Vec::new();
        for (member, local) in members {
            let m = b.members.get(&member).cloned().unwrap_or_default();
            linked.imports.push(Import { bridge: bridge.clone(), member: member.clone(), global: b.global.clone(), since: m.since, min: b.min, optional: m.optional, params: m.params, result: m.result });
            shipped.imports.push(member.clone());
            let imported = (local.sym != *member).then(|| ModuleExportName::Ident(Ident::new_no_ctxt(Atom::from(member.as_str()), DUMMY_SP)));
            specifiers.push(ImportSpecifier::Named(ImportNamedSpecifier { span: DUMMY_SP, local, imported, is_type_only: false }));
        }
        decls.push(ModuleItem::ModuleDecl(ModuleDecl::Import(ImportDecl {
            span: DUMMY_SP,
            specifiers,
            src: Box::new(Str { span: DUMMY_SP, value: format!("{SCHEME}{bridge}").into(), raw: None }),
            type_only: false,
            with: None,
            phase: ImportPhase::Evaluation,
        })));
    }
    linked.marks = marks.len();
    decls.extend(marks);
    body.splice(0..0, decls);
}

/// Takes out the references [`hoist`] put after the declarations for `hygiene`.
pub(crate) fn unmark(module: &mut Module, linked: &Linked) {
    let imports = module.body.iter().take_while(|i| matches!(i, ModuleItem::ModuleDecl(ModuleDecl::Import(_)))).count();
    module.body.drain(imports..imports + linked.marks);
}

/// Notes in `linked.shipped` the bridges whose global object what ships reads itself (`body`, the
/// bridges' own bindings aside): a call on the global (`_creator.setPosition(…)`), a data property
/// (`_creator.backend`), a test of the whole bridge (`typeof _creatorNav`), the global as a value.
pub(crate) fn scan(body: &[ModuleItem], unresolved: &HashSet<SyntaxContext>, linked: &mut Linked) {
    struct Reads<'a> {
        by_global: HashMap<Atom, &'a str>,
        unresolved: &'a HashSet<SyntaxContext>,
        read: BTreeSet<String>,
    }
    impl Visit for Reads<'_> {
        fn visit_ident(&mut self, id: &Ident) {
            if self.unresolved.contains(&id.ctxt) {
                if let Some(bridge) = self.by_global.get(&id.sym) {
                    self.read.insert(bridge.to_string());
                }
            }
        }
    }
    let by_global = linked.table.bridges.iter().map(|(n, b)| (Atom::from(b.global.as_str()), n.as_str())).collect();
    let mut r = Reads { by_global, unresolved, read: BTreeSet::new() };
    for item in body.iter().filter(|i| host_decl(i, linked).is_none()) {
        item.visit_with(&mut r);
    }
    for bridge in r.read {
        linked.shipped.entry(bridge).or_default().global = true;
    }
}

// ---- the constant arguments of the members marked `args` ----------------------------------------

/// The calls of the members the table marks `args` in what ships (the linked `body`, after the
/// tree-shaking, before the minifier: the same for every output), into `linked.shipped` (each
/// member's [`Args`]) and, for the log, `linked.dynamic`. A member is called by its import's
/// binding (whatever a module calls it: a renamed import and a re-export are one binding by now)
/// or by name on its bridge's global (`G.m(…)`, `G["m"](…)`, `G?.m(…)`, code that calls the bridge
/// on its global), either as `f(…)` or `f?.(…)`. A call whose every argument is a constant ([`Const::of`]) adds its list; any other
/// call, and any other use of the member, makes it `dynamic`, but for a test of its presence
/// (`typeof m`, `!m`, `void m`, `m` compared with `==` / `!=` / `===` / `!==`, `m` as the test of an
/// `if` or a `?:`, the left of `&&`, and those of `&&` / `||` / `??` / `!` / `?:` in such a test)
/// and a write of `G.m` (which calls nothing). The bridge's global taken as a value or read by a
/// computed member makes each marked member of the bridge `dynamic`; a test of the whole bridge
/// (`typeof G`, `if (G)`) does not. Nothing to do with no member marked.
pub(crate) fn args(cm: &Lrc<SourceMap>, body: &[ModuleItem], unresolved: &HashSet<SyntaxContext>, linked: &mut Linked) {
    let mut marked: HashMap<(Atom, SyntaxContext), (String, String)> = HashMap::new();
    let mut globals: HashMap<Atom, String> = HashMap::new();
    for (bridge, b) in &linked.table.bridges {
        for (name, _) in b.members.iter().filter(|(_, m)| m.args) {
            if let Some(key) = linked.key(bridge, name) {
                marked.insert(key, (bridge.clone(), name.clone()));
                globals.insert(Atom::from(b.global.as_str()), bridge.clone());
            }
        }
    }
    if marked.is_empty() {
        return;
    }
    let mut c = Calls { marked: &marked, globals: &globals, table: &linked.table, unresolved, found: BTreeMap::new(), escaped: BTreeMap::new(), places: Vec::new() };
    for item in body.iter().filter(|i| host_decl(i, linked).is_none()) {
        item.visit_with(&mut c);
    }
    let Calls { mut found, escaped, mut places, .. } = c;
    // The global taken as a value: any marked member of the bridge may be called through it.
    for (bridge, at) in escaped {
        for (name, _) in linked.table.bridges[&bridge].members.iter().filter(|(_, m)| m.args) {
            found.entry((bridge.clone(), name.clone())).or_default().1 = true;
            places.push((at, format!("{bridge}.{name}: the global `{}` taken as a value or read by a computed member", linked.table.bridges[&bridge].global)));
        }
    }
    for ((bridge, member), (calls, dynamic)) in found {
        linked.shipped.entry(bridge).or_default().args.insert(member, Args { calls: calls.into_iter().collect(), dynamic });
    }
    let mut seen = HashSet::new();
    for (span, what) in places {
        let place = match cm.try_lookup_char_pos(span.lo) {
            Ok(l) if !span.is_dummy() => format!("{}:{}:{}", l.file.name, l.line, l.col.0 + 1),
            _ => "(no place)".to_string(),
        };
        let line = format!("{place}: {what}");
        if seen.insert(line.clone()) {
            linked.dynamic.push(line);
        }
    }
}

/// What [`args`] finds of a marked member: its lists of constants, whether it is `dynamic`.
type Found = (BTreeSet<Vec<Const>>, bool);

/// [`args`]'s walk over what ships.
struct Calls<'a> {
    /// The marked members' bindings, by identity: the bridge and the member.
    marked: &'a HashMap<(Atom, SyntaxContext), (String, String)>,
    /// The globals of the bridges with a marked member: the bridge.
    globals: &'a HashMap<Atom, String>,
    table: &'a Host,
    unresolved: &'a HashSet<SyntaxContext>,
    /// Each marked member called or used: its lists of constants, whether it is `dynamic`.
    found: BTreeMap<(String, String), Found>,
    /// The bridges whose global is taken as a value, with the first place.
    escaped: BTreeMap<String, Span>,
    /// What made a member `dynamic`, and where.
    places: Vec<(Span, String)>,
}

/// A member's name, when it is static (`.m`, `["m"]`).
fn prop_name(p: &MemberProp) -> Option<String> {
    match p {
        MemberProp::Ident(n) => Some(n.sym.to_string()),
        MemberProp::Computed(c) => match unparen(&c.expr) {
            Expr::Lit(Lit::Str(s)) => s.value.as_str().map(str::to_string),
            _ => None,
        },
        MemberProp::PrivateName(_) => None,
    }
}

impl Calls<'_> {
    /// The bridge whose global `e` (parentheses aside) is, a free name.
    fn global(&self, e: &Expr) -> Option<String> {
        match unparen(e) {
            Expr::Ident(id) if self.unresolved.contains(&id.ctxt) => self.globals.get(&id.sym).cloned(),
            _ => None,
        }
    }

    /// `G.m` / `G["m"]` of a marked member on its bridge's global.
    fn on_global(&self, m: &MemberExpr) -> Option<(String, String)> {
        let bridge = self.global(&m.obj)?;
        let name = prop_name(&m.prop)?;
        self.table.bridges[&bridge].members.get(&name).filter(|x| x.args).map(|_| (bridge, name))
    }

    /// The marked member `e` (parentheses aside) is: its import's binding, `G.m`, `G["m"]`,
    /// `G?.m`.
    fn member(&self, e: &Expr) -> Option<(String, String)> {
        match unparen(e) {
            Expr::Ident(id) => self.marked.get(&(id.sym.clone(), id.ctxt)).cloned(),
            Expr::Member(m) => self.on_global(m),
            Expr::OptChain(o) => match &*o.base {
                OptChainBase::Member(m) => self.on_global(m),
                OptChainBase::Call(_) => None,
            },
            _ => None,
        }
    }

    /// `e` is a marked member or a bridge's global: what a test of its presence tests.
    fn tested(&self, e: &Expr) -> bool {
        self.member(e).is_some() || self.global(e).is_some()
    }

    fn dynamic(&mut self, key: (String, String), at: Span, what: &str) {
        self.places.push((at, format!("{}.{}: {what}", key.0, key.1)));
        self.found.entry(key).or_default().1 = true;
    }

    /// A call of `key` with `args`: their constants, or `dynamic`.
    fn call(&mut self, key: (String, String), args: &[ExprOrSpread], at: Span) {
        let list: Option<Vec<Const>> = args.iter().map(|a| if a.spread.is_some() { None } else { Const::of(&a.expr) }).collect();
        match list {
            Some(list) => _ = self.found.entry(key).or_default().0.insert(list),
            None => self.dynamic(key, at, "a call with an argument that is no constant"),
        }
        args.visit_with(self);
    }

    /// `e` tested for its truth: the member or the global there is a presence test, as are `&&`,
    /// `||`, `??`, `!` and `?:` of tests.
    fn test(&mut self, e: &Expr) {
        match e {
            Expr::Paren(p) => self.test(&p.expr),
            Expr::Unary(u) if u.op == UnaryOp::Bang => self.test(&u.arg),
            Expr::Bin(b) if matches!(b.op, BinaryOp::LogicalAnd | BinaryOp::LogicalOr | BinaryOp::NullishCoalescing) => {
                self.test(&b.left);
                self.test(&b.right);
            }
            Expr::Cond(c) => {
                self.test(&c.test);
                self.test(&c.cons);
                self.test(&c.alt);
            }
            other if self.tested(other) => {}
            other => other.visit_with(self),
        }
    }

    /// `e` is a member of a bridge's global written (`G.m = …`, `G.m++`, `delete G.m`, a
    /// destructuring target): no call.
    fn written(&self, e: &Expr) -> bool {
        matches!(unparen(e), Expr::Member(m) if self.global(&m.obj).is_some())
    }
}

impl Visit for Calls<'_> {
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if let Callee::Expr(e) = &c.callee {
            if let Some(key) = self.member(e) {
                return self.call(key, &c.args, c.span);
            }
        }
        c.visit_children_with(self);
    }

    /// `m?.(…)`, `G?.m(…)`, `G.m?.(…)`.
    fn visit_opt_call(&mut self, c: &OptCall) {
        if let Some(key) = self.member(&c.callee) {
            return self.call(key, &c.args, c.span);
        }
        c.visit_children_with(self);
    }

    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        match u.op {
            UnaryOp::TypeOf | UnaryOp::Void if self.tested(&u.arg) => {}
            UnaryOp::Bang => self.test(&u.arg),
            UnaryOp::Delete if self.written(&u.arg) => {}
            _ => u.visit_children_with(self),
        }
    }

    fn visit_bin_expr(&mut self, b: &BinExpr) {
        match b.op {
            BinaryOp::LogicalAnd => {
                self.test(&b.left);
                b.right.visit_with(self);
            }
            BinaryOp::EqEq | BinaryOp::NotEq | BinaryOp::EqEqEq | BinaryOp::NotEqEq => {
                for side in [&b.left, &b.right] {
                    if !self.tested(side) {
                        side.visit_with(self);
                    }
                }
            }
            _ => b.visit_children_with(self),
        }
    }

    fn visit_cond_expr(&mut self, c: &CondExpr) {
        self.test(&c.test);
        c.cons.visit_with(self);
        c.alt.visit_with(self);
    }

    fn visit_if_stmt(&mut self, s: &IfStmt) {
        self.test(&s.test);
        s.cons.visit_with(self);
        s.alt.visit_with(self);
    }

    /// A member read on a global, not called (calls are taken above): a marked one is `dynamic`;
    /// a computed member may be any.
    fn visit_member_expr(&mut self, m: &MemberExpr) {
        let Some(bridge) = self.global(&m.obj) else { return m.visit_children_with(self) };
        match prop_name(&m.prop) {
            Some(name) => {
                if self.table.bridges[&bridge].members.get(&name).is_some_and(|x| x.args) {
                    self.dynamic((bridge, name), m.span, "read on the global, not called");
                }
            }
            None => {
                self.escaped.entry(bridge).or_insert(m.span);
                m.prop.visit_with(self);
            }
        }
    }

    /// A marked member's binding anywhere else: its value taken (`const f = m`, `g(m)`, `{ m }`,
    /// `m.call(…)`, `new m()`, a tag); a bridge's global: the global taken as a value.
    fn visit_ident(&mut self, id: &Ident) {
        if let Some(key) = self.marked.get(&(id.sym.clone(), id.ctxt)) {
            self.dynamic(key.clone(), id.span, "its value taken, not called");
        } else if let Some(bridge) = self.unresolved.contains(&id.ctxt).then(|| self.globals.get(&id.sym)).flatten() {
            self.escaped.entry(bridge.clone()).or_insert(id.span);
        }
    }

    fn visit_simple_assign_target(&mut self, t: &SimpleAssignTarget) {
        match t {
            SimpleAssignTarget::Member(m) if self.global(&m.obj).is_some() => {
                if let MemberProp::Computed(c) = &m.prop {
                    c.visit_with(self);
                }
            }
            other => other.visit_children_with(self),
        }
    }

    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if !self.written(&u.arg) {
            u.visit_children_with(self);
        }
    }

    fn visit_pat(&mut self, p: &Pat) {
        match p {
            Pat::Expr(e) if self.written(e) => {}
            other => other.visit_children_with(self),
        }
    }
}

// ---- the JS lowering ------------------------------------------------------------------------------

/// The JS lowering of a module's host import declarations (`import { m as a } from "host:gl"`,
/// what [`hoist`] wrote, at the module's top): one `const` in their place that reads each import
/// once from its bridge's global (`globals`: bridge → global), `undefined` where the host does not
/// define the global: `const $0 = typeof _creator > "u" ? void 0 : _creator, a = $0?.m;`. `short`
/// names its own bindings as a minifier would (`$0`), else readably (`__host_gl`); either is a
/// name no identifier of the module has. An import of a bridge `globals` does not name stays.
pub fn lower(module: &mut Module, globals: &BTreeMap<String, String>, short: bool) {
    let has = |item: &ModuleItem| matches!(item, ModuleItem::ModuleDecl(ModuleDecl::Import(i)) if i.src.value.as_str().and_then(bridge_of).is_some_and(|b| globals.contains_key(b)));
    if !module.body.iter().any(has) {
        return;
    }
    // Every identifier the module has: what a name of the lowering must not be.
    struct Names(HashSet<Atom>);
    impl Visit for Names {
        fn visit_ident(&mut self, id: &Ident) {
            self.0.insert(id.sym.clone());
        }
    }
    let mut names = Names(HashSet::new());
    module.visit_with(&mut names);
    let mut fresh = |base: String| -> Atom {
        let mut n = 0;
        loop {
            let cand = if short { format!("${}", n) } else if n == 0 { base.clone() } else { format!("{base}{n}") };
            n += 1;
            let atom = Atom::from(cand);
            if names.0.insert(atom.clone()) {
                return atom;
            }
        }
    };
    let mut decls = Vec::new();
    let mut rest = Vec::new();
    for item in std::mem::take(&mut module.body) {
        let ModuleItem::ModuleDecl(ModuleDecl::Import(i)) = &item else {
            rest.push(item);
            continue;
        };
        let Some(global) = i.src.value.as_str().and_then(bridge_of).and_then(|b| globals.get(b)) else {
            rest.push(item);
            continue;
        };
        let bridge = bridge_of(i.src.value.as_str().unwrap_or("")).unwrap_or("").to_string();
        let tmp = fresh(format!("__host_{}", bridge.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect::<String>()));
        let g = || Expr::Ident(Ident::new_no_ctxt(Atom::from(global.as_str()), DUMMY_SP));
        let ty = Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::TypeOf, arg: Box::new(g()) });
        let test = if short {
            Expr::Bin(BinExpr { span: DUMMY_SP, op: BinaryOp::Gt, left: Box::new(ty), right: Box::new(Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: "u".into(), raw: None }))) })
        } else {
            Expr::Bin(BinExpr { span: DUMMY_SP, op: BinaryOp::EqEqEq, left: Box::new(ty), right: Box::new(Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: "undefined".into(), raw: None }))) })
        };
        let undefined = || Expr::Unary(UnaryExpr { span: DUMMY_SP, op: UnaryOp::Void, arg: Box::new(Expr::Lit(Lit::Num(Number { span: DUMMY_SP, value: 0.0, raw: None }))) });
        let init = Expr::Cond(CondExpr { span: DUMMY_SP, test: Box::new(test), cons: Box::new(undefined()), alt: Box::new(g()) });
        decls.push(declarator(Ident::new_no_ctxt(tmp.clone(), DUMMY_SP), init));
        for s in &i.specifiers {
            let ImportSpecifier::Named(n) = s else { continue };
            let member = match &n.imported {
                Some(ModuleExportName::Ident(id)) => id.sym.clone(),
                Some(ModuleExportName::Str(s)) => Atom::from(s.value.as_str().unwrap_or("")),
                None => n.local.sym.clone(),
            };
            let read = Expr::OptChain(OptChainExpr {
                span: DUMMY_SP,
                optional: true,
                base: Box::new(OptChainBase::Member(MemberExpr {
                    span: DUMMY_SP,
                    obj: Box::new(Expr::Ident(Ident::new_no_ctxt(tmp.clone(), DUMMY_SP))),
                    prop: MemberProp::Ident(IdentName::new(member, DUMMY_SP)),
                })),
            });
            decls.push(declarator(n.local.clone(), read));
        }
    }
    // One `const` (minified), or one a line.
    let groups: Vec<Vec<VarDeclarator>> = if short { vec![decls] } else { decls.into_iter().map(|d| vec![d]).collect() };
    let mut body = Vec::with_capacity(rest.len() + groups.len());
    for decls in groups.into_iter().filter(|g| !g.is_empty()) {
        body.push(ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(VarDecl { span: DUMMY_SP, ctxt: SyntaxContext::empty(), kind: VarDeclKind::Const, declare: false, decls })))));
    }
    body.extend(rest);
    module.body = body;
}

fn declarator(id: Ident, init: Expr) -> VarDeclarator {
    VarDeclarator { span: DUMMY_SP, name: Pat::Ident(BindingIdent { id, type_ann: None }), init: Some(Box::new(init)), definite: false }
}

// ---- the log ------------------------------------------------------------------------------------

impl Linked {
    /// `CHISEL_HOST_LOG`'s report: the presence tests, what ships, the constant arguments.
    pub fn report(&self) -> String {
        let s = &self.stats;
        let mut out = format!(
            "host: presence tests: {} folded (present), {} kept\n\
             host: {} members named by the modules, {} imports ship",
            s.folded,
            s.kept,
            s.members,
            self.imports.len()
        );
        for (bridge, sh) in &self.shipped {
            out += &format!("; {bridge}: {}{}", sh.imports.len(), if sh.global { " + the global" } else { "" });
        }
        out += "\n";
        for (bridge, sh) in &self.shipped {
            for (member, a) in &sh.args {
                out += &format!("host: args of {bridge}.{member}: {} lists of constants{}\n", a.calls.len(), if a.dynamic { ", and dynamic" } else { "" });
            }
        }
        if !self.dynamic.is_empty() {
            out += &format!("host: {} places that make a marked member dynamic\n", self.dynamic.len());
            for d in &self.dynamic {
                out += &format!("  {d}\n");
            }
        }
        out
    }
}
