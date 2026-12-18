//! chisel's own type inference (`infer.rs`) and an ordinary class's typed fields
//! (`Types::field_types`): what flows into the places nobody annotated reaches the table a back end
//! gets, as hints only (never a number type, never a dense array), each entry noted with its rule;
//! the text of the bundle is the same with the inference as without it.

use std::collections::HashMap;

use chisel_core::types::{Hint, NumType, Types};
use chisel_core::{Format, Hooks, Input, Output, Tree};
use swc_core::common::BytePos;
use swc_core::ecma::ast::{BindingIdent, ClassDecl, FnDecl};
use swc_core::ecma::visit::{Visit, VisitWith};

use crate::common;

const SDK_TYPED: &str = "export type f64 = number;\nexport type i32 = number;\nexport interface Struct {}\nexport function f64(x: number): number { return +x; }\nexport function i32(x: number): number { return x | 0; }\n";
const SDK_INJECT: &str = "export { f64, i32, type Struct } from \"./typed\";\n";

fn input(main: &str, number_hints: bool) -> Input {
    let files = [("/main.ts", main), ("/sdk/typed.ts", SDK_TYPED), ("/sdk/inject.ts", SDK_INJECT)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Input { files, entry: "/main.ts".into(), inject: vec!["/sdk/inject.ts".into()], format: Format::Esm, number_hints, vocab: common::sdk_vocab(), ..Default::default() }
}

/// Where the tree's bindings, functions and classes start, by name (a name may be bound more than
/// once: every place, in order).
#[derive(Default)]
struct Places {
    bindings: HashMap<String, Vec<BytePos>>,
    fns: HashMap<String, BytePos>,
    classes: HashMap<String, BytePos>,
}

impl Visit for Places {
    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.bindings.entry(b.id.sym.to_string()).or_default().push(b.id.span.lo);
    }
    fn visit_fn_decl(&mut self, d: &FnDecl) {
        self.fns.insert(d.ident.sym.to_string(), d.function.span.lo);
        d.visit_children_with(self);
    }
    fn visit_class_decl(&mut self, d: &ClassDecl) {
        self.classes.insert(d.ident.sym.to_string(), d.class.span.lo);
        d.visit_children_with(self);
    }
}

