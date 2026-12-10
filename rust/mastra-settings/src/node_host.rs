//! Native half of the Node built-in loader: the engine queries Node's `internalBinding('types')`
//! and `util` need and QuickJS only exposes through the C API. Exposed as the synthetic module
//! `scarlett-internal:node-host`, which plugin code cannot import (see `plugin_modules`).

use std::cell::RefCell;
use std::sync::LazyLock;
use std::time::Instant;

use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::{Ctx, Error, FromJs, Function, Result, Runtime, Value, promise::PromiseHookType};

use super::node_builtins;

pub const HOST_MODULE: &str = "scarlett-internal:node-host";

/// Promise states as `internalBinding('util').constants` numbers them.
const K_PENDING: i32 = 0;
const K_FULFILLED: i32 = 1;
const K_REJECTED: i32 = 2;

pub struct NodeHost;

impl ModuleDef for NodeHost {
    fn declare(declare: &Declarations<'_>) -> Result<()> {
        declare.declare("isProxy")?;
        declare.declare("isPromise")?;
        declare.declare("isNativeError")?;
        declare.declare("promiseDetails")?;
        declare.declare("builtinSource")?;
        declare.declare("setPromiseHooks")?;
        declare.declare("monotonicMs")?;
        declare.declare("drainMicrotasks")?;
        declare.declare("nodeDebugEnv")?;
        declare.declare("writeStderr")?;
        declare.declare("setPromiseRejectCallback")?;
        declare.declare("pid")?;
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> Result<()> {
        exports.export(
            "isProxy",
            Function::new(ctx.clone(), |value: Value<'js>| is_proxy(value))?,
        )?;
        exports.export(
            "isPromise",
            Function::new(ctx.clone(), |value: Value<'js>| is_promise(value))?,
        )?;
        exports.export(
            "isNativeError",
            Function::new(ctx.clone(), |value: Value<'js>| is_native_error(value))?,
        )?;
        exports.export(
            "promiseDetails",
            Function::new(ctx.clone(), |c: Ctx<'js>, value: Value<'js>| {
                promise_details(c, value)
            })?,
        )?;
        exports.export(
            "builtinSource",
            Function::new(ctx.clone(), |c: Ctx<'js>, id: String| builtin_source(c, id))?,
        )?;
        exports.export(
            "setPromiseHooks",
            Function::new(
                ctx.clone(),
                |c: Ctx<'js>,
                 init: Value<'js>,
                 before: Value<'js>,
                 after: Value<'js>,
                 settled: Value<'js>| {
                    set_promise_hooks(c, init, before, after, settled)
                },
            )?,
        )?;
        exports.export(
            "setPromiseRejectCallback",
            Function::new(ctx.clone(), |c: Ctx<'js>, callback: Value<'js>| {
                set_rejection_callback(c, callback)
            })?,
        )?;
        exports.export("monotonicMs", Function::new(ctx.clone(), monotonic_ms)?)?;
        exports.export(
            "drainMicrotasks",
            Function::new(ctx.clone(), |c: Ctx<'js>| drain_microtasks(&c))?,
        )?;
        // The app's `NODE_DEBUG`, which Node reads once at startup (`initializeDebugEnv`).
        exports.export(
            "nodeDebugEnv",
            Function::new(ctx.clone(), || std::env::var("NODE_DEBUG").ok())?,
        )?;
        exports.export(
            "writeStderr",
            Function::new(ctx.clone(), |text: String| write_stderr(&text))?,
        )?;
        exports.export("pid", Function::new(ctx.clone(), || std::process::id())?)?;
        Ok(())
    }
}

fn is_proxy(value: Value<'_>) -> bool {
    value.is_proxy()
}

fn is_promise(value: Value<'_>) -> bool {
    value.is_promise()
}

fn is_native_error(value: Value<'_>) -> bool {
    value.is_error()
}

/// `[state, result]` for a promise, `undefined` for anything else. A pending promise has an
/// `undefined` result; a rejected one carries its reason.
fn promise_details<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    let Some(promise) = value.as_promise() else {
        return Ok(Value::new_undefined(ctx));
    };
    let (state, result) = match promise.state() {
        rquickjs::promise::PromiseState::Pending => (K_PENDING, Value::new_undefined(ctx.clone())),
        rquickjs::promise::PromiseState::Resolved => {
            let result = promise
                .result::<Value>()
                .transpose()?
                .unwrap_or(Value::new_undefined(ctx.clone()));
            (K_FULFILLED, result)
        }
        rquickjs::promise::PromiseState::Rejected => {
            // `result` throws the reason as the pending exception; `catch` takes it back out.
            let _ = promise.result::<Value>();
            (K_REJECTED, ctx.catch())
        }
    };
    let pair = rquickjs::Array::new(ctx.clone())?;
    pair.set(0, state)?;
    pair.set(1, result)?;
    Ok(pair.into_value())
}

/// Source of a vendored Node module, or `undefined` when none is vendored.
fn builtin_source<'js>(ctx: Ctx<'js>, id: String) -> Result<Value<'js>> {
    match node_builtins::source(&id) {
        Some(source) => rquickjs::String::from_str(ctx, source).map(Value::from),
        None => Ok(Value::new_undefined(ctx)),
    }
}

/// Hook functions installed through `setPromiseHooks`, indexed `init, before, after, resolve`.
/// Plain rquickjs userdata: `Opaque::clear` drops it before the runtime is freed.
type HookSlots<'js> = RefCell<Vec<Option<Function<'js>>>>;

/// The callback installed through `setPromiseRejectCallback`, called with Node's `(type, promise, reason)`.
type RejectionSlot<'js> = RefCell<Option<Function<'js>>>;

/// Installs the dispatchers that forward engine promise events and rejections to the stored functions. Call before
/// `Context::with`: the runtime setters take the runtime lock, which `with` already holds.
pub(crate) fn install_promise_dispatcher(runtime: &Runtime) {
    runtime.set_promise_hook(Some(Box::new(dispatch_promise_event)));
    runtime.set_host_promise_rejection_tracker(Some(Box::new(dispatch_rejection)));
}

/// Stores the empty hook and rejection slots in the context. With nothing set, each event costs one userdata lookup.
pub(crate) fn prepare_host_slots(ctx: &Ctx<'_>) -> std::result::Result<(), String> {
    let hooks: HookSlots<'_> = RefCell::new(vec![None, None, None, None]);
    let rejection: RejectionSlot<'_> = RefCell::new(None);
    ctx.store_userdata(hooks)
        .map_err(|_| "promise hook storage is busy".to_string())?;
    ctx.store_userdata(rejection)
        .map_err(|_| "promise rejection storage is busy".to_string())?;
    Ok(())
}

fn dispatch_promise_event<'js>(
    ctx: Ctx<'js>,
    kind: PromiseHookType,
    promise: Value<'js>,
    parent: Value<'js>,
) {
    let (slot, with_parent) = match kind {
        PromiseHookType::Init => (0, true),
        PromiseHookType::Before => (1, false),
        PromiseHookType::After => (2, false),
        PromiseHookType::Resolve => (3, false),
    };
    // The borrow ends before the hook runs, because a hook may call `setPromiseHooks`.
    let hook = match ctx.userdata::<HookSlots<'js>>() {
        Some(slots) => {
            let slots = slots.borrow();
            slots.get(slot).cloned().flatten()
        }
        None => return,
    };
    let Some(function) = hook else {
        return;
    };
    let outcome = if with_parent {
        function.call::<_, ()>((promise, parent))
    } else {
        function.call::<_, ()>((promise,))
    };
    // A throwing hook leaves its exception pending with no caller to report it to, so it is cleared.
    if outcome.is_err() {
        let _ = ctx.catch();
    }
}

