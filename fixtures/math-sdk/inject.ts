// The LeCodes SDK's math as the inliner's and the owned values' tests bundle it (tests/inline.rs, tests/values.rs): vec.ts, quat.ts,
// mat4.ts and typed.ts are copies of lecodes-next's sdk/src/math, this file the part of its
// sdk/src/inject.ts that makes them globals.
export { f64, i32, type Struct, type Shared } from "./typed"
export { Vec2, Vec3, type Vec2Like, type Vec3Like } from "./vec"
export { Quat } from "./quat"
export { Mat4 } from "./mat4"
