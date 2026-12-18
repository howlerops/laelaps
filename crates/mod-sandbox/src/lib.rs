//! UX-005: the sandbox a UI mod runs in (docs/ux/standard.md §11.4).
//!
//! A mod is an ES module (`mods/<slot>/<name>.js`) whose default export is a function: it takes
//! a plain-data snapshot (JSON) and returns plain data (JSON). Each mod gets a QuickJS runtime of
//! its own, separate from the app's, with:
//!
//! - **no host bindings**: only the language's own built-ins (`Object`, `Array`, `Math`, `JSON`,
//!   `Date`, `Map`, `RegExp`, …). No `fetch`, `require`, `process`, `console`, timers, `import`
//!   of anything (there is no module loader), file, network or process access, and none of the
//!   app's globals: the app's runtime and this one share nothing but the JSON strings passed in
//!   and out;
//! - **a memory limit** for the whole runtime (16 MiB by default) and a stack limit;
//! - **a time limit** for loading and for each call (50 ms by default), enforced by QuickJS's
//!   interrupt handler, which raises an error the mod cannot catch;
//! - **a size limit** on what a call returns (16 KiB of JSON).
//!
//! The input is parsed afresh in the mod's runtime for every call, so a mod cannot change the
//! app's data, only its own copy.

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rquickjs::{
    Context, Ctx, Error as JsError, Function, Module, Persistent, Runtime, Value,
    context::intrinsic,
};

/// What a mod may use. The defaults are the app's.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Bytes the mod's runtime may allocate in all.
    pub memory: usize,
    /// Bytes of stack the mod may use.
    pub stack: usize,
    /// How long loading the mod, or one call, may run.
    pub time: Duration,
    /// Bytes of JSON one call may return.
    pub output: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            memory: 16 * 1024 * 1024,
            stack: 256 * 1024,
            time: Duration::from_millis(50),
            output: 16 * 1024,
        }
    }
}

/// Why a mod could not load or a call failed. The app disables the mod and names it in a toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModError {
    /// The source did not compile (a syntax error, or an `import`).
    Load(String),
    /// The module has no default export that is a function.
    NoFunction,
    /// The mod threw.
    Threw(String),
    /// The mod ran past the time limit.
    Timeout,
    /// The mod ran past the memory (or stack) limit.
    OutOfMemory,
    /// The input was not JSON (the app's mistake, not the mod's).
    BadInput(String),
    /// What the mod returned is not JSON data, or is too large.
    BadOutput(String),
}

impl fmt::Display for ModError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModError::Load(why) => write!(f, "did not load: {why}"),
            ModError::NoFunction => f.write_str("has no default export that is a function"),
            ModError::Threw(why) => write!(f, "threw: {why}"),
            ModError::Timeout => f.write_str("took too long"),
            ModError::OutOfMemory => f.write_str("used too much memory"),
            ModError::BadInput(why) => write!(f, "was given bad input: {why}"),
            ModError::BadOutput(why) => write!(f, "returned something that is not data: {why}"),
        }
    }
}

impl std::error::Error for ModError {}

/// The deadline the interrupt handler checks, as nanoseconds since `epoch` (0: none).
struct Clock {
    epoch: Instant,
    deadline: AtomicU64,
    fired: AtomicBool,
}

impl Clock {
    fn arm(&self, time: Duration) {
        self.fired.store(false, Ordering::SeqCst);
        let at = self.epoch.elapsed() + time;
        self.deadline
            .store(at.as_nanos().max(1) as u64, Ordering::SeqCst);
    }

    fn disarm(&self) -> bool {
        self.deadline.store(0, Ordering::SeqCst);
        self.fired.swap(false, Ordering::SeqCst)
    }

