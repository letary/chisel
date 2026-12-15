//! Owned values (`values.rs`): a field declared with a struct class's type is a value its object
//! owns. Every program of `values_programs.rs` is bundled with the pass (readable and minified,
//! with the struct inliner and without) and run: where the rule does not change what the program
//! does it prints what it prints without the pass, where it does it prints exactly what the rule
//! says. Each runs on node where it is on the PATH, and on QuickJS (`CHISEL_TEST_QJS`: its binary)
//! and JavaScriptCore without its JIT (`CHISEL_TEST_BUN`: bun's binary, run with
//! `BUN_JSC_useJIT=0`) where those are given; the engine's runs are crates/chisel-tsundere's.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::{Format, Input, Output};
use common::bundle;

use crate::common;
#[path = "values_programs.rs"]
mod programs;

use programs::{Want, PROGRAMS, SHAPES, SHOW};

const VEC: &str = include_str!("../../../fixtures/math-sdk/vec.ts");
const QUAT: &str = include_str!("../../../fixtures/math-sdk/quat.ts");
const MAT4: &str = include_str!("../../../fixtures/math-sdk/mat4.ts");
const TYPED: &str = include_str!("../../../fixtures/math-sdk/typed.ts");
const INJECT: &str = include_str!("../../../fixtures/math-sdk/inject.ts");

fn input(main: &str, values: bool, fuse: bool, minify: bool) -> Input {
    let files: HashMap<String, String> = [("/main.ts", main), ("/sdk/inject.ts", INJECT), ("/sdk/vec.ts", VEC), ("/sdk/quat.ts", QUAT), ("/sdk/mat4.ts", MAT4), ("/sdk/typed.ts", TYPED)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Input {
        files,
        entry: "/main.ts".into(),
        scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify,
        fuse,
        number_hints: false, values,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: Default::default(),
        reactive_ui: false,
        flatten_ui: false,
        vocab: common::sdk_vocab(),
        names: None,
        comptime: Default::default(), host: None,
    }
}

fn build(main: &str, values: bool, fuse: bool, minify: bool) -> Output {
    bundle(input(main, values, fuse, minify))
}

fn code(main: &str, values: bool, fuse: bool, minify: bool) -> String {
    let out = build(main, values, fuse, minify);
    assert!(out.error.is_none(), "error: {:?}\n{main}", out.error);
    out.code
}

/// What `code` prints on an engine (`None`: the engine is not there).
fn run(engine: &str, code: &str) -> Option<String> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!("chisel-values-{}-{}.mjs", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let mut cmd = match engine {
        "node" => {
            std::fs::write(&path, code).unwrap();
            let mut c = Command::new("node");
            c.arg(&path);
            c
        }
        "qjs" => {
            let bin = std::env::var("CHISEL_TEST_QJS").ok()?;
            std::fs::write(&path, format!("const console = {{ log: (...a) => print(a.map(String).join(\" \")) }};\n{code}")).unwrap();
            let mut c = Command::new(bin);
            c.arg(&path);
            c
        }
        "jsc" => {
            let bin = std::env::var("CHISEL_TEST_BUN").ok()?;
            std::fs::write(&path, code).unwrap();
            let mut c = Command::new(bin);
            c.arg(&path).env("BUN_JSC_useJIT", "0");
            c
        }
        _ => unreachable!(),
    };
    let out = cmd.output();
    let _ = std::fs::remove_file(&path);
    let out = out.ok()?;
    assert!(out.status.success(), "{engine} failed: {}\n{code}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"))
}

fn program(main: &str) -> String {
    format!("{SHOW}{SHAPES}{main}")
}

#[test]
fn every_program_prints_what_the_rule_says_on_every_engine() {
    for (name, main, want) in PROGRAMS {
        let main = program(main);
        let before = code(&main, false, false, false);
        for (fuse, minify) in [(false, false), (false, true), (true, false), (true, true)] {
            let after = code(&main, true, fuse, minify);
            for engine in ["node", "qjs", "jsc"] {
                let Some(got) = run(engine, &after) else { continue };
                match want {
                    Want::Same => {
                        let Some(was) = run(engine, &before) else { continue };
                        assert_eq!(got, was, "{name}: {engine}, fuse {fuse}, minify {minify}: not what it printed before\n{after}");
                    }
                    Want::Rule(w) => assert_eq!(got, *w, "{name}: {engine}, fuse {fuse}, minify {minify}\n{after}"),
                }
            }
        }
    }
}

