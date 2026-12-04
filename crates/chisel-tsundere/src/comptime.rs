//! The evaluator of `comptime` (`chisel_core::comptime`, `Hooks::comptime`): the program chisel
//! builds for a bundle's compile-time calls, run by the engine. chisel decides what is evaluated
//! and writes the values back; here the program is compiled once (from its tree, so a stack names
//! the modules' files and lines), and each expression is evaluated in a fresh context of one
//! engine: the program run in it, then `__chisel_comptime(i)`, whose value (lowered to data inside
//! the program: `[comptime.emit]` is called there) is read out with one walk
//! (`Value::walk`) into [`Data`].
//!
//! The limits are the request's (`chisel_core::comptime::Options`): the program counts its steps
//! and calls `__chisel_tick` every 4096 of them, defined here, which throws once the evaluation
//! has run past its wall time or taken more memory than it may. The memory is the engine's heap
//! (its pages) and, when the process counts its allocations ([`ALLOCATED`], which the `chisel`
//! binary's allocator keeps: `main.rs`), the rest of what it allocates; one allocation larger than
//! the machine has still ends the process, as the engine's own out-of-memory does. Once past a
//! limit every later step throws too, so code that catches the error is stopped at its next step
//! outside the `try`, and the evaluation fails whatever it returns.
//!
//! The engine is the process's one (one engine at a time): evaluations are serialized here, and a
//! process that holds an engine of its own while it bundles (a tool that runs what it builds) has
//! no evaluator: nothing is folded, as without the engine, and the build says so.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chisel_core::comptime::{Data, Failure, Sandbox, OWN_FILE, RUN, TICK};
use chisel_core::types::TypedArray;
use tsundere_vm::bundler as engine;
use tsundere_vm::{Engine, Exception, Program, TypedArrayKind, Value, Visit, WalkError};

/// The bytes the process's allocator holds, when it counts them (the `chisel` binary does,
/// `main.rs`); otherwise 0, and the memory limit counts the engine's heap alone.
pub static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

/// Evaluations one at a time: the engine is the process's.
static ONE: Mutex<()> = Mutex::new(());

/// Every expression of the program, each in a context of its own (`chisel_core::comptime::Evaluate`).
pub fn evaluate(sb: &Sandbox) -> Result<Vec<Result<Data, Failure>>, String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (bytes, _) = engine::bytecode_tree(sb.module, sb.cm, sb.names, &engine::TypeTable::default(), &engine::Options::default()).map_err(|e| format!("the engine cannot compile the program: {e}"))?;
    let program = Program::from_bytes(&bytes).map_err(|e| format!("the engine cannot load the program: {e}"))?;
    let engine = Engine::new().map_err(|e| format!("no engine for it in this process ({e})"))?;
    let mut out = Vec::with_capacity(sb.count);
    for i in 0..sb.count {
        out.push(one(&engine, &program, i, sb));
        engine.collect();
    }
    Ok(out)
}

/// The memory the process holds that an evaluation can take: the engine's heap and what the
/// allocator counts.
fn memory(engine: &Engine) -> usize {
    engine.heap_size() + ALLOCATED.load(Ordering::Relaxed)
}

/// Why an evaluation stops (set by the tick).
#[derive(Clone, Copy, PartialEq)]
enum Stop {
    No,
    Time,
    Memory,
}

