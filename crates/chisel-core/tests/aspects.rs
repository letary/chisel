//! The aspects pass (`aspects.rs`) on a model of an SDK's aspects (`fixtures/aspects-sdk/`): a
//! lookup by class becomes the host's property, a class gets the loop its instances are ticked
//! with. Every program is bundled with the pass and without it (the vocabulary's `aspects` group)
//! and, where `node` is on the PATH, run each way, readable and minified: the outputs must be the
//! same. Without node the runs are skipped and the assertions on the bundle's shape remain.

use std::collections::HashMap;

use chisel_core::{Format, Input};
use common::{bundle, node};

use crate::common;

const INJECT: &str = include_str!("../../../fixtures/aspects-sdk/inject.ts");
const ASPECTS: &str = include_str!("../../../fixtures/aspects-sdk/aspects.ts");

fn vocab(on: bool) -> Option<serde_json::Value> {
    let aspects = serde_json::json!({
        "base": "Aspect", "single": "System", "name": "aspect", "get": "get", "has": "has",
        "hosts": ["node", "scene"], "store": "_aspects",
        "ticks": { "update": "_tickUpdate" },
    });
    Some(if on { serde_json::json!({ "schema": 6, "aspects": aspects }) } else { serde_json::json!({ "schema": 4 }) })
}

fn build(main: &str, on: bool, minify: bool) -> String {
    build_with(main, vocab(on), minify)
}

