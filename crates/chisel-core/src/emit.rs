//! Codegen — AST back to JS. When `minify` is set we run the full SWC minifier (compress + mangle,
//! including top-level mangling — the whole bundle is one closed scope with no exports, so every
//! top-level name is private) and then print compactly. Without it, a readable pretty-print.
//!
//! A back end that compiles the tree gets the printed one, but for a bundle with declared number
//! types (`types.rs`): it then gets a second minification of the same module in which the calls of
//! the gates and of the functions with declared types stay calls (`types::protected`), so that
//! the types reach it; the text keeps the minifier's own choices (a gate inlined as `+x` costs a
//! JIT-less engine no call). Both are the one program: the same results, as the engine compiles
//! either.

use std::collections::HashSet;

use swc_core::common::comments::{Comment, CommentKind, Comments, SingleThreadedComments};
use swc_core::common::source_map::DefaultSourceMapGenConfig;
use swc_core::common::sync::Lrc;
use swc_core::common::{BytePos, LineCol, Mark, SourceMap, DUMMY_SP};
use swc_core::ecma::ast::{Module, Program};
use swc_core::ecma::codegen::text_writer::JsWriter;
use swc_core::ecma::codegen::{Config, Emitter};
use swc_core::ecma::minifier::optimize;
use swc_core::ecma::minifier::option::{CompressOptions, ExtraOptions, MangleOptions, MinifyOptions, TopLevelOptions};
use swc_core::ecma::transforms::base::fixer::{fixer, paren_remover};
use swc_core::ecma::transforms::base::resolver;
use swc_core::ecma::visit::VisitMutWith;

use crate::types::{self, Types};

/// Emit a `Module` to JS source. When `source_map` is set, also returns the source-map JSON (its
/// `sources` are the original module paths, mapped against the shared `SourceMap`). `tree` sees
/// the tree that is printed, after the minifier: what a back end compiles in place of the text;
/// with declared number types (`types`), minified keeping their functions' calls (see the module
/// comment). The host imports' declarations (`host.rs`) are the tree's as they are, and the text's
/// their JS lowering from the bridges' globals (`host`: bridge → global).
pub fn codegen(
    cm: &Lrc<SourceMap>,
    module: &Module,
    minify: bool,
    source_map: bool,
    types: &Types,
    host: Option<&std::collections::BTreeMap<String, String>>,
    tree: Option<&mut dyn FnMut(&Module)>,
) -> anyhow::Result<(String, Option<String>)> {
    // `fixer` inserts the parentheses the printer needs to stay correct — e.g. an IIFE at statement
    // position `(function(){…})()` (how TS namespaces/enums lower) would otherwise print as a
    // nameless function *declaration*. The minify path runs it inside `minify_module`; the readable
    // path needs it too.
    let printed = if minify { minify_module(cm, module.clone(), &Default::default()) } else { fix_module(module.clone()) };
    if let Some(tree) = tree {
        // After the text's minification, which nothing here may change.
        let kept = if minify { types::protected(module, types) } else { Default::default() };
        if kept.is_empty() {
            tree(&printed);
        } else {
            tree(&minify_module(cm, module.clone(), &kept));
        }
    }
    let mut module = printed;
    if let Some(globals) = host {
        crate::host::lower(&mut module, globals, minify);
    }

    let mut buf = Vec::new();
    let mut mappings: Vec<(BytePos, LineCol)> = Vec::new();
    {
        let map_arg = if source_map { Some(&mut mappings) } else { None };
        let writer = JsWriter::new(cm.clone(), "\n", &mut buf, map_arg);
        let mut emitter = Emitter {
            cfg: Config::default().with_minify(minify),
            cm: cm.clone(),
            comments: None,
            wr: writer,
        };
        emitter
            .emit_module(&module)
            .map_err(|e| anyhow::anyhow!("codegen error: {e}"))?;
    }
    let code = String::from_utf8(buf)?;

    let map = if source_map {
        let sm = cm.build_source_map(&mappings, None, DefaultSourceMapGenConfig);
        let mut out = Vec::new();
        sm.to_writer(&mut out).map_err(|e| anyhow::anyhow!("source map: {e}"))?;
        Some(String::from_utf8(out)?)
    } else {
        None
    };
    Ok((code, map))
}

