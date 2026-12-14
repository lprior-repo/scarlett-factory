use std::fs;
use std::path::Path;

use super::node_host::{HOST_MODULE, NodeHost, install_promise_dispatcher, prepare_host_slots};
use super::plugin_driver;
use super::plugin_path::PathModule;
use super::plugin_transform::strip_types;
use super::plugin_url::module_path;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Context, Ctx, Exception, Function, Module, Persistent, Promise, Runtime};

pub use mastra_settings_core::plugin_resolve::resolve_specifier;

const PATH_SPECIFIER: &str = "node:path";
const INTERNAL_PREFIX: &str = "scarlett-internal:";
const LOADER_MODULE: &str = "scarlett-internal:node-loader";
const NODE_LOADER_SOURCE: &str = include_str!("plugin_node_loader.js");
const EVENTS_SPECIFIER: &str = "node:events";
const ASYNC_HOOKS_SPECIFIER: &str = "node:async_hooks";
const TIMERS_SPECIFIER: &str = "node:timers";
const TIMERS_PROMISES_SPECIFIER: &str = "node:timers/promises";
const TIMER_BRIDGE_NAME: &str = "scarlett-internal:timer-bridge";
const TIMER_BRIDGE_SOURCE: &str =
    "export { runNodeClose, runNodeTick } from \"scarlett-internal:node-loader\";\n";
const ASYNC_HOOKS_EXPORTS: [&str; 7] = [
    "AsyncLocalStorage",
    "AsyncResource",
    "asyncWrapProviders",
    "createHook",
    "executionAsyncId",
    "executionAsyncResource",
    "triggerAsyncId",
];
const EVENTS_EXPORTS: [&str; 15] = [
    "EventEmitter",
    "EventEmitterAsyncResource",
    "addAbortListener",
    "captureRejectionSymbol",
    "captureRejections",
    "defaultMaxListeners",
    "errorMonitor",
    "getEventListeners",
    "getMaxListeners",
    "init",
    "listenerCount",
    "on",
    "once",
    "setMaxListeners",
    "usingDomains",
];
const TIMERS_EXPORTS: [&str; 7] = [
    "clearImmediate",
    "clearInterval",
    "clearTimeout",
    "promises",
    "setImmediate",
    "setInterval",
    "setTimeout",
];
const TIMERS_PROMISES_EXPORTS: [&str; 4] =
    ["scheduler", "setImmediate", "setInterval", "setTimeout"];
const LOADER_SOURCE: &str = include_str!("plugin_loader.js");

fn node_facade_source(id: &str, names: &[&str]) -> String {
    let mut source = format!(
        "import {{ loadNodeBuiltin }} from \"{LOADER_MODULE}\";\nconst builtin = loadNodeBuiltin(\"{id}\");\nexport default builtin;\n"
    );
    for name in names {
        source.push_str(&format!("export const {name} = builtin.{name};\n"));
    }
    source
}

struct NodeResolver;

impl Resolver for NodeResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name.starts_with(INTERNAL_PREFIX)
            && (base.starts_with("node:") || base.starts_with(INTERNAL_PREFIX))
        {
            return Ok(name.to_owned());
        }
        let base = module_path(base).to_string_lossy().into_owned();
        resolve_specifier(&base, name).map_err(|message| Exception::throw_message(ctx, &message))
    }
}

struct NodeLoader;