/// The bundle (readable: the names as written), with the table and the places of the tree a back
/// end gets.
fn bundle(main: &str, number_hints: bool) -> (Output, Types, Places) {
    let mut seen = None;
    let mut tree = |tree: Tree| {
        let mut p = Places::default();
        tree.module.visit_with(&mut p);
        seen = Some((tree.types.clone(), p));
    };
    let out = chisel_core::bundle(input(main, number_hints), Hooks { tree: Some(&mut tree), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let (types, places) = seen.unwrap();
    (out, types, places)
}

/// An app whose classes, bindings and functions are mostly unannotated: what TypeScript infers of
/// them, chisel's table says.
const APP: &str = "class V implements Struct { x: f64 = 0; y: f64 = 0 }
class Body {
  name: string = \"\"
  hp = 3
  speed(): number { return 2 }
}
class World {
  bodies: Body[] = []
  player = new Body()
  tag = \"\"
  spots = [1, 2, 3]
  origin(): V { return new V() }
}
function make() { return new Body() }
const world = new World()
world.bodies.push(make())
const p = world.player
const o = world.origin()
for (const b of world.bodies) console.log(b.name, p.hp)
world.bodies.forEach((c, i) => console.log(c.name, i))
let label = \"\"
label += p.name
let z = new Body()
z = (world as any)
const parts = label.split(\",\")
const n = parts.length * 2
console.log(o.x, z, n, world.spots.length, world.tag)
";

#[test]
fn what_flows_into_a_place_nobody_annotated_is_its_hint() {
    let (_, types, at) = bundle(APP, false);
    let (body, world, v) = (at.classes["Body"], at.classes["World"], at.classes["V"]);
    let one = |name: &str| at.bindings[name][0];
    let rule = |pos: BytePos| types.inferred.get(&pos).copied();
    // A field typed by its initialiser makes the binding read off it an instance (`Body` has a
    // hinted field, `name`), a loop's variable, a callback's parameter, a function's result.
    assert_eq!(types.hints.get(&one("p")), Some(&Hint::Class(body)));
    assert_eq!(rule(one("p")), Some("binding"));
    assert_eq!((types.hints.get(&one("b")), rule(one("b"))), (Some(&Hint::Class(body)), Some("for-of")));
    assert_eq!((types.hints.get(&one("c")), rule(one("c"))), (Some(&Hint::Class(body)), Some("callback")));
    assert_eq!((types.hint_results.get(&at.fns["make"]), rule(at.fns["make"])), (Some(&Hint::Class(body)), Some("result")));
    // A typed class's instance (a method's declared result).
    assert_eq!(types.hints.get(&one("o")), Some(&Hint::Class(v)));
    // A string, an array: what a string's methods give.
    assert_eq!(types.hints.get(&one("label")), Some(&Hint::String));
    assert_eq!(types.hints.get(&one("parts")), Some(&Hint::Array));
    // The fields nobody annotated, each with its rule; an array of numbers is an array, never a
    // dense one (a place so declared converts what is stored into it).
    let fields: HashMap<&str, &Hint> = types.fields[&world].iter().map(|(n, h)| (n.as_str(), h)).collect();
    assert_eq!(fields.get("player"), Some(&&Hint::Class(body)));
    assert_eq!(fields.get("tag"), Some(&&Hint::String));
    assert_eq!(fields.get("spots"), Some(&&Hint::Array));
    assert_eq!(types.inferred_fields.get(&(world, "player".to_string())), Some(&"field"));
    assert!(!types.hints.values().chain(types.hint_results.values()).any(|h| matches!(h, Hint::Dense(_))), "{types:?}");
    // Two classes that share nothing: no hint. A number's hint without `number_hints`: none
    // (`n`, the callback's `i`).
    assert!(!types.hints.contains_key(&one("z")));
    assert!(!types.hints.contains_key(&one("n")) && !types.hints.contains_key(&one("i")));
    // Never a number type: those the engine holds to its rules are the annotations' alone.
    assert!(types.bindings.keys().all(|at| !types.inferred.contains_key(at)));
}

#[test]
fn with_number_hints_a_number_is_a_hint_too() {
    let (_, types, at) = bundle(APP, true);
    let one = |name: &str| at.bindings[name][0];
    assert_eq!(types.hints.get(&one("n")), Some(&Hint::Number));
    assert_eq!((types.hints.get(&one("i")), types.inferred.get(&one("i")).copied()), (Some(&Hint::Number), Some("callback")));
    assert!(types.bindings.is_empty() || types.bindings.keys().all(|at| !types.inferred.contains_key(at)));
}

/// The inference changes the table only: the text of a bundle a back end gets is the bundle's
/// without one, minified or not.
#[test]
fn the_text_is_the_same_with_the_inference() {
    for minify in [false, true] {
        let mut i = input(APP, true);
        i.minify = minify;
        let plain = common::bundle(i);
        let mut i = input(APP, true);
        i.minify = minify;
        let mut inferred = 0;
        let out = chisel_core::bundle(i, Hooks { tree: Some(&mut |tree: Tree| inferred = tree.types.inferred.len()), ..Default::default() });
        assert!(inferred > 0);
        assert_eq!(out.code, plain.code, "minify {minify}");
    }
}

/// What is written wins: an annotated binding keeps its annotation's hint, and a class a field typed
/// here makes hinted makes the annotations that name it hints (`rehint`).
#[test]
fn an_annotation_wins_and_a_class_hinted_here_hints_its_annotations() {
    let main = "class Cell {
  owner = new Owner()
}
class Owner { tag = \"x\" }
function at(c: Cell): Cell { return c }
const c: Cell = at(new Cell())
const words: string[] = []
console.log(c.owner, words.length)
";
    let (_, types, at) = bundle(main, false);
    let cell = at.classes["Cell"];
    // `Cell` has a field typed here (`owner`, an `Owner`, which has `tag`, a string).
    assert_eq!(types.hints.get(&at.bindings["c"][0]), Some(&Hint::Class(cell)));
    assert_eq!(types.inferred.get(&at.bindings["c"][0]).copied(), Some("rehint"));
    assert_eq!(types.hint_results.get(&at.fns["at"]), Some(&Hint::Class(cell)));
    assert_eq!((types.hints.get(&at.bindings["words"][0]), types.inferred.get(&at.bindings["words"][0])), (Some(&Hint::Array), None));
}

/// A class's fields declared `f64` / `i32` and not optional are its typed fields
/// (`Types::field_types`), whether or not it says `implements Struct` (`Types::structs` lists the
/// classes that do, for the owned values alone); the module is one the check reads.
#[test]
fn an_ordinary_class_s_typed_fields_are_its_field_types() {
    let main = "export class P {\n  x: f64 = 0\n  n: i32 = 1\n  y?: f64\n  h: number = 2\n  name = \"p\"\n}\nclass S implements Struct { x: f64 = 0 }\nconsole.log(new P(), new S())\n";
    let checked = std::cell::RefCell::new(Vec::new());
    let check = |c: &chisel_core::types::Checks| {
        checked.borrow_mut().extend(c.modules.iter().map(|m| m.path.to_string()));
        chisel_core::types::Report::default()
    };
    let mut seen = None;
    let out = chisel_core::bundle(input(main, false), Hooks { check: Some(&check), tree: Some(&mut |tree: Tree| seen = Some(tree.types.clone())), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let types = seen.unwrap();
    let mut typed: Vec<&Vec<(String, NumType)>> = types.field_types.values().collect();
    typed.sort_by_key(|f| f.len());
    assert_eq!(typed, vec![&vec![("x".to_string(), NumType::F64)], &vec![("x".to_string(), NumType::F64), ("n".to_string(), NumType::I32)]]);
    assert_eq!(types.structs.len(), 1);
    assert!(types.declared());
    assert!(checked.borrow().iter().any(|p| p == "/main.ts"), "{:?}", checked.borrow());
}

/// A generic class is a class: an annotation with type arguments, or through an alias with type
/// parameters, names it as the plain one does.
#[test]
fn type_arguments_do_not_hide_a_class() {
    let (_, types, at) = bundle(
        "class Ev<T = any, H = any> { time: f64 = 0; target!: T; h!: H }
type Surface<T = any> = Ev<T, string>
type Maybe<T> = Ev<T> | null
type Itself<T> = T
class T { x: f64 = 0 }
function a(p1: Ev<Date>) { return p1.time }
function b(p2: Surface<Date | null>) { return p2.time }
function c(p3: Maybe<Date>) { return p3 }
function d(p4: Itself<Date>) { return p4 }
console.log(a(new Ev()), b(new Ev()), c(null), d(new Date()), new T().x)
",
        false,
    );
    let hint = |n: &str| types.hints.get(&at.bindings[n][0]);
    let ev = Some(&Hint::Class(at.classes["Ev"]));
    assert_eq!((hint("p1"), hint("p2"), hint("p3")), (ev, ev, ev));
    // The alias's parameter is no class of the module that has its name.
    assert_eq!(hint("p4"), None);
}

const CALLBACKS: &str = "class Move { x: f64 = 0 }
class Start<T = any, H extends Omit<Handler, \"claim\"> = Handler> { time: f64 = 0; target!: T; track(h: H): void { h.onMove?.(new Move()); h.onEnd?.(new Move()) } }
class Start2 extends Start { wx: f64 = 0 }
class Click { time: f64 = 0 }
interface Handler { onMove?(pos: Move): void; onEnd?: (pos: Move) => void; claim?: boolean }
type StyleFn<R, T> = (s: T) => R
type Style<R, T> = StyleFn<R, T> & T
interface Base<S> { style: Style<this, S> }
interface Button extends Base<{ w: number }> { onStart(cb: (ev: Start<Button>) => void): this; onBoth(cb: ((ev: Start) => void) | ((ev: Click) => void)): this }
class ButtonImpl { style(s: any): this { return this } onStart(cb: any): this { cb(new Start()); return this } onBoth(cb: any): this { return this } }
function Button(...args: any[]): Button
function Button(args: any[]): Button { return new ButtonImpl() as any }
interface Events { hit: (ev: Click) => void; start: (ev: Start2) => void }
class Node {
  on<K extends keyof Events>(channel: K, cb: Events[K]): void { (cb as any)(new Click()) }
  each(cb: (n: Move) => void): void { cb(new Move()) }
}
class Scene extends Node {
  listen(channel: \"click\", cb: (ev: Click) => void): void
  listen(channel: \"start\", cb: (ev: Start2) => void): void
  listen(channel: string, cb: (ev: any) => void): void { cb(channel === \"click\" ? new Click() : new Start2()) }
}
class Impl { get style(): ((s: any) => this) & Record<string, any> { return ((s: any) => this) as any } onTap(cb: (ev: Click) => void): this { cb(new Click()); return this } }
class Timer { constructor(private cb: (m: Move) => void) { cb(new Move()) } }
const log = (...a: any[]) => console.log(...a)
Button(1).style({ w: 1 }).onStart((a1) => {
  log(a1.time)
  a1.track({ onMove(a2) { log(a2.x) }, onEnd: (a3) => log(a3.x) })
})
Button(2).onBoth((b1) => log(b1))
const scene = new Scene()
scene.listen(\"start\", (c1) => log(c1.time))
scene.listen(\"click\", (c2) => log(c2.time))
scene.on(\"hit\", (c3) => log(c3.time))
scene.on(\"start\", (c4) => log(c4.time))
scene.each(function (c5) { log(c5.x) })
new Impl().style({ w: 1 }).onTap((d2) => log(d2.time))
new Timer((d1) => log(d1.x))
const h: Handler = { onMove(e1) { log(e1.x) } }
h.onEnd = (e2) => log(e2.x)
class Game { private scenes = [new Scene()]; button = Button(3); run() { for (const s of this.scenes) s.each((f1) => log(f1.x)); this.button.onStart((f2) => log(f2.time)) } }
new Game().run()
const own = (g1: any) => log(g1)
scene.each(own)
scene.each((g2: any) => log(g2))
";

/// A parameter nobody annotated has the type of the signature its function is written for.
#[test]
fn a_callback_s_parameter_is_its_signature_s() {
    let (out, types, at) = bundle(CALLBACKS, false);
    let hint = |n: &str| types.hints.get(&at.bindings.get(n).unwrap_or_else(|| panic!("no {n} in\n{}", out.code))[0]).cloned();
    let class = |n: &str| Some(Hint::Class(at.classes[n]));
    for (name, want) in [
        // A chain of `this` on an interface that extends a generic one; a handler's methods, whose
        // type is the default of a type parameter.
        ("a1", "Start"), ("a2", "Move"), ("a3", "Move"),
        // The overload the literal names, the member of the events' interface it names.
        ("c1", "Start2"), ("c2", "Click"), ("c3", "Click"), ("c4", "Start2"), ("c5", "Move"),
        // A constructor's, an annotated object's, a declared property's.
        ("d1", "Move"), ("d2", "Click"), ("e1", "Move"), ("e2", "Move"),
        // A receiver the fixpoint names, a field's initialiser.
        ("f1", "Move"), ("f2", "Start"),
    ] {
        assert_eq!(hint(name), class(want), "{name}");
        assert_eq!(types.inferred.get(&at.bindings[name][0]), Some(&"context"), "{name}");
    }
    // Two signatures say nothing; an annotation (`any`) wins.
    assert_eq!((hint("b1"), hint("g1"), hint("g2")), (None, None, None));
}