fn build_with(main: &str, vocab: Option<serde_json::Value>, minify: bool) -> String {
    let files: HashMap<String, String> =
        [("/main.ts", main), ("/sdk/inject.ts", INJECT), ("/sdk/aspects.ts", ASPECTS)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let out = bundle(Input {
        files,
        entry: "/main.ts".into(),
        scan: false,
        inject: vec!["/sdk/inject.ts".into()],
        format: Format::Esm,
        minify,
        fuse: true,
        number_hints: false,
        values: true,
        assets: Default::default(),
        define: Default::default(),
        sourcemap: false,
        keep: vec!["update".into()],
        reactive_ui: false,
        flatten_ui: false,
        vocab,
        names: None,
        comptime: Default::default(),
        host: None,
    });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    out.code
}

/// The lines a program prints for the test (which loop ticked a class: `# ...`) taken out: the
/// rest is what the program computes.
fn computed(out: &str) -> String {
    out.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n")
}

/// The program bundled with the pass (readable) and what it prints (`None` without node), once
/// it is checked to compute what it computes without the pass, readable and minified.
fn exact_run(main: &str) -> (String, Option<String>) {
    let plain = build(main, false, false);
    let with = build(main, true, false);
    let with_min = build(main, true, true);
    let Some(want) = node(&plain) else {
        eprintln!("node is not on the PATH: the runs are skipped");
        return (with, None);
    };
    let got = node(&with).unwrap();
    assert_eq!(computed(&got), computed(&want), "readable:\n{with}");
    assert_eq!(computed(&node(&with_min).unwrap()), computed(&want), "minified:\n{with_min}");
    (with, Some(got))
}

fn exact(main: &str) -> String {
    exact_run(main).0
}

const WORLD: &str = r#"
class Body extends Aspect { static aspect = "body"; intent = 2; x = 0 }
class Gun extends Aspect { static aspect = "gun"; heat = 0 }
class Squad extends System { static aspect = "squad"; size = 3 }
"#;

#[test]
fn a_lookup_by_class_on_a_host_is_the_property() {
    let main = format!(
        r#"{WORLD}
class Brain extends Aspect {{
  static aspect = "brain"
  get body() {{ return this.node.get(Body) }}
  squadSize() {{ return this.scene.get(Squad).size }}
  armed() {{ return this.node.has(Gun) }}
  later() {{ return () => this.node.get(Gun) }}
  plain() {{ return function (this: any) {{ return this.node.get(Body) }} }}
}}
const scene = new Scene().system(Squad)
const n = new Host().aspect(Body).aspect(Brain)
n.brain.scene = scene
const brain = n.get(Brain)
const out = [brain.body.intent, brain.squadSize(), brain.armed(), brain.later()() === undefined, brain.plain().call({{ node: new Map([[Body, "map"]]) }})]
n.aspect(Gun, {{ heat: 5 }})
out.push(brain.armed(), brain.later()().heat, n.has(Gun), n.get(Gun).heat, brain.node.get(Body).x)
n.removeAspect(Gun)
out.push(brain.armed(), n.get(Gun), n.has(Gun))
console.log(out.join())
"#
    );
    let code = exact(&main);
    // `this.node` and `this.scene` in an aspect class's code are hosts: no call, no guard.
    assert!(code.contains("return this.node.body;"), "{code}");
    assert!(code.contains("this.scene.squad.size"), "{code}");
    assert!(code.contains("this.node.gun !== void 0"), "{code}");
    assert!(code.contains("()=>this.node.gun"), "{code}");
    // A binding, and `this` of a plain function, may be anything: the store guards the read.
    assert!(code.contains("n._aspects !== void 0 ? n.gun : n.get(Gun)"), "{code}");
    assert!(code.contains("this.node._aspects !== void 0 ? this.node.body : this.node.get(Body)"), "{code}");
    assert!(code.contains("brain.node._aspects !== void 0 ? brain.node.body"), "{code}");
}

#[test]
fn a_lookup_is_the_call_where_the_property_is_not_the_stores_answer() {
    // A `Map` keyed by an aspect class answers `get` itself (the test of the receiver). A class
    // something extends shares its name with it: the property is the store's answer only when it
    // holds an instance of that very class (the test of the class), on a host that carries the
    // subclass, the class, or both. Another receiver is no form read twice; another argument no
    // class.
    let main = format!(
        r#"{WORLD}
class Heavy extends Gun {{ heat = 9 }}
class Loud extends Body {{ static aspect = "loud" }}
class Carrier extends Aspect {{
  static aspect = "carrier"
  guns() {{ return [this.node.get(Gun)?.heat, this.node.get(Heavy)?.heat, this.node.has(Gun), this.node.has(Heavy)].join("/") }}
}}
const registry = new Map<Function, string>([[Body, "the body's entry"]])
const n = new Host().aspect(Heavy).aspect(Loud).aspect(Carrier)
const both = new Host().aspect(Gun, {{ heat: 1 }}).aspect(Heavy).aspect(Carrier)
const plain = new Host().aspect(Gun, {{ heat: 2 }}).aspect(Carrier)
const hosts = [n]
const pick = (c: any) => n.get(c)
console.log([registry.get(Body), registry.has(Body), n.get(Gun), n.get(Heavy).heat, n.has(Gun), n.has(Heavy), n.get(Body), n.get(Loud).intent, hosts[0].get(Loud).x, pick(Loud).x].join())
console.log(n.carrier.guns(), both.carrier.guns(), plain.carrier.guns(), both.get(Gun).heat, both.get(Heavy).heat, plain.has(Heavy))
both.removeAspect(Heavy)
console.log(both.carrier.guns(), both.get(Gun).heat, both.has(Heavy))
"#
    );
    let code = exact(&main);
    assert!(code.contains("registry._aspects !== void 0 ? registry.body : registry.get(Body)"), "{code}");
    // `Gun` is extended by `Heavy`, which has its name: the instance's class is tested.
    assert!(code.contains("n._aspects !== void 0 && n.gun !== void 0 && n.gun.constructor === Gun ? n.gun : n.get(Gun)"), "{code}");
    assert!(code.contains("n.gun.constructor === Heavy ? n.gun : n.get(Heavy)"), "{code}");
    assert!(code.contains("n.gun.constructor === Gun ? true : n.has(Gun)"), "{code}");
    // On `this.node` in an aspect the class alone is tested.
    assert!(code.contains("this.node.gun !== void 0 && this.node.gun.constructor === Gun ? this.node.gun : this.node.get(Gun)"), "{code}");
    // `Loud` declares a name of its own, so `Body`'s is `Body`'s alone again.
    assert!(code.contains("n._aspects !== void 0 ? n.loud : n.get(Loud)"), "{code}");
    assert!(code.contains("hosts[0].get(Loud)") && code.contains("n.get(c)"), "{code}");
}

#[test]
fn a_class_gets_the_loop_of_its_update() {
    let main = format!(
        r#"{WORLD}
const log: string[] = []
class Mover extends Aspect {{
  static aspect = "mover"
  v = 1
  #secret = 10
  update(dt: number) {{
    if (this.v < 0) return
    if (this.v === 7) return void log.push("seven")
    const step = () => this.v * dt + this.#secret
    for (const k of [1, 2]) {{ if (k === 2) continue; this.node.get(Body).x += step() * k }}
    log.push("moved " + this.node.body.x)
  }}
}}
class Timer extends Aspect {{
  static aspect = "timer"
  t = 0
  update() {{ this.t++; if (this.t === 2) this.node.removeAspect(Timer) }}
}}
class Rare extends Mover {{ static aspect = "rare"; update(dt: number) {{ super.update(dt * 2); log.push("rare") }} }}
class Quiet extends Mover {{ static aspect = "quiet"; static updateWhilePaused = true }}
class Clock extends System {{ static aspect = "clock"; n = 0; update() {{ this.n++ }} }}
const scene = new Scene().system(Clock)
const a = new Host().aspect(Body).aspect(Mover).aspect(Timer)
const b = new Host().aspect(Body).aspect(Mover, {{ v: -1 }}).aspect(Timer)
const c = new Host().aspect(Body).aspect(Mover, {{ v: 7 }}).aspect(Rare).aspect(Quiet, {{ v: 3 }})
const loops: string[] = []
loops.push(tick(0.5))
b.mover.v = 2
tick(0.5)
setPaused(true)
tick(0.5)
setPaused(false)
Mover.prototype.update = function (this: any) {{ log.push("patched " + this.v) }}
loops.push(tick(0.5))
console.log(log.join("\n"), scene.clock.n, a.has(Timer), b.has(Timer), a.body.x, b.body.x, c.body.x)
for (const l of loops) console.log('#' + ' ' + l)
"#
    );
    let (code, out) = exact_run(&main);
    // A class is ticked by its loop while its method is the one the loop was made from: `Quiet`
    // inherits `Mover`'s method and loop; once the prototype's method is replaced, both go back
    // to the generic loop. A system has none.
    if let Some(out) = out {
        let loops: Vec<&str> = out.lines().filter(|l| l.starts_with('#')).collect();
        assert_eq!(loops, ["# Clock:generic Mover:made Timer:made Rare:made Quiet:made", "# Clock:generic Mover:generic Timer:made Rare:made Quiet:generic"]);
    }
    // The loop is beside the method it was made from; a `return` is the next turn.
    assert!(code.contains("static _tickUpdate = ["), "{code}");
    assert!(code.contains("this.prototype.update,") && code.contains("function(items, n, dt)"), "{code}");
    assert!(code.contains("continue tick"), "{code}");
    // `super` cannot move: the override is called from its class's loop. A system has no loop.
    assert!(code.contains("a.update(dt)") || code.contains(".update(dt);"), "{code}");
    let made = code.matches("static _tickUpdate").count();
    assert_eq!(made, 3, "Mover, Timer and Rare (not Quiet, which declares no update; not Clock, a system):\n{code}");
}

/// The loop's element is an instance of its class (or of a subclass that inherits the method, the
/// only others the SDK runs the loop for): what the passes after this one know of `this` in the
/// method they know of the element in the loop. Here the owned values: a native owner's whole value
/// written through a field of the aspect is the owner's hook in the loop as in the method, not the
/// test by name.
#[test]
fn a_loop_s_element_is_known_as_its_class_s_instance() {
    let main = format!(
        r#"{WORLD}
class Ship {{
  static _comps = ["pos"]
  _p = [0, 0, 0]
  get pos(): any {{ return {{ x: this._p[0], y: this._p[1], z: this._p[2] }} }}
  set pos(v: any) {{ this._writeVec("pos", v[0], v[1], v[2]) }}
  _writeComp(_p: string, a: string, v: number) {{ this._p[a === "x" ? 0 : a === "y" ? 1 : 2] = v }}
  _writeVec(_p: string, x: number, y: number, z: number) {{ this._p = [x, y, z] }}
}}
class Pilot extends Aspect {{
  static aspect = "pilot"
  ship: Ship = new Ship()
  n = 0
  update() {{ this.n++; this.ship.pos = [this.n, 2, 3]; this.ship.pos.y = 7 }}
}}
const h = new Host().aspect(Pilot)
tick(1)
tick(1)
console.log(h.pilot.ship._p.join())
"#
    );
    let mut v = vocab(true).unwrap();
    v["schema"] = serde_json::json!(5);
    v["compWrite"] = serde_json::json!({ "hook": "_writeComp", "read": "", "whole": "_writeVec", "list": "_comps", "axes": ["x", "y", "z"] });
    let files: HashMap<String, String> =
        [("/main.ts", main.as_str()), ("/sdk/inject.ts", INJECT), ("/sdk/aspects.ts", ASPECTS)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let out = bundle(Input { files, entry: "/main.ts".into(), inject: vec!["/sdk/inject.ts".into()], fuse: true, values: true, keep: vec!["update".into()], vocab: Some(v), ..Default::default() });
    assert!(out.error.is_none(), "error: {:?}", out.error);
    let code = out.code;
    let at = code.find("static _tickUpdate").expect("the loop");
    let looped = &code[at..];
    assert!(looped.contains(".ship._writeVec(\"pos\", ") && looped.contains(".ship.pos$y = 7"), "the loop's element is a Pilot:\n{code}");
    assert!(!code.contains("\"pos$xyz\" in") && !code.contains("\"pos$y\" in"), "no test by name:\n{code}");
    if let Some(got) = node(&code) {
        assert_eq!(computed(&got), "2,7,3", "{code}");
    }
}

/// An SDK of schemas 4 and 5 asks each instance whether it ticks in a paused frame: with its field
/// named (`skip`), the loop takes the frame's `paused` and tests it, as that SDK's own loop does.
#[test]
fn a_loop_of_an_sdk_that_names_the_paused_field() {
    let main = r#"
class Mover extends Aspect { static aspect = "mover"; x = 0; update(dt: number) { this.x += dt } }
console.log(Mover)
"#;
    let vocab = serde_json::json!({ "schema": 5, "aspects": {
        "base": "Aspect", "single": "System", "name": "aspect", "get": "get", "has": "has",
        "hosts": ["node", "scene"], "store": "_aspects",
        "ticks": { "update": "_tickUpdate" }, "skip": "updateWhilePaused",
    } });
    let code = build_with(main, Some(vocab), false);
    assert!(code.contains("function(items, n, dt, paused)") && code.contains("paused && !a.updateWhilePaused"), "{code}");
}
