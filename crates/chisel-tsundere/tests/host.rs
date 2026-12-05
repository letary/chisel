//! A bundle's host imports in the bytecode file (chisel's README, "Host imports"; the engine's
//! docs/host-imports.md): the tree keeps their declarations, the request's table says what each
//! one is, and the file carries the engine's import table, which a host links at load. The table
//! lists what the bundle keeps, each import optional unless every host the build targets has it,
//! with its signature where the request gives one; a presence test the level decides is gone, any
//! other stays; the file runs against a context's bridges, and a host that does not fit hears
//! every problem from the engine's link, nothing run.

use std::cell::RefCell;
use std::rc::Rc;

use chisel_core::host::Host;
use chisel_core::{Hooks, Input, Tree};
use tsundere_vm::{Context, Engine, Error, Imports, Program, Value};

/// The request's table: a bridge `gl` whose hosts all have level 2, of typed members (`scale` and
/// `later` typed calls' signatures, `label` one of a string's), untyped ones (`count`, `maybe`, and
/// `half`, whose table gives no result), one above the minimum (`later`), one a host may lack
/// whatever its level (`maybe`), one the program does not import, a data property; a bridge
/// `audio` of no minimum (a host may lack it, so its members are optional); a bridge `nav` the
/// program does not import.
fn table(compat: bool) -> Host {
    serde_json::from_value(serde_json::json!({ "compat": compat, "bridges": {
        "gl": { "global": "_creator", "min": 2, "members": {
            "scale": { "params": ["f64", "f32"], "result": "f64" },
            "label": { "params": ["u32"], "result": "string" },
            "count": {},
            "half": { "params": ["u32"] },
            "later": { "since": 3, "params": ["u32"], "result": "u32" },
            "maybe": { "optional": true },
            "unused": { "params": [], "result": "void" },
            "backend": { "property": true }
        } },
        "audio": { "global": "_creatorAudio", "members": { "play": { "params": ["string"], "result": "void" } } },
        "nav": { "global": "_creatorNav", "min": 1, "members": { "load": {} } }
    } }))
    .unwrap()
}

