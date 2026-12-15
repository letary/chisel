//! The aspects pass (`chisel_core::aspects`) on the tsundere engine: programs on chisel-core's
//! model of an SDK's aspects (`fixtures/aspects-sdk/`), each class ticked through the loop the pass
//! makes of its update method, run as text and as the bytecode file (`TSUN_DEV`: the engine's
//! `tsun-dev` binary; skipped without it), readable and minified, each against what node prints.
//! The loops are what a host runs every frame; the bytecode is what it runs them as.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use chisel_core::{Format, Input};

const INJECT: &str = include_str!("../../../fixtures/aspects-sdk/inject.ts");
const ASPECTS: &str = include_str!("../../../fixtures/aspects-sdk/aspects.ts");
const TYPED: &str = include_str!("../../../fixtures/math-sdk/typed.ts");

fn input(main: &str, minify: bool) -> Input {
    // The aspects' model and the declared number types (`f64` fields make a class typed, as an
    // app's aspects are).
    let inject = format!("{INJECT}\nexport {{ f64, i32 }} from \"./typed\"\n");
    let files: HashMap<String, String> = [("/main.ts", main), ("/sdk/inject.ts", inject.as_str()), ("/sdk/aspects.ts", ASPECTS), ("/sdk/typed.ts", TYPED)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let vocab = serde_json::json!({
        "schema": 6,
        "aspects": {
            "base": "Aspect", "single": "System", "name": "aspect", "get": "get", "has": "has",
            "hosts": ["node", "scene"], "store": "_aspects",
            "ticks": { "update": "_tickUpdate" },
        },
        "compWrite": { "hook": "_writeComp", "read": "", "whole": "_writeVec", "list": "_comps", "axes": ["x", "y", "z"] },
    });
    Input {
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
        vocab: Some(vocab),
        names: None,
        comptime: Default::default(),
        host: None,
    }
}

static N: AtomicUsize = AtomicUsize::new(0);

fn run(cmd: &mut Command, what: &str) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{what} failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

fn file(ext: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("chisel-aspects-tsun-{}-{}.{ext}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, bytes).unwrap();
    path
}

/// `main` bundled (readable and minified) and run on node, as text and as bytecode on the engine:
/// each prints `want`.
fn same_everywhere(name: &str, main: &str, want: &str) {
    let tsun = std::env::var("TSUN_DEV").ok();
    if tsun.is_none() {
        eprintln!("TSUN_DEV not given: the engine's runs are skipped");
    }
    for minify in [false, true] {
        let (out, tsb) = chisel_tsundere::bundle(input(main, minify), true);
        assert!(out.error.is_none(), "{name}: {:?}", out.error);
        let tsb = tsb.unwrap_or_else(|| panic!("{name}: no bytecode file: {:?}", out.diagnostics));
        assert!(out.code.contains("_tickUpdate"), "{name}: no loop was made:\n{}", out.code);
        assert_eq!(run(Command::new("node").arg(file("mjs", out.code.as_bytes())), "node"), want, "{name}: node, minify {minify}\n{}", out.code);
        if let Some(t) = &tsun {
            let (js, tb) = (file("js", out.code.as_bytes()), file("tsb", &tsb));
            run(Command::new(t).arg("verify").arg(&tb), "verify");
            assert_eq!(run(Command::new(t).arg("run").arg(&js), "the text"), want, "{name}: text, minify {minify}\n{}", out.code);
            assert_eq!(run(Command::new(t).arg("run").arg(&tb), "the bytecode"), want, "{name}: bytecode, minify {minify}\n{}", out.code);
            let _ = std::fs::remove_file(js);
            let _ = std::fs::remove_file(tb);
        }
    }
}

/// An update that calls another method of its class, ticked through the class's loop (the
/// element, the `this` of the method, is the loop's `const a = items[i]`); the class typed by its
/// `f64` fields, as an app's aspects are. The loop's element is known as the class's instance (a
/// native owner written through it is the owner's hook), and that knowledge must not reach the
/// engine as a place: the class's own place in the back end's table names its `f64` field locals,
/// so an element declared there was compiled `ToF64 items[i]` (a NaN, `.step` undefined).
#[test]
fn an_update_calling_a_method_of_its_class_in_the_loop() {
    let main = r#"
class Ship {
  static _comps = ["pos"]
  _p = [0, 0, 0]
  get pos(): any { return { x: this._p[0], y: this._p[1], z: this._p[2] } }
  set pos(v: any) { this._writeVec("pos", v[0], v[1], v[2]) }
  _writeComp(_p: string, a: string, v: number) { this._p[a === "x" ? 0 : a === "y" ? 1 : 2] = v }
  _writeVec(_p: string, x: number, y: number, z: number) { this._p = [x, y, z] }
}
class Mover extends Aspect {
  static aspect = "mover"
  x: f64 = 0
  vx: f64 = 1
  ship: Ship = new Ship()
  step(dt: f64, k: f64): void { this.x += this.vx * dt * k }
  update(dt: number) { this.step(dt, 2); this.ship.pos = [this.x, 0, this.vx]; this.ship.pos.y = 7 }
}
class Idle extends Aspect { static aspect = "idle"; n = 0; update() { this.n++ } }
const a = new Host().aspect(Mover).aspect(Idle)
const b = new Host().aspect(Mover, { vx: 3 })
tick(0.5)
setPaused(true)
tick(0.5)
setPaused(false)
tick(0.5)
console.log(a.mover.x, b.mover.x, a.idle.n, a.mover.ship._p.join(), b.mover.ship._p.join())
"#;
    let (out, _) = chisel_tsundere::bundle(input(main, false), false);
    let code = &out.code;
    let looped = &code[code.find("static _tickUpdate").expect("the loop")..];
    assert!(looped.contains(".ship._writeVec(\"pos\", ") && !code.contains("\"pos$xyz\" in"), "the element is a Mover:\n{code}");
    same_everywhere("an update calling a method", main, "2 6 2 2,7,1 6,7,3\n");
}

/// A body written into the loop reads the element's fields as the method read `this`'s: the
/// loop's `items` is hinted an array of the class's instances (a place of its own, where the
/// method's body opens), so the engine types the reads behind a guard. What the guard meets and
/// must not break on: a removed instance (a null in the pass that removed it) and a subclass that
/// inherits the method, ticked by the same loop with another layout.
#[test]
fn a_body_in_the_loop_reads_the_element_s_fields_typed() {
    let main = r#"
class Mover extends Aspect {
  static aspect = "mover"
  x: f64 = 0
  vx: f64 = 1
  left: i32 = 3
  update(dt: number) {
    this.x += this.vx * dt
    this.left -= 1
    if (this.left === 0) this.node.removeAspect(Mover)
  }
}
class Wide extends Mover { static aspect = "wide"; extra: f64 = 5; label = "w" }
const hosts = [new Host().aspect(Mover), new Host().aspect(Mover, { vx: 2, left: 1 }), new Host().aspect(Mover, { vx: 4 }), new Host().aspect(Wide, { vx: 8 })]
const seen = hosts.map(h => h.mover ?? h.wide)
for (let k = 0; k < 4; k++) tick(0.5)
console.log(seen.map(m => m.x).join(), hosts.map(h => h.has(Mover) || h.has(Wide)).join(), seen[3].extra, seen[3].label)
"#;
    same_everywhere("a body in the loop", main, "1.5,1,6,16 false,false,false,true 5 w\n");
    let Ok(tsun) = std::env::var("TSUN_DEV") else { return };
    let (out, tsb) = chisel_tsundere::bundle(input(main, false), true);
    let tb = file("tsb", &tsb.unwrap_or_else(|| panic!("no bytecode file: {:?}", out.diagnostics)));
    let dis = run(Command::new(&tsun).arg("dis").arg(&tb), "dis");
    let _ = std::fs::remove_file(tb);
    // The loop is the function that reads `items[i]` and steps its counter as an int32.
    let looped = dis.split("\nfn #").find(|f| f.contains(" <fn> ") && f.contains("AddIW")).unwrap_or_else(|| panic!("no counted loop:\n{dis}"));
    assert!(looped.contains("GetField") && !looped.contains("GetProp   r") || looped.matches("GetField").count() >= 2, "the element's fields are read typed:\n{looped}");
}

/// `super.update(dt)` as a statement is the parent's method written in its place (two classes up
/// here, a `return` of a parent leaving only its own part), and a typed class that inherits its
/// update gets a loop of its own. The loop says how many classes up it reaches, and the SDK uses
/// it only while those methods are the ones their classes' loops were made from: a parent's
/// method replaced at run time is what `super` calls from then on.
#[test]
fn a_super_call_is_the_parent_s_body_and_an_heir_has_its_own_loop() {
    let main = r#"
const log: string[] = []
class Unit extends Aspect {
  static aspect = "unit"
  x: f64 = 0
  speed: f64 = 1
  update(dt: number) {
    if (this.speed < 0) return
    this.x += this.speed * dt
  }
}
class Soldier extends Unit {
  static aspect = "soldier"
  ammo: i32 = 3
  update(dt: number) {
    super.update(dt * 2)
    this.ammo -= 1
  }
}
class Captain extends Soldier {
  static aspect = "captain"
  rank: f64 = 1
  update(dt: number) {
    if (this.rank > 5) { super.update(dt); return }
    super.update(dt)
    this.rank += dt
  }
}
class Guard extends Soldier { static aspect = "guard"; post: f64 = 7 }
const a = new Host().aspect(Unit).aspect(Soldier).aspect(Captain).aspect(Guard)
const b = new Host().aspect(Unit, { speed: -1 }).aspect(Soldier, { speed: -1 }).aspect(Captain, { speed: -1, rank: 9 }).aspect(Guard, { speed: 4 })
const state = () => [a, b].map(h => [h.unit.x, h.soldier.x, h.soldier.ammo, h.captain.x, h.captain.ammo, h.captain.rank, h.guard.x, h.guard.ammo, h.guard.post].join()).join(" | ")
const loops: string[] = []
loops.push(tick(0.5))
log.push(state())
Unit.prototype.update = function (this: any, dt: number) { this.x -= dt }
loops.push(tick(0.5))
log.push(state())
console.log(log.join("\n"))
for (const l of loops) console.log('#' + ' ' + l)
"#;
    let want = "0.5,1,2,1,2,1.5,1,2,7 | 0,0,2,0,2,9,4,2,7\n0,0,1,0,1,2,0,1,7 | -0.5,-1,1,-1,1,9,3,1,7\n# Unit:made Soldier:made Captain:made Guard:made\n# Unit:generic Soldier:generic Captain:generic Guard:generic\n";
    same_everywhere("a super call", main, want);
    let (out, _) = chisel_tsundere::bundle(input(main, false), false);
    let code = &out.code;
    assert_eq!(code.matches("static _tickUpdate").count(), 4, "each class has a loop, the heir too:\n{code}");
    let looped: String = code.split("static _tickUpdate").skip(1).map(|s| s.split("\n    ];").next().unwrap_or("")).collect();
    assert!(!looped.contains("super."), "no `super` call is left in a loop:\n{code}");
}
