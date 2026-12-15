//! The declared number types (`types.rs`): what is collected and by which name, the gates found
//! through the inject entries, the check's modules, and the two minifications: the text the
//! minifier's own, the back end's tree with the typed calls kept.

use std::collections::HashMap;

use chisel_core::types::{NumType, Types};
use chisel_core::{Format, Hooks, Input, Output, Tree};
use swc_core::ecma::ast::{CallExpr, Callee, Expr};
use swc_core::ecma::visit::{Visit, VisitWith};

use crate::common;

const SDK_TYPED: &str = "export type f64 = number;\nexport type i32 = number;\nexport function f64(x: number): number { return +x; }\nexport function i32(x: number): number { return x | 0; }\n";
const SDK_INJECT: &str = "export { f64, i32 } from \"./typed\";\n";

fn input(files: &[(&str, &str)], minify: bool) -> Input {
    let mut files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
    files.insert("/sdk/typed.ts".into(), SDK_TYPED.into());
    files.insert("/sdk/inject.ts".into(), SDK_INJECT.into());
    Input { files, entry: "/main.ts".into(), scan: false, inject: vec!["/sdk/inject.ts".into()], format: Format::Esm, minify, fuse: false, number_hints: false, values: true, assets: Default::default(), define: Default::default(), sourcemap: false, keep: Default::default(), reactive_ui: false, flatten_ui: false, vocab: common::sdk_vocab(), names: None, comptime: Default::default(), host: None }
}

/// The bundle, and the table and the calls of the tree a back end gets.
fn bundle(files: &[(&str, &str)], minify: bool) -> (Output, Types, usize) {
    struct Calls(usize);
    impl Visit for Calls {
        fn visit_call_expr(&mut self, c: &CallExpr) {
            if matches!(&c.callee, Callee::Expr(e) if matches!(&**e, Expr::Ident(_))) {
                self.0 += 1;
            }
            c.visit_children_with(self);
        }
    }
    let mut seen = None;
    let mut tree = |tree: Tree| {
        let mut calls = Calls(0);
        tree.module.visit_with(&mut calls);
        seen = Some((tree.types.clone(), calls.0));
    };
    let out = chisel_core::bundle(input(files, minify), Hooks { tree: Some(&mut tree), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let (types, calls) = seen.unwrap();
    (out, types, calls)
}

fn count(t: &Types, n: NumType) -> usize {
    t.bindings.values().chain(t.results.values()).filter(|x| **x == n).count()
}

/// The SDK's global types by their names, a module's alias of one (and a chain of them), never a
/// type a module declares under the name; a variable, a parameter, a result.
#[test]
fn the_declared_types_are_the_sdks() {
    let main = "type Meters = f64;\ntype Far = Meters;\nfunction walk(d: Meters, n: i32): Far { return d * n; }\nlet a: f64 = walk(1.5, 2);\nconst b: Far = a;\nlet c: number = 1;\nconsole.log(a, b, c, (k: i32): f64 => k);\n";
    let (_, types, _) = bundle(&[("/main.ts", main)], false);
    assert_eq!((count(&types, NumType::F64), count(&types, NumType::I32)), (5, 2), "{types:?}");
    let shadowed = "type f64 = string;\nfunction f(s: f64): f64 { return s; }\nlet x: i32 = 1;\nconsole.log(f('a'), x);\n";
    let (_, types, _) = bundle(&[("/main.ts", shadowed)], false);
    assert_eq!((count(&types, NumType::F64), count(&types, NumType::I32)), (0, 1), "{types:?}");
    // A name the vocabulary does not give is no type.
    let mut i = input(&[("/main.ts", "let x: f64 = 1;\nconsole.log(x);\n")], false);
    let mut v = common::sdk_vocab().unwrap();
    v["types"]["f64"] = serde_json::json!("double");
    i.vocab = Some(v);
    let mut seen = None;
    chisel_core::bundle(i, Hooks { tree: Some(&mut |tree: Tree| seen = Some(tree.types.bindings.len())), ..Default::default() });
    assert_eq!(seen, Some(0));
}

/// The gates are the inject entries' functions; the text is the minifier's own (a gate inlined),
/// the same text as the program's without its types; the back end's tree keeps the gates and the
/// typed functions as calls.
#[test]
fn the_text_is_the_minifiers_and_the_tree_keeps_the_typed_calls() {
    let main = "function half(x: f64): f64 { return x / 2; }\nconst n: i32 = i32(Date.now());\nconst h: f64 = half(f64(n));\nconsole.log(h);\n";
    let (out, types, calls) = bundle(&[("/main.ts", main)], true);
    assert_eq!(types.gates.len(), 2);
    // `half`, `i32`, `f64` (and `Date.now`, `console.log`: members).
    assert_eq!(calls, 3, "{}", out.code);
    assert!(!out.code.contains("function"), "the minifier inlines them in the text: {}", out.code);
    let untyped = main.replace(": f64", ": number").replace(": i32", ": number");
    let (plain, types, _) = bundle(&[("/main.ts", &untyped)], true);
    assert!(!types.declared());
    assert_eq!(out.code, plain.code);
    // Without a minifier, one tree.
    let (out, _, calls) = bundle(&[("/main.ts", main)], false);
    assert!(out.code.contains("function half") && calls >= 3, "{}", out.code);
}

/// The check gets the modules that declare types and those that import a typed function, with
/// the import's signature; its errors fail the build; a program without types is not checked.
#[test]
fn the_check_gets_the_typed_modules() {
    let sum = "export function sum(n: i32, w: number): f64 { return n * w; }\nexport function plain(x: number) { return x; }\n";
    let main = "import { sum, plain } from \"./sum\";\nconsole.log(sum(2, 3), plain(1));\n";
    let other = "export const k = 1;\n";
    let seen = std::cell::RefCell::new(Vec::new());
    let check = |c: &chisel_core::types::Checks| {
        for m in &c.modules {
            let mut imports: Vec<String> = m.imports.iter().map(|(k, s)| format!("{k}:{:?}->{:?}", s.params, s.result)).collect();
            imports.sort();
            seen.borrow_mut().push(format!("{} [{}]", m.path, imports.join(", ")));
        }
        chisel_core::types::Report { errors: vec!["/sum.ts:1:1: an error".to_string()], implied: Vec::new() }
    };
    let out = chisel_core::bundle(input(&[("/main.ts", main), ("/sum.ts", sum), ("/other.ts", other)], true), Hooks { check: Some(&check), ..Default::default() });
    assert_eq!(out.error.as_deref(), Some("/sum.ts:1:1: an error"));
    let mut seen = seen.into_inner();
    seen.sort();
    assert_eq!(seen, ["/main.ts [sum:[Some(I32), None]->Some(F64)]", "/sum.ts []"]);
    // No declared type: no check.
    let out = chisel_core::bundle(input(&[("/main.ts", "console.log(1);\n")], true), Hooks { check: Some(&|_: &chisel_core::types::Checks| chisel_core::types::Report { errors: vec!["no".to_string()], implied: Vec::new() }), ..Default::default() });
    assert!(out.error.is_none());
}
