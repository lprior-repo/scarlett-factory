//! Native ES module loading for plugin entries. Resolution follows Node's ESM rules for what
//! plugins use: `path` or `node:path`, relative files that must exist exactly, and bare packages found by
//! walking `node_modules` with `exports`, `main`, or `index.js`. `.ts` sources are erased by oxc.

use std::fs;
use std::path::{Path, PathBuf};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Context, Ctx, Exception, Function, Module, Persistent, Promise, Runtime};
use serde_json::{Map, Value};

use super::node_host::{HOST_MODULE, NodeHost, install_promise_dispatcher, prepare_host_slots};
use super::plugin_driver;
use super::plugin_entry::normalize;
use super::plugin_transform::strip_types;
use super::plugin_url::{FILE_PREFIX, file_href, module_path};

const PATH_SPECIFIER: &str = "node:path";
const INTERNAL_PREFIX: &str = "scarlett-internal:";
const LOADER_MODULE: &str = "scarlett-internal:node-loader";
const NODE_LOADER_SOURCE: &str = include_str!("plugin_node_loader.js");
const EVENTS_SPECIFIER: &str = "node:events";
const ASYNC_HOOKS_SPECIFIER: &str = "node:async_hooks";
const TIMERS_SPECIFIER: &str = "node:timers";
const TIMERS_PROMISES_SPECIFIER: &str = "node:timers/promises";
/// Declared by `start_plugin` to reach `runNodeTick` and `runNodeClose`; its `scarlett-internal:` name passes the resolver.
const TIMER_BRIDGE_NAME: &str = "scarlett-internal:timer-bridge";
const TIMER_BRIDGE_SOURCE: &str =
    "export { runNodeClose, runNodeTick } from \"scarlett-internal:node-loader\";\n";
/// Named exports of `node:async_hooks` in Node 24.14.0: its ES namespace keys besides `default`.
const ASYNC_HOOKS_EXPORTS: [&str; 7] = [
    "AsyncLocalStorage",
    "AsyncResource",
    "asyncWrapProviders",
    "createHook",
    "executionAsyncId",
    "executionAsyncResource",
    "triggerAsyncId",
];
/// Named exports of `node:events` in Node 24.14.0: its ES namespace keys besides `default`.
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
/// Named exports of `node:timers` in Node 24.14.0: its ES namespace keys besides `default`.
const TIMERS_EXPORTS: [&str; 7] = [
    "clearImmediate",
    "clearInterval",
    "clearTimeout",
    "promises",
    "setImmediate",
    "setInterval",
    "setTimeout",
];
/// Named exports of `node:timers/promises` in Node 24.14.0: its ES namespace keys besides `default`.
const TIMERS_PROMISES_EXPORTS: [&str; 4] =
    ["scheduler", "setImmediate", "setInterval", "setTimeout"];
/// Built-in modules Node 24.14.0 resolves without a scheme: `module.builtinModules` minus its
/// literal `node:` entries. Each is also importable as `node:<name>`.
const BUILTIN_MODULES: [&str; 68] = [
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "dns/promises",
    "domain",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "module",
    "net",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "repl",
    "stream",
    "stream/consumers",
    "stream/promises",
    "stream/web",
    "string_decoder",
    "sys",
    "timers",
    "timers/promises",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];
/// Built-ins Node 24.14.0 resolves only with the `node:` scheme.
const SCHEME_ONLY_BUILTINS: [&str; 4] = ["sea", "sqlite", "test", "test/reporters"];
const PATH_SOURCE: &str = include_str!("plugin_path.js");
const LOADER_SOURCE: &str = include_str!("plugin_loader.js");
/// Conditions a package `exports` or `imports` target may match, in object key order.
const CONDITIONS: [&str; 4] = ["node", "import", "module-sync", "default"];
/// Extensions Node probes for legacy `main` and subpath hints.
const MODULE_EXTENSIONS: [&str; 3] = ["js", "json", "node"];