/// Replaces the four hook functions. Non-function arguments clear their slot.
fn set_promise_hooks<'js>(
    ctx: Ctx<'js>,
    init: Value<'js>,
    before: Value<'js>,
    after: Value<'js>,
    settled: Value<'js>,
) -> Result<()> {
    let hooks = vec![
        hook_function(&ctx, init)?,
        hook_function(&ctx, before)?,
        hook_function(&ctx, after)?,
        hook_function(&ctx, settled)?,
    ];
    let slots = ctx.userdata::<HookSlots<'js>>().ok_or(Error::Unknown)?;
    *slots.borrow_mut() = hooks;
    Ok(())
}

fn hook_function<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Option<Function<'js>>> {
    if !value.is_function() {
        return Ok(None);
    }
    Ok(Some(Function::from_js(ctx, value)?))
}

/// Replaces the rejection callback. A non-function argument clears it.
fn set_rejection_callback<'js>(ctx: Ctx<'js>, callback: Value<'js>) -> Result<()> {
    let callback = hook_function(&ctx, callback)?;
    let slot = ctx.userdata::<RejectionSlot<'js>>().ok_or(Error::Unknown)?;
    *slot.borrow_mut() = callback;
    Ok(())
}

/// Forwards a rejection as Node's `(type, promise, reason)`: `0` for a rejection with no handler, and `1` for a
/// handler added after one (`kPromiseHandlerAddedAfterReject`, which carries no reason).
fn dispatch_rejection<'js>(
    ctx: Ctx<'js>,
    promise: Value<'js>,
    reason: Value<'js>,
    is_handled: bool,
) {
    let callback = match ctx.userdata::<RejectionSlot<'js>>() {
        Some(slot) => {
            let slot = slot.borrow();
            slot.clone()
        }
        None => return,
    };
    let Some(function) = callback else {
        return;
    };
    let outcome = if is_handled {
        function.call::<_, ()>((1, promise, Value::new_undefined(ctx.clone())))
    } else {
        function.call::<_, ()>((0, promise, reason))
    };
    // As with promise hooks, a throwing callback leaves its exception pending with no caller to report it to.
    if outcome.is_err() {
        let _ = ctx.catch();
    }
}

/// Origin of `monotonicMs`; fixed on first use.
static MONOTONIC_ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Whole milliseconds since the first call, the clock Node's timers read through `getLibuvNow`.
fn monotonic_ms() -> f64 {
    MONOTONIC_ORIGIN.elapsed().as_millis() as f64
}

/// What `process.stderr.write` puts on the app's stderr.
fn write_stderr(text: &str) {
    use std::io::Write;
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// Runs queued promise jobs until none remain. Node's timer callbacks call this between
/// entries, where Node would drain `process.nextTick` and the microtask queue.
fn drain_microtasks(ctx: &Ctx<'_>) {
    while ctx.execute_pending_job() {}
}
