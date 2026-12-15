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