/// Add required parentheses (without minifying) so the readable output is always valid JS.
fn fix_module(module: Module) -> Module {
    let mut program = Program::Module(module);
    program.visit_mut_with(&mut fixer(None));
    match program {
        Program::Module(m) => m,
        Program::Script(_) => unreachable!("a Module stays a Module"),
    }
}

/// Run the SWC minifier over the fully-linked bundle. The bundle is a single closed scope (all
/// imports/exports were linked away), so free identifiers are exactly the host globals
/// (`_creator*`, `console`, `Math`, `setLoop`, …) — the resolver marks those `unresolved`, and the
/// mangler leaves them alone while renaming every (now-private) top-level binding.
///
/// The calls that start at the places `kept` are the minifier's `/*#__NOINLINE__*/` calls
/// (`types::protected`): the comments go to the minifier only.
fn minify_module(cm: &Lrc<SourceMap>, module: Module, kept: &HashSet<BytePos>) -> Module {
    let unresolved_mark = Mark::new();
    let top_level_mark = Mark::new();

    let mut program = Program::Module(module);
    // A fresh resolver pass over the merged module so the minifier sees consistent scopes/marks.
    program.visit_mut_with(&mut resolver(unresolved_mark, top_level_mark, false));
    let comments = SingleThreadedComments::default();
    for pos in kept {
        comments.add_leading(*pos, Comment { kind: CommentKind::Block, span: DUMMY_SP, text: "#__NOINLINE__".into() });
    }
    // The compressor works on a tree WITHOUT `Expr::Paren` (swc's own pipeline removes them first; the
    // `fixer` below puts back the ones the output needs). Its passes tell a function by the node's kind,
    // and a parenthesised one — `const set = ((...args) => { … }) as any`, what a TS cast leaves — is
    // not seen as one: the sequence merger (`merge_sequential_expr`) then moves an assignment into the
    // arrow's body, to the variable's one textual use there. An inlined function's argument
    // (`host = () => this`) ended up assigned inside its first closure — `(e = () => this)().put(a)` —
    // and unset for every other closure of the body until that one ran: `set.append` threw "not a
    // function" (the SDK's `screen.widgets.append`, checks/uiflow).
    program.visit_mut_with(&mut paren_remover(None));

    let mut program = optimize(
        program,
        cm.clone(),
        if kept.is_empty() { None } else { Some(&comments as &dyn Comments) },
        None,
        &MinifyOptions {
            // The same closed scope lets the compressor work on the top level: a constant it has inlined
            // at every use (`export const KIND_FLOAT = 0`) loses its declaration too. swc has one switch
            // for it (`top_level()` = `functions || module`), so it covers functions as well as variables.
            // A class keeps its name (here, and the mangler's `keep_class_names`): its `name` is what
            // the program wrote, on every engine, which a stack and the scene editor read
            // (`Class.name`, `describeAspect().className`).
            compress: Some(CompressOptions { top_level: Some(TopLevelOptions { functions: true }), keep_classnames: true, ..Default::default() }),
            // `top_level: true` is safe and is the bulk of the win — nothing references these names
            // from outside the bundle.
            mangle: Some(MangleOptions { top_level: Some(true), keep_class_names: true, ..Default::default() }),
            ..Default::default()
        },
        &ExtraOptions { unresolved_mark, top_level_mark, mangle_name_cache: None },
    );

    program.visit_mut_with(&mut fixer(None));

    match program {
        Program::Module(m) => m,
        Program::Script(_) => unreachable!("a Module stays a Module"),
    }
}