impl Loader for NodeLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        if name == LOADER_MODULE {
            return Module::declare(ctx.clone(), name, NODE_LOADER_SOURCE);
        }
        if name == HOST_MODULE {
            return Module::declare_def::<NodeHost, _>(ctx.clone(), name);
        }
        if name == EVENTS_SPECIFIER {
            return Module::declare(
                ctx.clone(),
                name,
                node_facade_source("events", &EVENTS_EXPORTS),
            );
        }
        if name == ASYNC_HOOKS_SPECIFIER {
            return Module::declare(
                ctx.clone(),
                name,
                node_facade_source("async_hooks", &ASYNC_HOOKS_EXPORTS),
            );
        }
        if name == TIMERS_SPECIFIER {
            return Module::declare(
                ctx.clone(),
                name,
                node_facade_source("timers", &TIMERS_EXPORTS),
            );
        }
        if name == TIMERS_PROMISES_SPECIFIER {
            return Module::declare(
                ctx.clone(),
                name,
                node_facade_source("timers/promises", &TIMERS_PROMISES_EXPORTS),
            );
        }
        if name == PATH_SPECIFIER {
            return Module::declare_def::<PathModule, _>(ctx.clone(), name);
        }
        if name.starts_with("node:") {
            return Err(Exception::throw_message(
                ctx,
                &format!("Built-in module {name} is not provided by the native plugin runtime"),
            ));
        }
        let path = module_path(name);
        let source = fs::read_to_string(&path)
            .map_err(|err| Exception::throw_message(ctx, &format!("{err}: {}", path.display())))?;
        let code = if is_typescript(&path) {
            strip_types(&path, &source)
                .map_err(|message| Exception::throw_message(ctx, &message))?
        } else {
            source
        };
        let module = Module::declare(ctx.clone(), name, code)?;
        let meta = module.meta()?;
        meta.set("url", name)?;
        let dirname = path.parent().map(|dir| dir.to_string_lossy().into_owned());
        meta.set("dirname", dirname)?;
        meta.set("filename", path.to_string_lossy().into_owned())?;
        Ok(module)
    }
}

fn is_typescript(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "ts")
}

pub fn load_plugin(input_json: &str) -> Result<String, String> {
    plugin_driver::load(input_json.to_owned())
}

pub(crate) struct PluginRuntime {
    pub(crate) run_tick: Persistent<Function<'static>>,
    pub(crate) close: Persistent<Function<'static>>,
    pub(crate) load: Persistent<Promise<'static>>,
    pub(crate) context: Context,
    pub(crate) _runtime: Runtime,
}

pub(crate) fn start_plugin(input_json: &str) -> Result<PluginRuntime, String> {
    let runtime = Runtime::new().map_err(|err| err.to_string())?;
    runtime.set_loader(NodeResolver, NodeLoader);
    install_promise_dispatcher(&runtime);
    let context = Context::full(&runtime).map_err(|err| err.to_string())?;
    let (run_tick, close, load) = context.with(|ctx| {
        prepare_host_slots(&ctx)?;
        ctx.eval::<(), _>(LOADER_SOURCE)
            .map_err(|err| describe(&ctx, err))?;
        let (run_tick, close) = node_bridge(&ctx)?;
        let load: Function = ctx
            .globals()
            .get("__scarlettLoadPlugin")
            .map_err(|err| describe(&ctx, err))?;
        let promise: Promise = load
            .call((input_json.to_owned(),))
            .map_err(|err| describe(&ctx, err))?;
        Ok::<_, String>((
            Persistent::save(&ctx, run_tick),
            Persistent::save(&ctx, close),
            Persistent::save(&ctx, promise),
        ))
    })?;
    Ok(PluginRuntime {
        run_tick,
        close,
        load,
        context,
        _runtime: runtime,
    })
}

fn node_bridge<'js>(ctx: &Ctx<'js>) -> Result<(Function<'js>, Function<'js>), String> {
    let bridge = Module::declare(ctx.clone(), TIMER_BRIDGE_NAME, TIMER_BRIDGE_SOURCE)
        .map_err(|err| describe(ctx, err))?;
    let (evaluated, eval_promise) = bridge.eval().map_err(|err| describe(ctx, err))?;
    eval_promise
        .finish::<()>()
        .map_err(|err| describe(ctx, err))?;
    let namespace = evaluated.namespace().map_err(|err| describe(ctx, err))?;
    let run_tick: Function<'js> = namespace
        .get("runNodeTick")
        .map_err(|err| describe(ctx, err))?;
    let close: Function<'js> = namespace
        .get("runNodeClose")
        .map_err(|err| describe(ctx, err))?;
    Ok((run_tick, close))
}

pub(crate) fn describe(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if !matches!(err, rquickjs::Error::Exception) {
        return err.to_string();
    }
    describe_thrown(ctx.catch())
}