#[test]
fn the_rule_changes_only_what_it_says() {
    // The programs whose output the rule changes print something else without the pass: the tests
    // above are no tautology.
    // (Without the pass, a program may throw where it reads a field nothing initialised.)
    for (name, main, want) in PROGRAMS {
        if let Want::Rule(w) = want {
            let path = std::env::temp_dir().join(format!("chisel-values-before-{}.mjs", std::process::id()));
            std::fs::write(&path, code(&program(main), false, false, false)).unwrap();
            let out = Command::new("node").arg(&path).output();
            let _ = std::fs::remove_file(&path);
            if let Ok(out) = out {
                let got = String::from_utf8(out.stdout).unwrap().replace("
", "
");
                assert!(!out.status.success() || got != *w, "{name}: the rule changes nothing here");
            }
        }
    }
}

#[test]
fn owner_known_sites_are_the_flat_fields() {
    let main = program("class Ship {\n  pos = new Vec3(1, 2, 3)\n  vel: Vec3 = new Vec3()\n  step(dt: number) { this.pos.x += this.vel.x * dt; this.pos = this.pos.add(this.vel.scale(dt)) }\n}\nconst s = new Ship()\ns.step(1)\nshow(s.pos.y)\n");
    let c = code(&main, true, false, false);
    assert!(c.contains("this.pos$x += this.vel$x * dt"), "a component through the owner:\n{c}");
    assert!(c.contains("pos$x = 1;") && c.contains("pos$z = 3;"), "an initialiser of number literals, stored:\n{c}");
    assert!(c.contains("console.log") && c.contains("s.pos$y"), "a read from outside, the owner known:\n{c}");
    assert!(c.contains("get pos()") && c.contains("set pos(v)") && c.contains("toJSON()"), "the accessors and toJSON:\n{c}");
    // With the inliner, the copies the vector methods are called on dissolve: no object made.
    let f = code(&main, true, true, false);
    let step = &f[f.find("step(dt)").unwrap()..];
    let step = &step[..step.find("get pos()").unwrap()];
    assert!(!step.contains("new Vec3"), "the method's copies dissolve:\n{step}");
}

#[test]
fn unknown_owner_sites_go_through_the_helpers() {
    // A component's read or write by a name some class owns: the owner's flat field where the
    // object has it, else exactly the source, each branch in the source's order; a destructuring
    // target through chisel's helper.
    let main = program("class Ship { pos = new Vec3() }
function f(o: any) { o.pos.x = 1; o.pos.y += 2; o.pos.z++; [o.pos.x] = [3]; return o.pos.z }
show(f(new Ship()), f({ pos: { x: 0, y: 0, z: 5 } }))
");
    let c = code(&main, true, false, false);
    assert!(c.contains("\"pos$x\" in o ? o.pos$x = 1 : o.pos.x = 1"), "{c}");
    assert!(c.contains("\"pos$y\" in o ? o.pos$y += 2 : o.pos.y += 2"), "{c}");
    assert!(c.contains("\"pos$z\" in o ? o.pos$z++ : o.pos.z++"), "{c}");
    assert!(c.contains("return \"pos$z\" in o ? o.pos$z : o.pos.z"), "{c}");
    assert!(c.contains("__chisel_vref(o, \"pos$x\"") && c.contains("function __chisel_vref("), "{c}");
    // Names no class owns are never touched, nor names only classes the program never reaches own.
    let plain = code(&program("function f(o: any) { o.pos.x = 1 }
f({ pos: {} })
show(1)
"), true, false, false);
    assert!(plain.contains("o.pos.x = 1") && !plain.contains("__chisel") && !plain.contains("pos$x"), "{plain}");
    let unused = code(&program("class Ship { pos = new Vec3() }
function f(o: any) { o.pos.x = 1 }
f({ pos: {} })
show(1)
"), true, false, false);
    assert!(unused.contains("o.pos.x = 1") && !unused.contains("pos$x"), "{unused}");
}

#[test]
fn native_whole_value_writes_are_the_owner_s_hook() {
    // A whole value written as a literal to a native owner's listed prop, as a statement: the
    // owner's whole-value hook with the numbers where its class is known, the test of the method it
    // gets for those components where it is seen by name. The other spellings are as written.
    let main = program(PROGRAMS.iter().find(|p| p.0 == "native owners: whole values written as literals").unwrap().1);
    let c = code(&main, true, false, false);
    let has = |s: &str| c.contains(s);
    assert!(has("b._writeVec(\"position\", 1, 2, 3)"), "an array:\n{c}");
    assert!(has("b._writeVec(\"position\", x, y, 6)"), "an object literal, in the components' order (each value quiet):\n{c}");
    assert!(has("b._writeVec(\"position\", 7, 8, x * 2 + 1)"), "`new` of a value type, numbers by their form:\n{c}");
    // (`get` declares no result: its owner is seen by name, held in a temp.)
    assert!(has("__chisel_v = get(\"a\"), \"position$xyz\" in __chisel_v ? __chisel_v.position$xyz(val(\"b\", 1), val(\"c\", 2), val(\"d\", 3)) : __chisel_v.position = ["), "the owner, then the components in the source's order:\n{c}");
    assert!(has("__chisel_v1 = get(\"e\"), \"position$xyz\" in __chisel_v1 ? __chisel_v1.position$xyz(val(\"f\", 1), val(\"g\", 2), val(\"h\", 3)) : __chisel_v1.position = {"), "an object literal in order, any values:\n{c}");
    assert!(has("get(\"i\").position = {"), "an object literal out of order with a value that is not quiet: as written:\n{c}");
    assert!(has("const used = b.position = [\n") || has("const used = b.position = [9, 9, 9]"), "the value used: as written:\n{c}");
    assert!(has("b._writeVec(\"position\", 1, 1, 1), b.writes"), "a comma operand whose value is discarded:\n{c}");
    assert!(has("i++, b._writeVec(\"position\", i, i, i)") && has("b._writeVec(\"position\", i, 0, 0)"), "a `for` head's update, its body:\n{c}");
    assert!(has("b.position = [\n    ...arr\n]") || has("b.position = [...arr]"), "a spread: as written:\n{c}");
    assert!(has("b.position = [\n    1,\n    ,\n    3\n]") || has("b.position = [1, , 3]"), "a hole: as written:\n{c}");
    assert!(has("b.position = [\n    1,\n    2\n]") || has("b.position = [1, 2]"), "two components for three: as written:\n{c}");
    assert!(has("\"position$xyz\" in o ? o.position$xyz(10, 20, 30) : o.position = [") && has("\"position$xyz\" in o ? o.position$xyz(1, 2, 3) : o.position = {"), "by name: the method's test:\n{c}");
    assert!(has("\"position$xy\" in o ? o.position$xy(5, 6) : o.position = ["), "by name, two components: the other owner's method:\n{c}");
    assert!(has("f._writeVec(\"position\", 1, 2)") && has("f._writeVec(\"position\", 3, 4)"), "a 2D owner:\n{c}");
    assert!(has("position$xyz(a0, a1, a2) {") && has("this._writeVec(\"position\", a0, a1, a2)") && has("position$xy(a0, a1) {"), "the owners' methods:\n{c}");
    assert!(has("\"position$xyz\" in nul ? nul.position$xyz(1, 2, 3) : nul.position = ["), "{c}");
    // Minified, the property names stay.
    let m = code(&main, true, true, true);
    assert!(m.contains("._writeVec(\"position\",1,2,3)") && m.contains("position$xyz("), "{m}");

    // A compound operator, a prop no owner lists, a getter that declares no value type (its
    // components are the vocabulary's four axes): as written.
    let other = program("class Body {\n  static _comps = [\"position\", \"raw\"]\n  _p: any = [0, 0, 0]\n  other: any = null\n  get position(): Vec3 { return new Vec3() }\n  set position(v: any) { this._p = v }\n  get raw(): number[] { return this._p }\n  set raw(v: any) { this._p = v }\n  _writeComp(_p: string, a: string, v: number) {}\n  _writeVec(_p: string, x: number, y: number, z: number) { this._p = [x, y, z] }\n}\nconst b = new Body()\nb.position ||= [1, 2, 3]\nb.other = [1, 2, 3]\nb.raw = [1, 2, 3]\nb.raw = [1, 2, 3, 4]\nshow(b._p.length)\n");
    let c = code(&other, true, false, false);
    assert!(c.contains("b.position ||= ["), "{c}");
    assert!(c.contains("b.other = ["), "{c}");
    assert!(c.contains("b.raw = [") && c.contains("b._writeVec(\"raw\", 1, 2, 3, 4)"), "three components for four axes: as written; four: the hook:\n{c}");

    // An owner without the hook, and a manifest without `compWrite.whole` (schema 4): as written.
    let bare = main.replace("  _writeVec(_p: string, x: number, y: number, z: number) { this._p = [+x, +y, +z]; this.writes++ }\n", "");
    let c = code(&bare, true, false, false);
    assert!(!c.contains("b._writeVec(\"position\", 1, 2, 3)") && !c.contains("position$xyz") && c.contains("\"position$xy\" in o"), "{c}");
    let mut old = input(&main, true, false, false);
    let v = old.vocab.as_mut().unwrap();
    v["schema"] = serde_json::json!(4);
    v["compWrite"].as_object_mut().unwrap().remove("whole");
    let out = bundle(old);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(!out.code.contains("_writeVec(\"position\", 1, 2, 3)") && !out.code.contains("$xyz"), "{}", out.code);
}

#[test]
fn a_generic_base_s_type_parameter_is_the_subclass_s_argument() {
    // `node: P` declared by a generic base: the argument the subclass's `extends` clause gives
    // (`Asp<"mover", Body>`), the parameter's default where it gives none, through a generic
    // subclass that passes its own parameter on (`Sys<K, S = Body> extends Asp<K, S>`): a known
    // owner. An argument that is no one class (a union) stays by name.
    let main = program(PROGRAMS.iter().find(|p| p.0 == "native owners through a generic base's type parameter").unwrap().1);
    let c = code(&main, true, false, false);
    let body = |name: &str| {
        let at = c.find(&format!("class {name} ")).unwrap();
        c[at..at + c[at..].find("\n}").unwrap()].to_string()
    };
    let mover = body("Mover");
    assert!(mover.contains("this.node._writeVec(\"position\", this.x, 0, 1)") && mover.contains("this.node.position$y = 5") && mover.contains("return this.node.position$y"), "the argument:\n{mover}");
    let def = body("Def");
    assert!(def.contains("this.node._writeVec(\"position\", 1, 2, 3)") && def.contains("this.node.position$z += 1"), "the default:\n{def}");
    assert!(body("Two").contains("this.node._writeVec(\"position\", 7, 8, 9)"), "two levels, the default of the middle class:\n{}", body("Two"));
    assert!(body("Two2").contains("this.node._writeVec(\"position\", 1, 1, 1)"), "two levels, the argument:\n{}", body("Two2"));
    let loose = body("Loose");
    assert!(loose.contains("\"position$xyz\" in") && !loose.contains("this.node._writeVec"), "a union: by name:\n{loose}");
    // An argument the bundle has no class of: by name too.
    let any = code(&main.replace("class Loose extends Asp<\"loose\", Body | Other>", "class Loose extends Asp<\"loose\", any>"), true, false, false);
    let at = any.find("class Loose ").unwrap();
    assert!(any[at..].contains("\"position$xyz\" in"), "{any}");
}

#[test]
fn without_the_pass_the_classes_are_as_written() {
    let main = program("class Ship { pos = new Vec3(1, 2, 3) }\nconst s = new Ship()\ns.pos.x = 5\nshow(s.pos.x)\n");
    let c = code(&main, false, false, false);
    assert!(c.contains("pos = new Vec3(1, 2, 3)") && c.contains("s.pos.x = 5") && !c.contains("pos$x"), "{c}");
}

#[test]
fn errors_of_the_build() {
    // No initialiser, the constructor does not assign it, and `new Ray()` takes arguments.
    let out = build(&program("class Seg { ray: Ray }\nshow(new Seg() !== null)\n"), true, false, false);
    let e = out.error.expect("an owned field that cannot be made");
    assert!(e.contains("/main.ts:") && e.contains("`ray`") && e.contains("initialiser"), "{e}");
    // A subclass that declares an owned field of its base otherwise.
    let out = build(&program("class A { pos = new Vec3() }\nclass B extends A { get pos(): Vec3 { return new Vec3() } }\nshow(new B().pos.x)\n"), true, false, false);
    let e = out.error.expect("a member over an owned field");
    assert!(e.contains("class B declares `pos`"), "{e}");
    // A part of an owned value deleted.
    let out = build(&program("class A { pos = new Vec3() }\nconst a = new A()\ndelete (a.pos as any).x\nshow(1)\n"), true, false, false);
    assert!(out.error.expect("a delete").contains("cannot be deleted"));
}

#[test]
fn the_engine_s_table_gets_the_flat_fields() {
    // A value type that owns values is its flat fields for the engine, each a typed field; an
    // owned field is no hint any more (its accessor answers).
    let main = program("class Seg { ray = new Ray([0, 0, 0], [1, 0, 0]); n = 1 }\nconst s = new Seg()\nshow(s.ray.origin.x)\n");
    let mut seen = None;
    let out = chisel_core::bundle(input(&main, true, false, true), chisel_core::Hooks { tree: Some(&mut |t: chisel_core::Tree| seen = Some((t.types.field_types.clone(), t.types.fields.clone()))), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let (field_types, fields) = seen.unwrap();
    let ray = field_types.values().find(|f| f.iter().any(|(n, _)| n == "origin$x")).expect("Ray's flat fields");
    let names: Vec<&str> = ray.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["origin$x", "origin$y", "origin$z", "dir$x", "dir$y", "dir$z"]);
    assert!(ray.iter().all(|(_, t)| *t == chisel_core::types::NumType::F64));
    assert!(fields.values().all(|f| f.iter().all(|(n, _)| n != "ray" && n != "origin")), "{fields:?}");
}

#[test]
fn receivers_declared_with_no_owner_s_type_are_as_written() {
    // A record type whose `pos` is declared with no value type, an interface an owner could not be
    // given as (an owned `dir` of a `Ray` beside a `Hit` that requires what a `Ray` has not), the
    // elements of a declared array: the access as written. An interface that declares `pos: Vec3`,
    // a union with an owner: the test of the owner's key.
    let main = program(PROGRAMS.iter().find(|p| p.0 == "receivers declared with a type that is no owner").unwrap().1);
    let c = code(&main, true, false, false);
    let body = |name: &str| {
        let at = c.find(&format!("function {name}(")).unwrap();
        c[at..at + c[at..].find("
}").unwrap()].to_string()
    };
    assert!(body("a").contains("r.pos.x += 1") && !body("a").contains(" in "), "{}", body("a"));
    assert!(body("b").contains("\"pos$x\" in m"), "{}", body("b"));
    assert!(body("c").contains("\"pos$y\" in u"), "{}", body("c"));
    assert!(!body("d").contains(" in ") && body("d").contains("s.pos$z += 1"), "{}", body("d"));
    assert!(!body("e").contains(" in "), "{}", body("e"));
}

#[test]
fn a_composite_copy_in_an_expression_dissolves_where_its_method_is_inlined() {
    // `this.beam.at(2).y` and `wall.hit(this.beam)`: the copies of the owned Ray (and of its
    // vectors) are the owner's numbers once the methods are inlined, in a comma expression too.
    let main = program(PROGRAMS.iter().find(|p| p.0 == "a composite value an object owns, in calls and as a receiver").unwrap().1);
    let c = code(&main, true, true, false);
    let at = c.find("sweep(wall, i)").unwrap();
    let sweep = &c[at..at + c[at..].find("
    }").unwrap()];
    assert!(!sweep.contains("new Ray") && !sweep.contains("new Vec3"), "{sweep}");
}
