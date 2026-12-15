type Items = (any | null)[]
type Runner = (items: Items, n: number, dt: number) => void

export abstract class Aspect {
  node!: any
  scene!: any
  static updateWhilePaused = false
}
export abstract class System extends Aspect {}

const batches = new Map<Function, Items>()
let paused = false
export const setPaused = (p: boolean): void => { paused = p }

const generic: Runner = (items, n, dt) => {
  for (let i = 0; i < n; i++) {
    const a = items[i]
    if (a === null) continue
    a.update(dt)
  }
}
const has = (o: any, name: string): boolean => Object.prototype.hasOwnProperty.call(o, name)
const holder = (from: any): any => {
  let at = from
  while (at !== null && !has(at, "update")) at = Object.getPrototypeOf(at)
  return at
}
/** A loop written from methods above its own (its third element: how many) is used while each
 *  is the method its class's own loop was made from, as the SDK checks it. */
const reaches = (ctor: any, made: any): boolean => {
  let home = holder(ctor.prototype)
  for (let k = 0; k < (made[2] ?? 0); k++) {
    if (home === null) return false
    home = holder(Object.getPrototypeOf(home))
    if (home === null) return false
    const owner = home.constructor
    if (typeof owner !== "function" || !has(owner, "_tickUpdate") || owner._tickUpdate[0] !== home.update) return false
  }
  return true
}
const runnerOf = (ctor: any): Runner => {
  const made = ctor._tickUpdate
  return made !== undefined && made[0] === ctor.prototype.update && reaches(ctor, made) ? made[1] : generic
}
/** One frame: every class's instances, class by class in attach order of the classes. */
export const tick = (dt: number): string => {
  const used: string[] = []
  for (const [ctor, items] of [...batches]) {
    const run = runnerOf(ctor)
    used.push(ctor.name + (run === generic ? ":generic" : ":made"))
    // A paused frame skips a class's whole batch unless the class ticks while paused.
    if (paused && !(ctor as any).updateWhilePaused) continue
    run(items, items.length, dt)
  }
  return used.join(" ")
}

const attach = (host: any, store: Map<Function, any>, ctor: any, opts?: object): void => {
  const inst = new ctor()
  inst.node = host
  if (host instanceof Scene) inst.scene = host
  store.set(ctor, inst)
  host[ctor.aspect] = inst
  if (opts) Object.assign(inst, opts)
  if (typeof inst.update === "function") {
    let items = batches.get(ctor)
    if (!items) batches.set(ctor, (items = []))
    items.push(inst)
  }
}
const detach = (host: any, store: Map<Function, any>, ctor: any): void => {
  const inst = store.get(ctor)
  if (!inst) return
  store.delete(ctor)
  delete host[ctor.aspect]
  const items = batches.get(ctor)
  if (items) items[items.indexOf(inst)] = null
}

export class Host {
  readonly _aspects = new Map<Function, any>()
  aspect(ctor: any, opts?: object): this { attach(this, this._aspects, ctor, opts); return this }
  get(ctor: any): any { return this._aspects.get(ctor) }
  has(ctor: any): boolean { return this._aspects.has(ctor) }
  removeAspect(ctor: any): this { detach(this, this._aspects, ctor); return this }
}
export class Scene {
  readonly _systems = new Map<Function, any>()
  system(ctor: any, opts?: object): this { attach(this, this._systems, ctor, opts); return this }
  get(ctor: any): any { return this._systems.get(ctor) }
  has(ctor: any): boolean { return this._systems.has(ctor) }
}