fn one(engine: &Engine, program: &Program, i: usize, sb: &Sandbox) -> Result<Data, Failure> {
    let time = Duration::from_millis(sb.options.time_ms);
    let deadline = Instant::now() + time;
    let budget = (sb.options.memory_mb as usize).saturating_mul(1 << 20);
    let base = memory(engine);
    let stop = Rc::new(Cell::new(Stop::No));
    let ctx = engine.context();
    {
        let stop = stop.clone();
        // A native function owns its state: the engine, by address, lives as long as the context
        // the function belongs to (both are this call's, the context dropped first).
        let at = engine as *const Engine as usize;
        let tick = ctx.function_untyped(TICK, 1, move |ctx, _, args| {
            // SAFETY: `at` is the engine that runs this context, alive while it runs (above).
            let engine = unsafe { &*(at as *const Engine) };
            if stop.get() == Stop::No {
                if Instant::now() > deadline {
                    stop.set(Stop::Time);
                } else if memory(engine).saturating_sub(base) > budget {
                    stop.set(Stop::Memory);
                }
            }
            match stop.get() {
                Stop::No => Ok(Value::undefined()),
                why => {
                    // The next step throws again.
                    if let Some(counter) = args.first() {
                        counter.set(ctx, "n", 4095)?;
                    }
                    let what = if why == Stop::Time { "ran past its time limit" } else { "took more memory than its limit" };
                    ctx.throw(tsundere_vm::ErrorKind::Range, &format!("comptime: the evaluation {what}"))
                }
            }
        });
        if let Err(e) = ctx.global().set(&ctx, TICK, tick) {
            return Err(Failure { message: format!("the evaluator cannot start: {e}"), load: true });
        }
    }
    let limit = |stop: Stop| -> Option<Failure> {
        match stop {
            Stop::No => None,
            Stop::Time => Some(Failure { message: format!("the evaluation ran past its time limit ({} ms)", sb.options.time_ms), load: false }),
            Stop::Memory => Some(Failure { message: format!("the evaluation took more memory than its limit ({} MB)", sb.options.memory_mb), load: false }),
        }
    };
    if let Err(e) = ctx.run(program) {
        return Err(limit(stop.get()).unwrap_or_else(|| describe(&e, true)));
    }
    let value = ctx.global().get(&ctx, RUN).and_then(|f| f.call(&ctx, &Value::undefined(), &[(i as f64).into()]));
    if let Some(f) = limit(stop.get()) {
        return Err(f);
    }
    let value = value.map_err(|e| describe(&e, false))?;
    read(&ctx, &value)
}

/// What was thrown, as a build reports it: what it says, and where it was thrown in the modules.
fn describe(e: &Exception, load: bool) -> Failure {
    let text = e.to_string();

    let at = e.stack().and_then(|s| {
        s.lines().find_map(|l| {
            let l = l.trim();
            let place = l.rsplit_once(" (").map(|(_, p)| p.trim_end_matches(')')).or_else(|| l.strip_prefix("at "))?;
            (!place.starts_with(OWN_FILE) && !place.starts_with('#')).then(|| place.to_string())
        })
    });
    let message = if let Some(what) = text.strip_prefix("ComptimeRefused: ") {
        format!("the value cannot be written: {what}")
    } else if let Some(what) = text.strip_prefix("Error: comptime: ") {
        // The prelude's: what the build does not have, where the code reached it.
        format!("{what}{}", at.as_deref().map(|a| format!(" (reached at {a})")).unwrap_or_default())
    } else if let Some(name) = text.strip_prefix("ReferenceError: ").and_then(|m| m.strip_suffix(" is not defined")) {
        // A free global the build does not have: the host's (`_creator*`), most likely.
        let place = at.as_deref().map(|a| format!(" (at {a})")).unwrap_or_default();
        match at.as_deref().and_then(|a| a.rsplitn(3, ':').nth(2)).filter(|_| load) {
            Some(module) => format!("{module} reads `{name}` when it loads, a global a build does not have (there is no host at build){place}"),
            None => format!("it reads `{name}`, a global a build does not have (there is no host at build){place}"),
        }
    } else {
        match &at {
            Some(a) => format!("threw {text} (at {a})"),
            None => format!("threw {text}"),
        }
    };
    Failure { message, load }
}