    fn expired(&self) -> bool {
        let deadline = self.deadline.load(Ordering::SeqCst);
        if deadline != 0 && self.epoch.elapsed().as_nanos() as u64 >= deadline {
            self.fired.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }
}

/// One loaded mod: its own runtime and context, and its default export.
pub struct Sandbox {
    // Field order is drop order: the function before the context before the runtime.
    render: Persistent<Function<'static>>,
    context: Context,
    runtime: Runtime,
    clock: Arc<Clock>,
    limits: Limits,
}

impl Sandbox {
    /// Compiles and runs `source` as an ES module named `name`, under `limits`.
    pub fn load(name: &str, source: &str, limits: Limits) -> Result<Sandbox, ModError> {
        let runtime = Runtime::new().map_err(|e| ModError::Load(e.to_string()))?;
        runtime.set_memory_limit(limits.memory);
        runtime.set_max_stack_size(limits.stack);
        let clock = Arc::new(Clock {
            epoch: Instant::now(),
            deadline: AtomicU64::new(0),
            fired: AtomicBool::new(false),
        });
        let watch = clock.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || watch.expired())));

        // The language's own built-ins only. Eval is there because QuickJS compiles a module
        // through it; inside this runtime it reaches nothing more than the mod itself can.
        let context = Context::custom::<(
            intrinsic::Eval,
            intrinsic::Date,
            intrinsic::RegExpCompiler,
            intrinsic::RegExp,
            intrinsic::Json,
            intrinsic::MapSet,
            intrinsic::Promise,
        )>(&runtime)
        .map_err(|e| ModError::Load(e.to_string()))?;

        clock.arm(limits.time);
        let render = context.with(|ctx| -> Result<Persistent<Function<'static>>, ModError> {
            // The Promise built-ins bring `queueMicrotask`; the mod is given no scheduling.
            ctx.globals()
                .remove("queueMicrotask")
                .map_err(|e| ModError::Load(e.to_string()))?;
            let module = Module::declare(ctx.clone(), name, source)
                .map_err(|e| failure(&ctx, e, false, ModError::Load))?;
            let (module, promise) = module.eval().map_err(|e| {
                failure(&ctx, e, clock.fired.load(Ordering::SeqCst), ModError::Threw)
            })?;
            // A module with top-level `await` settles through jobs; run them within the time.
            while ctx.execute_pending_job() {}
            promise.finish::<Value>().map_err(|e| {
                failure(&ctx, e, clock.fired.load(Ordering::SeqCst), ModError::Threw)
            })?;
            let render: Value = module
                .get("default")
                .map_err(|e| failure(&ctx, e, false, ModError::Load))?;
            let render = render.into_function().ok_or(ModError::NoFunction)?;
            Ok(Persistent::save(&ctx, render))
        });
        let timed_out = clock.disarm();
        let render = match render {
            Err(_) if timed_out => return Err(ModError::Timeout),
            other => other?,
        };
        Ok(Sandbox {
            render,
            context,
            runtime,
            clock,
            limits,
        })
    }

    /// Calls the mod's default export with `input` (JSON) and returns its result as JSON
    /// (`null` for `undefined`).
    pub fn call(&self, input: &str) -> Result<String, ModError> {
        self.clock.arm(self.limits.time);
        let result = self.context.with(|ctx| -> Result<String, ModError> {
            let render = self
                .render
                .clone()
                .restore(&ctx)
                .map_err(|e| ModError::Threw(e.to_string()))?;
            let input = ctx
                .json_parse(input)
                .map_err(|e| ModError::BadInput(describe(&ctx, e)))?;
            let output: Value = render
                .call((input,))
                .map_err(|e| failure(&ctx, e, false, ModError::Threw))?;
            if output.is_function() || output.is_symbol() {
                return Err(ModError::BadOutput("a function".into()));
            }
            let json = ctx
                .json_stringify(output)
                .map_err(|e| failure(&ctx, e, false, ModError::BadOutput))?;
            let json = match json {
                Some(json) => json
                    .to_string()
                    .map_err(|e| ModError::BadOutput(e.to_string()))?,
                None => "null".to_owned(),
            };
            if json.len() > self.limits.output {
                return Err(ModError::BadOutput(format!(
                    "{} bytes, more than {}",
                    json.len(),
                    self.limits.output
                )));
            }
            Ok(json)
        });
        let timed_out = self.clock.disarm();
        match result {
            Err(_) if timed_out => Err(ModError::Timeout),
            other => other,
        }
    }

    /// Bytes the mod's runtime has allocated now.
    pub fn memory_used(&self) -> i64 {
        self.runtime.memory_usage().memory_used_size
    }
}

/// Turns a QuickJS error into a `ModError`, reading the pending exception.
fn failure(
    ctx: &Ctx<'_>,
    error: JsError,
    timed_out: bool,
    wrap: fn(String) -> ModError,
) -> ModError {
    if timed_out {
        return ModError::Timeout;
    }
    if matches!(error, JsError::Allocation) {
        return ModError::OutOfMemory;
    }
    let message = describe(ctx, error);
    if message.contains("out of memory")
        || message.contains("stack overflow")
        || message.contains("call stack size")
    {
        return ModError::OutOfMemory;
    }
    if message.contains("interrupted") {
        return ModError::Timeout;
    }
    wrap(message)
}

/// The message of a QuickJS error: the thrown value's, when there is one.
fn describe(ctx: &Ctx<'_>, error: JsError) -> String {
    if !matches!(error, JsError::Exception) {
        return error.to_string();
    }
    let thrown = ctx.catch();
    if let Some(object) = thrown.as_object()
        && let Ok(message) = object.get::<_, String>("message")
    {
        return message;
    }
    if let Some(text) = thrown.as_string().and_then(|s| s.to_string().ok()) {
        return text;
    }
    ctx.json_stringify(thrown)
        .ok()
        .flatten()
        .and_then(|s| s.to_string().ok())
        .unwrap_or_else(|| "an exception".into())
}

#[cfg(test)]
mod tests;
