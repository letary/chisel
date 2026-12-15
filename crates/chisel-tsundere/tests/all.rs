//! The test files that make engines of their own, as one test program: one link instead of one
//! per file. A file is a module here (`cargo test comptime::` runs one file's tests). `host.rs`
//! is a program of its own: it runs on the process's shared engine, beside which no other engine
//! can be made.

#[path = "bytecode.rs"]
mod bytecode;
#[path = "comptime.rs"]
mod comptime;
#[path = "values.rs"]
mod values;
#[path = "typed.rs"]
mod typed;
#[path = "targets.rs"]
mod targets;
#[path = "aspects.rs"]
mod aspects;
#[path = "implied.rs"]
mod implied;