/// Facade for a vendored Node built-in: `module.exports` as `default`, plus one named export per key.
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
        // Internal modules are imported only by the Node facades, never by plugin files.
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
            return Module::declare(ctx.clone(), name, PATH_SOURCE);
        }
        if name.starts_with("node:") {
            // Node loads this built-in; the native runtime has no implementation for it.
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

/// Directory that relative and bare specifiers in `base` resolve against.
fn base_dir(base: &str) -> PathBuf {
    Path::new(base)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Node's ESM resolution for the specifier forms plugins use. `base` is the importing module's
/// file path. Returns the module name the loader receives: `node:path` or a `file:` href.
pub fn resolve_specifier(base: &str, name: &str) -> Result<String, String> {
    if let Some(builtin) = name.strip_prefix("node:") {
        return if is_builtin(builtin, true) {
            Ok(name.to_owned())
        } else {
            Err(format!("No such built-in module: {name}"))
        };
    }
    if is_builtin(name, false) {
        return Ok(format!("node:{name}"));
    }
    if name.starts_with(FILE_PREFIX) {
        return resolve_file(base, &module_path(name));
    }
    if name.starts_with('/') {
        return resolve_file(base, Path::new(name));
    }
    if name.starts_with("./") || name.starts_with("../") {
        return resolve_file(base, &base_dir(base).join(name));
    }
    if name.starts_with('#') {
        return resolve_imports(base, name);
    }
    resolve_package(base, name)
}

/// Whether Node 24.14.0 resolves `name` as a built-in. `scheme` is true for the `node:`-prefixed form,
/// which also covers the scheme-only built-ins.
fn is_builtin(name: &str, scheme: bool) -> bool {
    BUILTIN_MODULES.contains(&name) || (scheme && SCHEME_ONLY_BUILTINS.contains(&name))
}

/// An existing file, as its `file:` href. Directories and missing paths are errors.
fn resolve_file(base: &str, target: &Path) -> Result<String, String> {
    let target = normalize(target);
    if target.is_dir() {
        return Err(format!(
            "Directory import '{}' is not supported resolving ES modules imported from {base}",
            path_text(&target)
        ));
    }
    if target.is_file() {
        Ok(file_href(&target))
    } else {
        Err(format!(
            "Cannot find module '{}' imported from {base}",
            path_text(&target)
        ))
    }
}

/// Splits `@scope/pkg/sub` or `pkg/sub` into the package name and the `/sub` remainder.
fn split_package(name: &str) -> (&str, &str) {
    let name_end = if name.starts_with('@') {
        name.match_indices('/')
            .nth(1)
            .map_or(name.len(), |(index, _)| index)
    } else {
        name.find('/').unwrap_or(name.len())
    };
    name.split_at(name_end)
}

fn resolve_package(base: &str, name: &str) -> Result<String, String> {
    let (package, subpath) = split_package(name);
    let mut dir = Some(base_dir(base));
    while let Some(current) = dir {
        let package_dir = current.join("node_modules").join(package);
        if package_dir.is_dir() {
            return resolve_in_package(package, &package_dir, subpath, base);
        }
        dir = current.parent().map(Path::to_path_buf);
    }
    Err(format!(
        "Cannot find package '{package}' imported from {base}"
    ))
}

/// `#specifier` resolution against the nearest enclosing `package.json`'s `imports` map.
fn resolve_imports(base: &str, name: &str) -> Result<String, String> {
    let Some((package_dir, manifest)) = nearest_manifest(&base_dir(base))? else {
        return Err(format!(
            "Package import specifier \"{name}\" is not defined imported from {base}"
        ));
    };
    let manifest_path = package_dir.join("package.json");
    let target = manifest
        .get("imports")
        .and_then(Value::as_object)
        .and_then(|map| match_key(map, name));
    let Some(target) = target else {
        return Err(format!(
            "Package import specifier \"{name}\" is not defined in package {} imported from {base}",
            path_text(&manifest_path)
        ));
    };
    resolve_target(&package_dir, &manifest_path, &target, base)
}

fn nearest_manifest(start: &Path) -> Result<Option<(PathBuf, Value)>, String> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        if let Some(manifest) = read_manifest(&current.join("package.json"))? {
            return Ok(Some((current.to_path_buf(), manifest)));
        }
        dir = current.parent();
    }
    Ok(None)
}

fn read_manifest(path: &Path) -> Result<Option<Value>, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| format!("Invalid package config {}: {err}", path_text(path))),
        Err(_) => Ok(None),
    }
}

/// A package target: `./` paths inside the package directory, or a bare package name.
fn resolve_target(
    package_dir: &Path,
    manifest_path: &Path,
    target: &str,
    base: &str,
) -> Result<String, String> {
    if target.starts_with("./") {
        resolve_file(base, &package_dir.join(target))
    } else {
        resolve_package(&path_text(manifest_path), target)
    }
}

/// First usable target in an `exports`/`imports` value: a string, an array tried in order, or a
/// condition object in key order. `capture` replaces each `*` of a pattern key's target.
fn pick_target(value: &Value, capture: Option<&str>) -> Option<String> {
    match value {
        Value::String(target) => Some(match capture {
            Some(capture) => target.replace('*', capture),
            None => target.clone(),
        }),
        Value::Array(options) => options
            .iter()
            .find_map(|option| pick_target(option, capture)),
        Value::Object(conditions) => conditions
            .iter()
            .filter(|(key, _)| CONDITIONS.contains(&key.as_str()))
            .find_map(|(_, target)| pick_target(target, capture)),
        _ => None,
    }
}

/// The target for `key`: an exact key, else the longest `prefix*suffix` pattern that matches.
fn match_key(map: &Map<String, Value>, key: &str) -> Option<String> {
    if let Some(value) = map.get(key) {
        return pick_target(value, None);
    }
    map.iter()
        .filter_map(|(pattern, value)| {
            let (prefix, suffix) = pattern.split_once('*')?;
            let capture = key.strip_prefix(prefix)?.strip_suffix(suffix)?;
            Some((prefix.len(), value, capture))
        })
        .max_by_key(|(len, _, _)| *len)
        .and_then(|(_, value, capture)| pick_target(value, Some(capture)))
}