/// The program, by imports. The strings of the branches tell which stay in the file.
const IMPORTS: &str = "import { scale, label, count, half, later, maybe } from \"host:gl\";
import { play } from \"host:audio\";
const out: string[] = [];
out.push(String(scale(2, 1.1)));
out.push(label(7));
out.push(String(count(1, 2, 3)));
out.push(String(half(9)));
if (later) out.push(String(later(5))); else out.push(\"no later here\");
if (maybe) out.push(\"maybe here\"); else out.push(\"no maybe here\");
if (count) out.push(\"count here\"); else out.push(\"a host without count\");
play(\"ping\");
(globalThis as any).r = out.join(\" \");
";

/// The same program in the compatibility mode: the members read on the bridges' globals.
const COMPAT: &str = "const out: string[] = [];
out.push(String(_creator.scale(2, 1.1)));
out.push(_creator.label(7));
out.push(String(_creator.count(1, 2, 3)));
out.push(String(_creator.half(9)));
if (_creator.later) out.push(String(_creator.later(5))); else out.push(\"no later here\");
if (_creator.maybe) out.push(\"maybe here\"); else out.push(\"no maybe here\");
if (_creator.count) out.push(\"count here\"); else out.push(\"a host without count\");
_creatorAudio.play(\"ping\");
(globalThis as any).r = out.join(\" \");
";

/// The bundle of `main` with the table (minified, checked, as chisel's binary makes it): its text
/// and its file.
fn bundle(main: &str, host: Host) -> (String, Vec<u8>) {
    let files = [("/main.ts".to_string(), main.to_string())].into_iter().collect();
    let input = Input { files, entry: "/main.ts".into(), minify: true, host: Some(host), ..Default::default() };
    let mut file = None;
    let out = chisel_core::bundle(input, Hooks { check: Some(&chisel_tsundere::check), tree: Some(&mut |tree: Tree| file = Some(chisel_tsundere::bytecode(tree))), ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    (out.code, file.expect("the back end saw the tree").expect("the file"))
}

fn has(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

/// Each import as `(bridge, name, optional, typed)`.
fn listed(t: &Imports) -> Vec<(String, String, bool, bool)> {
    let mut v: Vec<_> = t.functions.iter().map(|f| (t.bridges[f.bridge as usize].name.clone(), f.name.clone(), f.optional, f.sig.is_some())).collect();
    v.sort();
    v
}

fn s(b: &str, n: &str, optional: bool, typed: bool) -> (String, String, bool, bool) {
    (b.to_string(), n.to_string(), optional, typed)
}

#[test]
fn the_file_lists_what_the_bundle_imports() {
    let (code, file) = bundle(IMPORTS, table(false));
    let t = tsundere_vm::file::imports(&file).unwrap();
    let mut bridges: Vec<(&str, u32)> = t.bridges.iter().map(|b| (b.name.as_str(), b.level)).collect();
    bridges.sort();
    // The bridges the program imports from, each at its minimum; not `nav`.
    assert_eq!(bridges, [("audio", 0), ("gl", 2)]);
    assert_eq!(
        listed(&t),
        [
            // `audio` has no minimum: a host may lack the bridge, so its members are optional.
            s("audio", "play", true, true),
            s("gl", "count", false, false),
            // Parameters and no result: no signature.
            s("gl", "half", false, false),
            s("gl", "label", false, true),
            // Above the minimum.
            s("gl", "later", true, true),
            s("gl", "maybe", true, false),
            s("gl", "scale", false, true),
        ]
    );
    let scale = t.functions.iter().find(|f| f.name == "scale").unwrap().sig.as_ref().unwrap();
    use tsundere_vm::TypeKind as K;
    assert_eq!((scale.params.iter().map(|p| p.kind).collect::<Vec<_>>(), scale.result.kind), (vec![K::F64, K::F32], K::F64));
    // The test of `count` (present at level 2) is gone with the branch it ruled out; the tests of
    // `later` and `maybe` stay, both branches with them, in the text as in the file.
    for text in ["no later here", "maybe here", "no maybe here", "count here"] {
        assert!(has(&file, text) && code.contains(text), "{text}");
    }
    assert!(!has(&file, "a host without count") && !code.contains("a host without count"));
    // The file reads no bridge's global: its imports are linked; the text reads them from there.
    assert!(!has(&file, "_creator"));
    assert!(code.contains("_creator") && code.contains("_creatorAudio"), "{code}");
}

#[test]
fn the_compatibility_mode_makes_the_same_table() {
    let (_, imported) = bundle(IMPORTS, table(false));
    let (code, compat) = bundle(COMPAT, table(true));
    assert_eq!(tsundere_vm::file::imports(&compat).unwrap(), tsundere_vm::file::imports(&imported).unwrap());
    assert!(!has(&compat, "_creator"));
    assert!(!has(&compat, "a host without count") && has(&compat, "no later here"), "{code}");
}

/// A member the table does not name, in the compatibility mode (one a plugin registers on the
/// bridge's global at run time): none of the file's import table, a read of the global the host
/// installs, as in the text; the bridge's other members are linked as ever.
#[test]
fn an_unknown_member_is_read_on_the_global() {
    let main = COMPAT.replace("(globalThis as any).r = ", "out.push(_creator.extra ? String(_creator.extra(4)) : \"no extra\");\n(globalThis as any).r = ");
    let (code, file) = bundle(&main, table(true));
    let (_, plain) = bundle(COMPAT, table(true));
    assert_eq!(tsundere_vm::file::imports(&file).unwrap(), tsundere_vm::file::imports(&plain).unwrap());
    assert!(has(&file, "_creator") && has(&file, "extra") && code.contains("_creator.extra"), "{code}");
    Engine::shared(|engine| {
        let program = load(&file);
        let want = format!("{} node7 3 4.5 no later here no maybe here count here", 2.0 * 1.1f32 as f64);
        // A host whose global has no `extra`: its test is false.
        let ctx = engine.context();
        host(&ctx, 2, Rc::default());
        ctx.global().set(&ctx, "_creator", ctx.object()).unwrap();
        assert_eq!(run(&ctx, &program), Ok(format!("{want} no extra")));
        // One where a plugin has registered it there.
        let ctx = engine.context();
        host(&ctx, 2, Rc::default());
        let global = ctx.object();
        global.set(&ctx, "extra", ctx.function("extra", |x: f64| x * 10.0)).unwrap();
        ctx.global().set(&ctx, "_creator", global).unwrap();
        assert_eq!(run(&ctx, &program), Ok(format!("{want} 40")));
    })
    .unwrap();
}

/// The constant arguments of the members the table marks `args` are the bundle's: a build that
/// makes the file reports what one that does not reports.
#[test]
fn a_marked_member_s_arguments_are_the_same_with_the_file() {
    let mut t = table(true);
    t.bridges.get_mut("gl").unwrap().members.get_mut("label").unwrap().args = true;
    t.bridges.get_mut("audio").unwrap().members.get_mut("play").unwrap().args = true;
    let input = || Input { files: [("/main.ts".to_string(), COMPAT.to_string())].into_iter().collect(), entry: "/main.ts".into(), minify: true, host: Some(t.clone()), ..Default::default() };
    let plain = chisel_core::bundle(input(), Hooks::default());
    let mut file = None;
    let made = chisel_core::bundle(input(), Hooks { check: Some(&chisel_tsundere::check), tree: Some(&mut |tree: Tree| file = Some(chisel_tsundere::bytecode(tree))), ..Default::default() });
    assert!(file.expect("the back end saw the tree").is_ok());
    assert_eq!(made.host, plain.host);
    assert_eq!(serde_json::to_value(&made.host["gl"].args["label"]).unwrap(), serde_json::json!({ "calls": [[7]] }));
    assert_eq!(serde_json::to_value(&made.host["audio"].args["play"]).unwrap(), serde_json::json!({ "calls": [["ping"]] }));
}

/// The bridges of a host at `level`, with `later` from level 3; `play`'s arguments go to `played`.
fn host<'e>(ctx: &Context<'e>, level: u32, played: Rc<RefCell<Vec<String>>>) {
    without_label(ctx, level, played);
    ctx.bridge("gl").function("label", |id: u32| format!("node{id}"));
}

/// [`host`] without `label`, a function the program requires.
fn without_label<'e>(ctx: &Context<'e>, level: u32, played: Rc<RefCell<Vec<String>>>) {
    let gl = ctx.bridge("gl").level(level);
    gl.function("scale", |x: f64, k: f32| x * k as f64);
    // An untyped function: what the program declares nothing of links to any.
    gl.function_untyped("count", 0, |_, _, args| Ok(Value::from(args.len() as f64)));
    gl.function("half", |x: f64| x / 2.0);
    if level >= 3 {
        gl.function("later", |x: u32| x * 10);
    }
    ctx.bridge("audio").function("play", move |what: String| played.borrow_mut().push(what));
}

/// What the program leaves in `r`, or the error it does not run with.
fn run(ctx: &Context, program: &Program) -> Result<String, String> {
    match ctx.run(program) {
        Ok(_) => Ok(ctx.global().get(ctx, "r").unwrap().to_string(ctx).unwrap()),
        Err(e) => Err(e.message().to_string()),
    }
}

#[test]
fn the_file_runs_against_a_context_s_bridges() {
    let (_, imported) = bundle(IMPORTS, table(false));
    let (_, compat) = bundle(COMPAT, table(true));
    Engine::shared(|engine| {
        for file in [&imported, &compat] {
            // Read in the turn (`load`).
            let program = &load(file);
            // A host at the minimum: `later` and `maybe` absent, their tests false. `scale` takes an
            // `f32`, so 1.1 reaches it as one.
            let ctx = engine.context();
            let played = Rc::new(RefCell::new(Vec::new()));
            host(&ctx, 2, played.clone());
            assert!(ctx.link(program).is_ok());
            let want = format!("{} node7 3 4.5 no later here no maybe here count here", 2.0 * 1.1f32 as f64);
            assert_eq!(run(&ctx, program), Ok(want));
            assert_eq!(*played.borrow(), ["ping"]);
            // A host of level 3 has `later`.
            let ctx = engine.context();
            host(&ctx, 3, Rc::default());
            assert!(run(&ctx, program).unwrap().contains(" 50 no maybe here"));
        }
    })
    .unwrap();
}

/// The program of a file.
fn load(file: &[u8]) -> Program {
    Program::from_bytes(file).unwrap()
}

#[test]
fn a_host_that_does_not_fit_hears_every_problem_and_nothing_runs() {
    let (_, file) = bundle(IMPORTS, table(false));
    Engine::shared(|engine| {
        let program = load(&file);
        // Level 1 where the program needs 2, no `label`, `scale` of two `f64`s where it declares
        // an `f32`; `audio` absent, which a bridge of no minimum may be.
        let ctx = engine.context();
        let gl = ctx.bridge("gl").level(1);
        gl.function("scale", |x: f64, k: f64| x * k);
        gl.function_untyped("count", 0, |_, _, _| Ok(Value::from(0.0)));
        gl.function("half", |x: f64| x / 2.0);
        let want = "the program does not link to its host:\n  gl: level 2 needed, the host has 1\n  gl.label: the host has no such function\n  \
                    gl.scale: declared (f64, f32) -> f64, the host has (f64, f64) -> f64";
        match ctx.link(&program) {
            Err(Error::Link(m)) => assert_eq!(m.to_string(), want),
            other => panic!("{other:?}"),
        }
        assert_eq!(run(&ctx, &program), Err(want.to_string()));
        assert!(ctx.global().get(&ctx, "r").unwrap().is_undefined(), "nothing ran");
        // Each alone.
        for (case, line) in [
            (0, "gl: level 2 needed, the host has 1"),
            (1, "gl.label: the host has no such function"),
            (2, "gl.scale: declared (f64, f32) -> f64, the host has (f64, f64) -> f64"),
        ] {
            let ctx = engine.context();
            match case {
                0 => host(&ctx, 1, Rc::default()),
                1 => without_label(&ctx, 2, Rc::default()),
                _ => {
                    host(&ctx, 2, Rc::default());
                    let _ = ctx.bridge("gl").function("scale", |x: f64, k: f64| x * k);
                }
            }
            match ctx.link(&program) {
                Err(Error::Link(m)) => assert_eq!(m.to_string(), format!("the program does not link to its host:\n  {line}")),
                other => panic!("{line}: {other:?}"),
            }
            assert!(run(&ctx, &program).unwrap_err().ends_with(line));
            assert!(ctx.global().get(&ctx, "r").unwrap().is_undefined(), "nothing ran");
        }
        // An untyped function where a signature is declared links: it is called the ordinary way.
        let ctx = engine.context();
        host(&ctx, 2, Rc::default());
        let _ = ctx.bridge("gl").function_untyped("scale", 2, |_, _, _| Ok(Value::from(0.0)));
        assert!(ctx.link(&program).is_ok());
    })
    .unwrap();
}

/// The SDK's side of the declared number types (`f64` and its gate), injected.
const TYPED_SDK: &str = "export type f64 = number;\nexport type i32 = number;\nexport function f64(x: number): number { return +x; }\nexport function i32(x: number): number { return x | 0; }\n";

/// The check of the modules as written takes the table: a typed host function's result is typed
/// there as in the file, and a function the table gives no signature is a dynamic value.
#[test]
fn the_check_takes_the_table() {
    let main = "import { scale, count } from \"host:gl\";\nconst k: f64 = scale(2, 1.1);\nlet n: f64 = 0;\nif (count) n = f64(count(1));\n(globalThis as any).r = k + n;\n";
    let check = |main: &str, host: Host| {
        let files = [("/main.ts", main), ("/sdk/inject.ts", "export { f64, i32 } from \"./typed\";\n"), ("/sdk/typed.ts", TYPED_SDK)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let input = Input { files, entry: "/main.ts".into(), inject: vec!["/sdk/inject.ts".into()], minify: true, host: Some(host), ..Default::default() };
        chisel_core::bundle(input, Hooks { check: Some(&chisel_tsundere::check), ..Default::default() }).error
    };
    assert_eq!(check(main, table(false)), None);
    // `count` declares nothing: its result is dynamic, which the check refuses for an `f64`.
    let e = check(&main.replace("f64(count(1))", "count(1)"), table(false)).expect("the check fails the build");
    assert!(e.starts_with("/main.ts:4:") && e.lines().count() == 1, "{e}");
    // And so is `scale`'s, in a table that gives it no signature.
    let mut untyped = table(false);
    let scale = untyped.bridges.get_mut("gl").unwrap().members.get_mut("scale").unwrap();
    (scale.params, scale.result) = (None, None);
    let e = check(main, untyped).expect("the check fails the build");
    assert!(e.starts_with("/main.ts:2:") && e.lines().count() == 1, "{e}");
}
