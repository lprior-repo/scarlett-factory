//! Native half of the Node built-in loader: the engine queries Node's `internalBinding('types')`
//! and `util` need and QuickJS only exposes through the C API. Exposed as the synthetic module
//! `scarlett-internal:node-host`, which plugin code cannot import (see `plugin_modules`).

use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::{Ctx, Function, Result, Value};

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
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> Result<()> {
        exports.export("isProxy", Function::new(ctx.clone(), |value: Value<'js>| is_proxy(value))?)?;
        exports.export("isPromise", Function::new(ctx.clone(), |value: Value<'js>| is_promise(value))?)?;
        exports.export(
            "isNativeError",
            Function::new(ctx.clone(), |value: Value<'js>| is_native_error(value))?,
        )?;
        exports.export(
            "promiseDetails",
            Function::new(ctx.clone(), |c: Ctx<'js>, value: Value<'js>| promise_details(c, value))?,
        )?;
        exports.export(
            "builtinSource",
            Function::new(ctx.clone(), |c: Ctx<'js>, id: String| builtin_source(c, id))?,
        )?;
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
            let result = promise.result::<Value>().transpose()?.unwrap_or(Value::new_undefined(ctx.clone()));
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