fn resolve_in_package(
    package: &str,
    package_dir: &Path,
    subpath: &str,
    base: &str,
) -> Result<String, String> {
    let manifest_path = package_dir.join("package.json");
    let manifest = read_manifest(&manifest_path)?;
    let key = if subpath.is_empty() {
        ".".to_owned()
    } else {
        format!(".{subpath}")
    };
    if let Some(exports) = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("exports"))
    {
        let has_subpath_keys = exports
            .as_object()
            .is_some_and(|map| map.keys().any(|k| k.starts_with('.')));
        let target = if has_subpath_keys {
            exports.as_object().and_then(|map| match_key(map, &key))
        } else if key == "." {
            pick_target(exports, None)
        } else {
            None
        };
        let Some(target) = target else {
            return Err(if key == "." {
                format!(
                    "No \"exports\" main defined in {} imported from {base}",
                    path_text(&manifest_path)
                )
            } else {
                format!(
                    "Package subpath '{key}' is not defined by \"exports\" in {} imported from {base}",
                    path_text(&manifest_path)
                )
            });
        };
        return resolve_target(package_dir, &manifest_path, &target, base);
    }
    if !subpath.is_empty() {
        return resolve_subpath(package, package_dir, subpath, base);
    }
    let main = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("main"))
        .and_then(Value::as_str);
    legacy_main(package_dir, main).map_or_else(
        || {
            let missing =
                main.map_or_else(|| package_dir.join("index.js"), |m| package_dir.join(m));
            Err(format!(
                "Cannot find package '{}' imported from {base}",
                path_text(&normalize(&missing))
            ))
        },
        |file| Ok(file_href(&file)),
    )
}

/// A subpath of a package without `exports`: the file itself, with a hint when only the
/// extension was left off.
fn resolve_subpath(
    package: &str,
    package_dir: &Path,
    subpath: &str,
    base: &str,
) -> Result<String, String> {
    let target = normalize(&package_dir.join(subpath.trim_start_matches('/')));
    if target.exists() {
        return resolve_file(base, &target);
    }
    let hint = MODULE_EXTENSIONS
        .iter()
        .find(|ext| with_suffix(&target, &format!(".{ext}")).is_file())
        .map(|ext| format!("\nDid you mean to import \"{package}{subpath}.{ext}\"?"))
        .unwrap_or_default();
    Err(format!(
        "Cannot find module '{}' imported from {base}{hint}",
        path_text(&target)
    ))
}

/// Node's legacy `main` probe: `main` itself, then with each extension, then as a directory's
/// `index`, then the package's `index.{js,json,node}`.
fn legacy_main(package_dir: &Path, main: Option<&str>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(main) = main {
        let stem = package_dir.join(main);
        candidates.push(stem.clone());
        candidates.extend(MODULE_EXTENSIONS.map(|ext| with_suffix(&stem, &format!(".{ext}"))));
        candidates.extend(MODULE_EXTENSIONS.map(|ext| stem.join(format!("index.{ext}"))));
    }
    candidates.extend(MODULE_EXTENSIONS.map(|ext| package_dir.join(format!("index.{ext}"))));
    candidates
        .iter()
        .map(|candidate| normalize(candidate))
        .find(|candidate| candidate.is_file())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}

/// Runs `loader.js`'s post-import steps for one plugin entry on the plugin driver, which keeps the
/// plugin's runtime alive for the app's lifetime. `input_json` is the object `plugin_loader.js` reads;
/// the returned text is its JSON result, once the load settles.
pub fn load_plugin(input_json: &str) -> Result<String, String> {
    plugin_driver::load(input_json.to_owned())
}

/// A plugin's runtime after its entry was started: the `load` promise, Node's `runNodeTick`, and `runNodeClose`,
/// which drains the tick queue and microtasks as Node's callback scope does.
/// Fields drop in declaration order, so the persistent values go before the context they belong to.
pub(crate) struct PluginRuntime {
    pub(crate) run_tick: Persistent<Function<'static>>,
    pub(crate) close: Persistent<Function<'static>>,
    pub(crate) load: Persistent<Promise<'static>>,
    pub(crate) context: Context,
    pub(crate) _runtime: Runtime,
}

/// Creates the plugin's runtime and evaluates its entry through the loader, leaving the load
/// promise pending.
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

/// The loader's `runNodeTick` and `runNodeClose`, reached through the bridge module.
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

/// Text of a pending JavaScript exception, or the Rust error when none is pending.
pub(crate) fn describe(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if !matches!(err, rquickjs::Error::Exception) {
        return err.to_string();
    }
    describe_thrown(ctx.catch())
}

/// Like `describe`, but a thrown error reports its JavaScript stack, as Node prints an uncaught exception.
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
    // QuickJS's `stack` lists only frames; V8 leads with `name: message`, which Node prints.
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
