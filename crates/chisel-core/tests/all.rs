//! Every test file of the crate as one test program: one link of the bundler instead of one per
//! file. A file is a module here (`cargo test bundle::` runs one file's tests); `common` is shared.

mod common;

#[path = "aspects.rs"]
mod aspects;
#[path = "bundle.rs"]
mod bundle;
#[path = "comptime.rs"]
mod comptime;
#[path = "flatten_ui.rs"]
mod flatten_ui;
#[path = "getters.rs"]
mod getters;
#[path = "host.rs"]
mod host;
#[path = "infer.rs"]
mod infer;
#[path = "inline.rs"]
mod inline;
#[path = "json.rs"]
mod json;
#[path = "methods.rs"]
mod methods;
#[path = "modules.rs"]
mod modules;
#[path = "namespaces.rs"]
mod namespaces;
#[path = "places.rs"]
mod places;
#[path = "reactive_ui.rs"]
mod reactive_ui;
#[path = "resolve.rs"]
mod resolve;
#[path = "scan.rs"]
mod scan;
#[path = "tla.rs"]
mod tla;
#[path = "types.rs"]
mod types;
#[path = "values.rs"]
mod values;
#[path = "vocab.rs"]
mod vocab;
