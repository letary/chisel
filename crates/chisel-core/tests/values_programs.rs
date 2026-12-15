// The programs of the owned values' tests (`tests/values.rs`; the engine's runs of the same in
// `crates/chisel-tsundere/tests/values.rs` include this file). Each prints with `show`, which
// writes `-0` as such. `Same`: the program does what it did before the rule (the pass changes how,
// not what); `Rule`: the rule changes it, and it prints exactly this with the pass.

#[allow(dead_code)]
pub enum Want {
    Same,
    Rule(&'static str),
}

#[allow(dead_code)]
pub const SHOW: &str = "const show = (...a: unknown[]) => console.log(a.map((x) => (typeof x === \"number\" && Object.is(x, -0) ? \"-0\" : String(x))).join(\" \"))\n";

/// An author's struct classes besides the SDK's math: a composite one whose constructor takes its
/// fields in order (`Ray`), one whose does not (`Plane`, a copy made without its constructor).
#[allow(dead_code)]
pub const SHAPES: &str = "class Ray implements Struct {\n  origin: Vec3\n  dir: Vec3\n  constructor(origin: Vec3Like, dir: Vec3Like) { this.origin = new Vec3(origin); this.dir = new Vec3(dir) }\n  at(t: number): Vec3 { return this.origin.scaleAndAdd(this.dir, t) }\n  shift(d: number) { this.origin.x += d }\n}\n\
class Plane implements Struct {\n  normal: Vec3\n  d: f64 = 0\n  constructor(normal: Vec3Like, point: Vec3Like) { this.normal = new Vec3(normal).normalize(); this.d = this.normal.dot(point) }\n  hit(r: Ray): number { return (this.d - this.normal.dot(r.origin)) / this.normal.dot(r.dir) }\n}\n";

#[allow(dead_code)]
pub const PROGRAMS: &[(&str, &str, Want)] = &[
    (
        "copy on read: independent both ways",
        "class Ship { pos = new Vec3(1, 2, 3); vel: Vec3 = new Vec3(0, 0, -1) }\n\
const s = new Ship()\nconst p = s.pos\np.x = 9\ns.pos.y = 7\nshow(s.pos.x, s.pos.y, p.x, p.y)\n\
function f(v: Vec3) { v.z = 100 }\nf(s.vel)\nshow(s.vel.z)\nconst a: any = s\nconst q = a.pos\nq.z = 50\nshow(s.pos.z, q.z, s.pos === s.pos)\n",
        Want::Rule("1 7 9 2\n-1\n3 50 false\n"),
    ),
    (
        "every write form, the owner known",
        "class Ship {\n  pos = new Vec3(1, 2, 3)\n  run(): number[] {\n    const out: number[] = []\n    this.pos.x = 4; this.pos.x += 1.5; this.pos.y -= 3; this.pos.z *= -2; this.pos.x /= 2\n\
    this.pos.y = 7; this.pos.y %= 4; this.pos.z **= 2; out.push(this.pos.x++, ++this.pos.y, this.pos.z--, --this.pos.z)\n\
    this.pos.x = 5; this.pos.x <<= 2; this.pos.x >>= 1; this.pos.x >>>= 1; this.pos.x &= 6; this.pos.x |= 9; this.pos.x ^= 3\n\
    this.pos.y = 0; this.pos.y ||= 8; this.pos.y &&= 2; this.pos.z = NaN; this.pos.z ??= 1\n\
    out.push(this.pos.x, this.pos.y, this.pos.z);\n    [this.pos.x, this.pos.y] = [10, 20];\n    ({ a: this.pos.z } = { a: -0 })\n\
    for (this.pos.x of [30, 31]) out.push(this.pos.x)\n    out.push(this.pos.y, this.pos.z)\n    return out\n  }\n}\n\
const s = new Ship()\nshow(...s.run())\nconst t = new Ship()\nt.pos.x = 2; t.pos.y += t.pos.x; t.pos.z++\nshow(t.pos.x, t.pos.y, t.pos.z, JSON.stringify(t))\n",
        Want::Same,
    ),
    (
        "every write form, the owner unknown",
        "class Ship { pos = new Vec3(1, 2, 3) }\nfunction run(o: any): number[] {\n  const out: number[] = []\n  o.pos.x = 4; o.pos.x += 1.5; o.pos.y -= 3; o.pos.z *= -2; o.pos.x /= 2\n\
  o.pos.y = 7; o.pos.y %= 4; o.pos.z **= 2; out.push(o.pos.x++, ++o.pos.y, o.pos.z--, --o.pos.z)\n\
  o.pos.x = 5; o.pos.x <<= 2; o.pos.x >>= 1; o.pos.x >>>= 1; o.pos.x &= 6; o.pos.x |= 9; o.pos.x ^= 3\n\
  o.pos.y = 0; o.pos.y ||= 8; o.pos.y &&= 2; o.pos.z = NaN; o.pos.z ??= 1\n\
  out.push(o.pos.x, o.pos.y, o.pos.z);\n  [o.pos.x, o.pos.y] = [10, 20];\n  ({ a: o.pos.z } = { a: -0 })\n\
  for (o.pos.x of [30, 31]) out.push(o.pos.x)\n  out.push(o.pos.y, o.pos.z, o.pos.w)\n  return out\n}\n\
show(...run(new Ship()))\nshow(...run({ pos: { x: 1, y: 2, z: 3 } }))\nconst getter = { get pos() { return { x: 1, y: 2, z: 3 } } }\nshow(...run(getter))\n\
let n = 0\nconst once = (): any => { n++; return s }\nconst s = new Ship()\nonce().pos.x += 1\nonce().pos.y++\nshow(n, s.pos.x, s.pos.y)\n",
        Want::Same,
    ),
    (
        "nested owners, struct and ordinary owner classes",
        "class Segment { ray: Ray = new Ray([0, 0, 0], [1, 0, 0]); floor = new Plane([0, 2, 0], [0, -2, 0]); tag = \"s\" }\n\
const s = new Segment()\ns.ray.origin.y = 5\ns.ray.dir.x *= 2\nshow(s.ray.origin.y, s.ray.dir.x, s.ray.at(2).x, JSON.stringify(s.ray))\n\
s.ray.shift(4)\nshow(s.ray.origin.x, s.floor.hit(new Ray([0, 3, 0], [0, -1, 0])), s.floor.normal.y, s.floor.d)\n\
s.ray.origin = [7, 8, 9]\ns.ray = new Ray([1, 1, 1], [0, 0, 1])\nshow(s.ray.origin.x, s.ray.dir.z, s.ray instanceof Ray, s.floor instanceof Plane)\n\
function deep(o: any) { o.ray.origin.z -= 3; o.ray.dir.y++; o.floor.normal.set(0, 0, 1); return o.ray.origin.z }\nshow(deep(s), s.ray.origin.z, s.ray.dir.y, s.floor.normal.z)\n\
show(JSON.stringify(s))\nconst r = new Ray([1, 2, 3], [4, 5, 6])\nr.origin.x += r.dir.z\nshow(r.origin.x, JSON.stringify(r))\n",
        Want::Same,
    ),
    (
        "a nested copy is a copy",
        "class Segment { ray: Ray = new Ray([0, 0, 0], [1, 0, 0]) }\nconst s = new Segment()\nconst r = s.ray\nr.origin.x = 77\nconst o = s.ray.origin\no.y = 66\nshow(s.ray.origin.x, s.ray.origin.y, r.origin.x, o.y)\n",
        Want::Rule("0 0 77 66\n"),
    ),
    (
        "subclasses",
        "class Base { pos = new Vec3(1, 2, 3); name = \"b\"; nudge() { this.pos.x += 10; return this.pos.x } }\n\
class Sub extends Base { vel = new Vec2(3, 4); speed() { return this.vel.length() + this.pos.y } }\n\
class Again extends Sub { pos = new Vec3(-1, -2, -3) }\n\
const u = new Sub()\nu.vel.y += 1\nshow(u.nudge(), u.speed(), JSON.stringify(u))\nconst g = new Again()\nshow(g.nudge(), g.pos.y, JSON.stringify(g), g instanceof Base)\n",
        Want::Same,
    ),
    (
        "the setter takes what the constructor takes",
        "class Ship { pos = new Vec3() }\nconst s = new Ship()\nconst out: string[] = []\n\
s.pos = [1, 2, 3]; out.push(JSON.stringify(s.pos))\ns.pos = new Float32Array([4, 5, 6]); out.push(JSON.stringify(s.pos))\n\
s.pos = new Vec3(7, 8, 9); out.push(JSON.stringify(s.pos))\nconst a: any = s\na.pos = [10, 11, 12]; out.push(JSON.stringify(s.pos))\n\
const v = new Vec3(1, 1, 1)\ns.pos = v\nv.x = 99\nout.push(String(s.pos.x))\nshow(out.join(\" \"))\n",
        Want::Rule("{\"x\":1,\"y\":2,\"z\":3} {\"x\":4,\"y\":5,\"z\":6} {\"x\":7,\"y\":8,\"z\":9} {\"x\":10,\"y\":11,\"z\":12} 1\n"),
    ),
    (
        "methods on the path: pure on a copy, writing ones stored back",
        "class Ship {\n  pos = new Vec3(1, 2, 3)\n  vel = new Vec3(0.5, 0.25, -1)\n  q = new Quat()\n\
  step(dt: number) { this.pos = this.pos.add(this.vel.scale(dt)); return this.pos.length() }\n\
  reset() { this.pos.set(0, 0, 1); this.q.copy(Quat.fromEuler(0, 90, 0)); return this.pos.z + this.q.w }\n}\n\
const s = new Ship()\nshow(s.step(2).toFixed(6), s.pos.dot(s.vel), s.pos.normalize().x.toFixed(6), s.reset().toFixed(6))\n\
const back = s.pos.set(4, 5, 6)\nshow(s.pos.x, back.y, JSON.stringify(s.q.toArray().map((x) => +x.toFixed(6))))\n\
function viaAny(o: any) { o.pos.copy([7, 7, 7]); o.vel.set(1, 2, 3).x; return o.pos.add(o.vel).z }\nshow(viaAny(s), s.pos.x, s.vel.z)\n\
let calls = 0\nconst arg = () => { calls++; s.pos.y = 50; return 1 }\ns.pos.set(arg(), s.pos.y, 2)\nshow(calls, s.pos.x, s.pos.y, s.pos.z)\n",
        Want::Same,
    ),
    (
        "fields with no initialiser",
        "class Ship { rot: Quat; at: Vec3; constructor(x: number) { this.at = new Vec3(x, 0, 0) } }\nconst s = new Ship(5)\nshow(s.rot.w, s.rot.x, s.at.x, JSON.stringify(s))\n",
        Want::Rule("1 0 5 {\"rot\":{\"x\":0,\"y\":0,\"z\":0,\"w\":1},\"at\":{\"x\":5,\"y\":0,\"z\":0}}\n"),
    ),
    (
        "references stay references",
        "class Holder {\n  shared: Shared<Vec3> = new Vec3(1, 1, 1)\n  target?: Vec3\n  maybe: Vec3 | null = null\n  either: Vec3 | Vec2 = new Vec2(1, 2)\n  list: Vec3[] = [new Vec3()]\n  _back: Vec3 = new Vec3()\n  m: Mat4 = new Mat4()\n}\n\
const h = new Holder()\nconst v = new Vec3(5, 5, 5)\nh.shared = v; v.x = 6\nh.target = v; v.y = 7\nh.maybe = v; v.z = 8\nconst e = h.either; e.x = 9\nconst l = h.list[0]; l.x = 3\nconst b = h._back; b.y = 4\nconst m = h.m; m.m[12] = 2\n\
show(h.shared.x, h.target!.y, h.maybe!.z, h.either.x, h.list[0].x, h._back.y, h.m.m[12], h.shared === v)\n",
        Want::Same,
    ),
    (
        "JSON and enumeration",
        "class Ship { name = \"s\"; pos = new Vec3(1, -0, 3); hp = 2 }\nclass Own { pos = new Vec3(1, 2, 3); toJSON() { return { mine: this.pos.x } } }\n\
const s = new Ship()\nshow(JSON.stringify(s), JSON.stringify([s, new Own()]), JSON.stringify(s, null, 1).length, \"pos\" in s)\n\
show(Object.keys(s).join(\",\"), Object.keys({ ...s }).length, Object.prototype.hasOwnProperty.call(s, \"pos\"))\n",
        Want::Rule("{\"name\":\"s\",\"pos\":{\"x\":1,\"y\":0,\"z\":3},\"hp\":2} [{\"name\":\"s\",\"pos\":{\"x\":1,\"y\":0,\"z\":3},\"hp\":2},{\"mine\":1}] 69 true\nname,pos$x,pos$y,pos$z,hp 5 false\n"),
    ),
    (
        "a class the bundler cannot see: from `any`",
        "class Ship { pos = new Vec3(1, 2, 3) }\nconst make = (k: string): any => (k === \"ship\" ? new Ship() : { pos: { x: 1, y: 2, z: 3 } })\n\
for (const k of [\"ship\", \"plain\"]) {\n  const o = make(k)\n  o.pos.x += 1\n  o.pos.y = o.pos.x * 2\n  const before = o.pos.z\n  o.pos.z--\n  show(k, o.pos.x, o.pos.y, o.pos.z, before)\n}\n\
const nul: any = null\ntry { nul.pos.x = 1 } catch (e) { show(e instanceof TypeError) }\ntry { show(nul.pos.x) } catch (e) { show(e instanceof TypeError) }\n",
        Want::Same,
    ),
    (
        "native owners: hooks",
        "class Body {\n  static _comps = [\"velocity\"]\n  _v = [1, 2, 3]\n  writes = 0\n  get velocity(): Vec3 { return new Vec3(this._v[0], this._v[1], this._v[2]) }\n  set velocity(v: Vec3Like) { this._v = [v[0] ?? (v as Vec3).x, v[1] ?? (v as Vec3).y, v[2] ?? (v as Vec3).z]; this.writes++ }\n\
  _writeComp(_p: string, a: string, v: number) { this._v[a === \"x\" ? 0 : a === \"y\" ? 1 : 2] = v; this.writes += 10 }\n  _readComp(_p: string, a: string) { return this._v[a === \"x\" ? 0 : a === \"y\" ? 1 : 2] }\n}\n\
const b = new Body()\nb.velocity.y = 7\nb.velocity.x += 3\nshow(b.velocity.x, b.velocity.y, b.writes)\nb.velocity.set(0, 0, 9)\nshow(b._v.join(\",\"), b.writes)\n\
function viaAny(o: any) { o.velocity.z = 4; return o.velocity.z }\nshow(viaAny(b), b.writes)\n",
        Want::Rule("4 7 20\n0,0,9 21\n4 31\n"),
    ),
    (
        "native owners: whole values written as literals",
        "class Body {
  static _comps = [\"position\"]
  _p: number[] = [0, 0, 0]
  writes = 0
  get position(): Vec3 { return new Vec3(this._p[0], this._p[1], this._p[2]) }
  set position(v: any) { this._writeVec(\"position\", v.x ?? v[0], v.y ?? v[1], v.z ?? v[2]) }
  _writeComp(_p: string, a: string, v: number) { this._p[a === \"x\" ? 0 : a === \"y\" ? 1 : 2] = v; this.writes++ }
  _writeVec(_p: string, x: number, y: number, z: number) { this._p = [+x, +y, +z]; this.writes++ }
}
class Flat {
  static _comps = [\"position\"]
  _p: number[] = [0, 0]
  get position(): Vec2 { return new Vec2(this._p[0], this._p[1]) }
  set position(v: any) { this._writeVec(\"position\", v.x ?? v[0], v.y ?? v[1]) }
  _writeComp(_p: string, a: string, v: number) { this._p[a === \"x\" ? 0 : 1] = v }
  _writeVec(_p: string, x: number, y: number) { this._p = [+x, +y] }
}
class Ship { position = new Vec3(1, 2, 3) }
const log: string[] = []
const val = (tag: string, v: number) => { log.push(tag); return v }
const b = new Body()
const get = (tag: string) => { log.push(tag); return b }
const x = 4, y = 5
b.position = [1, 2, 3]
show(b._p.join(), b.writes)
b.position = { z: 6, x, y }
show(b._p.join(), b.writes)
b.position = new Vec3(7, 8, x * 2 + 1)
show(b._p.join(), b.writes)
get(\"a\").position = [val(\"b\", 1), val(\"c\", 2), val(\"d\", 3)]
get(\"e\").position = { x: val(\"f\", 1), y: val(\"g\", 2), z: val(\"h\", 3) }
get(\"i\").position = { y: val(\"j\", 1), x: val(\"k\", 2), z: 0 }
show(log.join(\"\"), b._p.join(), b.writes)
const used = (b.position = [9, 9, 9])
show(Array.isArray(used), b._p.join(), (b.position = [1, 1, 1], b.writes))
for (let i = 0; i < 2; i++, b.position = [i, i, i]) b.position = [i, 0, 0]
show(b._p.join(), b.writes)
const arr = [3, 2, 1]
b.position = [...arr]
show(b._p.join())
b.position = [1, , 3]
show(b._p.join())
b.position = [1, 2]
show(b._p.join(), b.writes)
function viaAny(o: any) { o.position = [10, 20, 30]; o.position = { x: 1, y: 2, z: 3 }; return o }
function viaAny2(o: any) { o.position = [5, 6]; return o }
const rec: any = { position: null }
show(viaAny(b)._p.join(), viaAny(rec).position.x, viaAny(new Ship()).position.z, viaAny(new Flat())._p.join(), b.writes)
show(viaAny2(new Flat())._p.join(), viaAny2(b)._p.join(), JSON.stringify(viaAny2({}).position))
const f = new Flat()
f.position = [1, 2]
f.position = { y: 4, x: 3 }
show(f._p.join(), b.writes)
const nul: any = null
try { nul.position = [1, 2, 3] } catch (e) { show(e instanceof TypeError) }
",
        Want::Same,
    ),
    (
        "native owners through a generic base's type parameter",
        "class Body {
  static _comps = [\"position\"]
  _p: number[] = [0, 0, 0]
  writes = 0
  get position(): Vec3 { return new Vec3(this._p[0], this._p[1], this._p[2]) }
  set position(v: any) { this._writeVec(\"position\", v.x ?? v[0], v.y ?? v[1], v.z ?? v[2]) }
  _writeComp(_p: string, a: string, v: number) { this._p[a === \"x\" ? 0 : a === \"y\" ? 1 : 2] = v; this.writes++ }
  _writeVec(_p: string, x: number, y: number, z: number) { this._p = [+x, +y, +z]; this.writes++ }
}
class Other { position: any = null }
abstract class Asp<K extends string, P = Body, E = {}> {
  node: P
  constructor(n: P) { this.node = n }
}
abstract class Sys<K extends string, S = Body> extends Asp<K, S> {}
class Mover extends Asp<\"mover\", Body> { x = 4; run() { this.node.position = [this.x, 0, 1]; this.node.position.y = 5; return this.node.position.y } }
class Def extends Asp<\"def\"> { run() { this.node.position = [1, 2, 3]; this.node.position.z += 1; return this.node._p.join() } }
class Two extends Sys<\"two\"> { run() { this.node.position = [7, 8, 9]; return this.node.position.x } }
class Two2 extends Sys<\"two2\", Body> { run() { this.node.position = { x: 1, y: 1, z: 1 }; return this.node._p.join() } }
class Loose extends Asp<\"loose\", Body | Other> { run() { this.node.position = [6, 6, 6]; return JSON.stringify(this.node.position) } }
const b = new Body()
const m = new Mover(b)
show(m.run(), b._p.join(), b.writes)
show(new Def(b).run(), new Two(b).run(), new Two2(b).run(), b.writes)
show(new Loose(b).run(), new Loose(new Other()).run(), b.writes)
",
        Want::Rule("5 4,5,1 2\n1,2,4 7 1,1,1 6\n{\"x\":6,\"y\":6,\"z\":6} [6,6,6] 7\n"),
    ),
    (
        "receivers declared with a type that is no owner",
        "class Ship { pos = new Vec3(1, 2, 3) }
type Rec = { pos: { x: number, y: number, z: number } }
interface Face { dir: 1 | -1, x: number }
interface Maybe { pos: Vec3 }
class Holder { faces: Face[] = [{ dir: 1, x: 2 }, { dir: -1, x: 3 }]; ships: Ship[] = [new Ship()] }
function a(r: Rec) { r.pos.x += 1; return r.pos.x }
function b(m: Maybe) { m.pos.x += 1; return m.pos.x }
function c(u: Rec | Ship) { u.pos.y += 1; return u.pos.y }
function d(h: Holder) { let t = 0; for (const f of h.faces) t += f.x * f.dir; for (const s of h.ships) s.pos.z += 1; return t + h.ships[0].pos.z }
interface Hit { dir: number, origin: number[], hit: boolean }
function e(h: Hit) { return h.dir + h.origin[0] }
const ray = new Ray([1, 0, 0], [0, 1, 0])
const s = new Ship()
show(a({ pos: { x: 1, y: 2, z: 3 } }), b(s), b({ pos: new Vec3() }), c(s), c({ pos: { x: 0, y: 0, z: 0 } }), d(new Holder()), e({ dir: 2, origin: [3], hit: true }), ray.at(1).y, s.pos.x, s.pos.y)
",
        Want::Same,
    ),
    (
        "a composite value an object owns, in calls and as a receiver",
        "class Laser {
  beam: Ray = new Ray([0, 5, 0], [0, -1, 0])
  sweep(wall: Plane, i: number): number {
    this.beam.origin.x = i * 0.5
    this.beam.dir.z = (i & 7) * 0.25
    return (wall.hit(this.beam) || 0) + this.beam.at(2).y + this.beam.at(i).z
  }
}
const l = new Laser()
const wall = new Plane([1, 0, 0.5], [4, 0, 0])
let t = 0
for (let i = 0; i < 20; i++) t += l.sweep(wall, i)
show(t, JSON.stringify(l))
",
        Want::Same,
    ),
    (
        "evaluation order, exceptions, NaN and -0",
        "class Ship { pos = new Vec3(-0, NaN, 1) }\nconst log: string[] = []\nconst s = new Ship()\nconst get = (tag: string) => { log.push(tag); return s }\nconst val = (tag: string, v: number) => { log.push(tag); return v }\n\
get(\"a\").pos.x = val(\"b\", 2)\nget(\"c\").pos.y += val(\"d\", 3)\nshow(log.join(\"\"), s.pos.x, s.pos.y, Object.is(new Ship().pos.x, -0), new Ship().pos.y)\n\
const n: Ship = null as any\ntry { n.pos.x = 1 } catch (e) { show(\"throws\", e instanceof TypeError) }\ntry { show(n.pos.y) } catch (e) { show(\"throws\", e instanceof TypeError) }\n",
        Want::Same,
    ),
];