pub(crate) fn describe_stack(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if !matches!(err, rquickjs::Error::Exception) {
        return err.to_string();
    }
    let thrown = ctx.catch();
    let Some(object) = thrown.as_object() else {
        return describe_thrown(thrown);
    };
    let Ok(stack) = object.get::<_, String>("stack") else {
        return describe_thrown(thrown);
    };
    let name = object
        .get::<_, String>("name")
        .unwrap_or_else(|_| "Error".to_owned());
    let message = object.get::<_, String>("message").unwrap_or_default();
    let header = if message.is_empty() {
        name
    } else {
        format!("{name}: {message}")
    };
    if stack.starts_with(&header) {
        stack
    } else {
        format!("{header}\n{stack}")
    }
}

fn describe_thrown(thrown: rquickjs::Value<'_>) -> String {
    if let Some(object) = thrown.as_object()
        && let Ok(message) = object.get::<_, String>("message")
    {
        return message;
    }
    thrown
        .as_string()
        .and_then(|text| text.to_string().ok())
        .unwrap_or_else(|| "unknown plugin error".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{LOADER_MODULE, NODE_LOADER_SOURCE, NodeLoader, NodeResolver};
    use crate::node_host::{install_promise_dispatcher, prepare_host_slots};
    use rquickjs::{Context, Function, Module, Object, Runtime};

    #[test]
    fn fixed_queue_matches_recorded_module_behavior() -> Result<(), String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        runtime.set_loader(NodeResolver, NodeLoader);
        install_promise_dispatcher(&runtime);
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        let outcome = context.with(|ctx| {
            prepare_host_slots(&ctx)
                .map_err(|err| rquickjs::Exception::throw_message(&ctx, &err))?;
            let loader = Module::declare(ctx.clone(), LOADER_MODULE, NODE_LOADER_SOURCE)?;
            let (loader, promise) = loader.eval()?;
            promise.finish::<()>()?;
            let namespace = loader.namespace()?;
            let load: Function = namespace.get("loadNodeBuiltin")?;
            let queue: Function = load.call(("internal/fixed_queue",))?;
            ctx.globals().set("Queue", queue)?;
            ctx.eval::<String, _>(r#"(() => {
                const q = new Queue();
                const proto = Object.getPrototypeOf(q);
                const ctorDescriptors = Object.getOwnPropertyDescriptors(Queue);
                const methodDescriptors = Object.getOwnPropertyDescriptors(proto);
                const flags = d => [d.writable ?? null, d.enumerable, d.configurable];
                const descriptor = obj => Object.fromEntries(Object.entries(obj).map(([name,d]) => [name, flags(d)]));
                const buffer = q.tail;
                const empty = [q.isEmpty(), q.shift(), q.isEmpty()];
                for (let i = 0; i < 2048; i++) q.push(i);
                const filled = [q.head !== q.tail, q.tail === buffer, q.head.list.length, q.tail.list.length];
                const seen = [];
                for (let i = 0; i < 2048; i++) seen.push(q.shift());
                const reused = new Queue().head === buffer;
                let withoutNew = '';
                try { Queue(); } catch (e) { withoutNew = e.name; }
                return JSON.stringify({name:Queue.name,length:Queue.length,ctorKeys:Reflect.ownKeys(Queue),ctor:descriptor(ctorDescriptors),
                    protoKeys:Reflect.ownKeys(proto),proto:descriptor(methodDescriptors),
                    instanceKeys:Reflect.ownKeys(q),bufferKeys:Reflect.ownKeys(buffer),empty,filled,
                    ordered:seen.every((n,i)=>n===i),after:q.isEmpty(),reused,withoutNew});
            })()"#)
        }).map_err(|err| err.to_string())?;
        assert_eq!(
            outcome,
            include_str!("../tests/fixtures/node_fixed_queue.json").trim()
        );
        Ok(())
    }

    #[test]
    fn internal_constants_match_original_exports() -> Result<(), String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        runtime.set_loader(NodeResolver, NodeLoader);
        install_promise_dispatcher(&runtime);
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        let outcome = context
            .with(|ctx| {
                prepare_host_slots(&ctx)
                    .map_err(|err| rquickjs::Exception::throw_message(&ctx, &err))?;
                let loader = Module::declare(ctx.clone(), LOADER_MODULE, NODE_LOADER_SOURCE)?;
                let (loader, promise) = loader.eval()?;
                promise.finish::<()>()?;
                let namespace = loader.namespace()?;
                let load: Function = namespace.get("loadNodeBuiltin")?;
                let first: Object = load.call(("internal/constants",))?;
                let second: Object = load.call(("internal/constants",))?;
                ctx.globals().set("constantsFirst", first)?;
                ctx.globals().set("constantsSecond", second)?;
                ctx.eval::<String, _>(
                    r#"JSON.stringify({
                same: constantsFirst === constantsSecond,
                proto: Object.getPrototypeOf(constantsFirst) === Object.prototype,
                descriptors: Object.getOwnPropertyDescriptors(constantsFirst)
            })"#,
                )
            })
            .map_err(|err| err.to_string())?;
        assert_eq!(
            outcome,
            include_str!("../tests/fixtures/node_internal_constants.json").trim()
        );
        Ok(())
    }

    #[test]
    fn internal_esm_shared_constants_match_original_exports() -> Result<(), String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        runtime.set_loader(NodeResolver, NodeLoader);
        install_promise_dispatcher(&runtime);
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        let outcome = context.with(|ctx| {
            prepare_host_slots(&ctx)
                .map_err(|err| rquickjs::Exception::throw_message(&ctx, &err))?;
            let loader = Module::declare(ctx.clone(), LOADER_MODULE, NODE_LOADER_SOURCE)?;
            let (loader, promise) = loader.eval()?;
            promise.finish::<()>()?;
            let namespace = loader.namespace()?;
            let load: Function = namespace.get("loadNodeBuiltin")?;
            let first: Object = load.call(("internal/modules/esm/shared_constants",))?;
            let second: Object = load.call(("internal/modules/esm/shared_constants",))?;
            ctx.globals().set("constantsFirst", first)?;
            ctx.globals().set("constantsSecond", second)?;
            ctx.eval::<String, _>(r#"JSON.stringify({
                same: constantsFirst === constantsSecond,
                proto: Object.getPrototypeOf(constantsFirst) === Object.prototype,
                keys: Reflect.ownKeys(constantsFirst),
                notification: Object.getOwnPropertyDescriptor(constantsFirst, 'WORKER_TO_MAIN_THREAD_NOTIFICATION'),
                length: Object.getOwnPropertyDescriptor(constantsFirst, 'SHARED_MEMORY_BYTE_LENGTH'),
            })"#)
        }).map_err(|err| err.to_string())?;
        assert_eq!(
            outcome,
            include_str!("../tests/fixtures/node_esm_shared_constants.json").trim()
        );
        Ok(())
    }

    #[test]
    fn internal_event_symbol_require_is_cached_with_expected_symbol() -> Result<(), String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        runtime.set_loader(NodeResolver, NodeLoader);
        install_promise_dispatcher(&runtime);
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        let outcome = context.with(|ctx| {
            prepare_host_slots(&ctx)
                .map_err(|err| rquickjs::Exception::throw_message(&ctx, &err))?;
            let loader = Module::declare(ctx.clone(), LOADER_MODULE, NODE_LOADER_SOURCE)?;
            let (loader, promise) = loader.eval()?;
            promise.finish::<()>()?;
            let namespace = loader.namespace()?;
            let load: Function = namespace.get("loadNodeBuiltin")?;
            let first: Object = load.call(("internal/events/symbols",))?;
            let second: Object = load.call(("internal/events/symbols",))?;
            let first_symbol: rquickjs::Value = first.get("kFirstEventParam")?;
            let second_symbol: rquickjs::Value = second.get("kFirstEventParam")?;
            ctx.globals().set("firstEventParam", first_symbol)?;
            ctx.globals().set("secondEventParam", second_symbol)?;
            let same: bool = ctx.eval("firstEventParam === secondEventParam")?;
            let is_symbol: bool = ctx.eval("typeof firstEventParam === 'symbol'")?;
            let description: String = ctx.eval("firstEventParam.description")?;
            Ok::<_, rquickjs::Error>((same, is_symbol, description))
        });
        assert_eq!(
            outcome.map_err(|err| err.to_string())?,
            (true, true, "kFirstEventParam".to_owned())
        );
        Ok(())
    }
}