fn typed(k: TypedArrayKind) -> TypedArray {
    match k {
        TypedArrayKind::Int8 => TypedArray::Int8,
        TypedArrayKind::Uint8 => TypedArray::Uint8,
        TypedArrayKind::Uint8Clamped => TypedArray::Uint8Clamped,
        TypedArrayKind::Int16 => TypedArray::Int16,
        TypedArrayKind::Uint16 => TypedArray::Uint16,
        TypedArrayKind::Int32 => TypedArray::Int32,
        TypedArrayKind::Uint32 => TypedArray::Uint32,
        TypedArrayKind::Float32 => TypedArray::Float32,
        TypedArrayKind::Float64 => TypedArray::Float64,
        #[allow(unreachable_patterns)]
        _ => TypedArray::Uint8,
    }
}

/// A container being read.
enum Open {
    Array(Vec<Data>),
    Object(Vec<(String, Data)>, Option<String>),
}

/// The lowered value as data, in one walk.
fn read<'e>(ctx: &tsundere_vm::Context<'e>, v: &Value<'e>) -> Result<Data, Failure> {
    // The value is the one element of an array of the walk's own.
    let mut stack: Vec<Open> = vec![Open::Array(Vec::with_capacity(1))];
    let put = |stack: &mut Vec<Open>, d: Data| -> Result<(), String> {
        match stack.last_mut() {
            Some(Open::Array(a)) => a.push(d),
            Some(Open::Object(o, key)) => o.push((key.take().ok_or("a member without its name")?, d)),
            None => return Err("a value after the end".into()),
        }
        Ok(())
    };
    let walked = v.walk(ctx, |x| -> Result<(), String> {
        match x {
            Visit::Undefined => put(&mut stack, Data::Undefined),
            Visit::Null => put(&mut stack, Data::Null),
            Visit::Bool(b) => put(&mut stack, Data::Bool(b)),
            Visit::Number(n) => put(&mut stack, Data::Number(n)),
            Visit::String(s) => put(&mut stack, Data::String(s.to_owned())),
            Visit::Bytes(k, b) => put(&mut stack, Data::Bytes(k.map(typed), b.to_vec())),
            Visit::Symbol => Err("a symbol".into()),
            Visit::BigInt(_) => Err("a bigint".into()),
            Visit::Function => Err("a function".into()),
            Visit::Array(n) => {
                stack.push(Open::Array(Vec::with_capacity(n as usize)));
                Ok(())
            }
            Visit::Object => {
                stack.push(Open::Object(Vec::new(), None));
                Ok(())
            }
            Visit::Key(k) => match stack.last_mut() {
                Some(Open::Object(_, key)) => {
                    *key = Some(k.to_owned());
                    Ok(())
                }
                _ => Err("a member outside an object".into()),
            },
            Visit::End => {
                let d = match stack.pop() {
                    Some(Open::Array(a)) => Data::Array(a),
                    Some(Open::Object(o, _)) => tagged(o)?,
                    None => return Err("an end of nothing".into()),
                };
                put(&mut stack, d)
            }
        }
    });
    match walked {
        Ok(()) => match stack.pop() {
            Some(Open::Array(mut a)) if a.len() == 1 && stack.is_empty() => Ok(a.remove(0)),
            _ => Err(Failure { message: "the value was not read whole".into(), load: false }),
        },
        Err(WalkError::Thrown { exception: e, .. }) => Err(describe(&e, false)),
        Err(WalkError::Stopped(what)) => Err(Failure { message: format!("the value cannot be written: {what}"), load: false }),
    }
}

/// A lowered object: the runtime's tag (`{ "\0chisel": c, value }`) is a struct instance (`c` its
/// class) or what `[comptime.emit]()` returned (`c` -1); any other is a plain object.
fn tagged(o: Vec<(String, Data)>) -> Result<Data, String> {
    if o.len() != 2 || o[0].0 != "\0chisel" {
        return Ok(Data::Object(o));
    }
    let mut it = o.into_iter();
    let (Some((_, Data::Number(c))), Some((_, value))) = (it.next(), it.next()) else { return Err("a tag the runtime did not write".into()) };
    if c < 0.0 {
        return Ok(Data::Emitted(Box::new(value)));
    }
    match value {
        Data::Object(fields) => Ok(Data::Instance(c as usize, fields)),
        _ => Err("an instance without its fields".into()),
    }
}
