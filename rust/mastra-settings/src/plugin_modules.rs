//! Native ES module loading for plugin entries. Resolution follows Node's ESM rules for what
//! plugins use: `node:path`, relative files that must exist exactly, and bare packages found by
//! walking `node_modules` with `exports`, `main`, or `index.js`. `.ts` sources are erased by oxc.

use std::fs;
use std::path::{Path, PathBuf};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Context, Ctx, Exception, Function, Module, Promise, Runtime};
use serde_json::Value;

use super::plugin_entry::normalize;
use super::plugin_transform::strip_types;
use super::plugin_url::{FILE_PREFIX, file_href, module_path};

const PATH_SPECIFIER: &str = "node:path";
const PATH_SOURCE: &str = include_str!("plugin_path.js");
const LOADER_SOURCE: &str = include_str!("plugin_loader.js");
/// Conditions a package `exports` target may match, in addition to object key order.
const CONDITIONS: [&str; 3] = ["node", "import", "default"];

struct NodeResolver;

impl Resolver for NodeResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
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
        if name == PATH_SPECIFIER {
            return Module::declare(ctx.clone(), name, PATH_SOURCE);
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

/// Node's ESM resolution for the specifier forms plugins use. Returns the module name the
/// loader receives: `node:path` or a `file:` href.
fn resolve_specifier(base: &str, name: &str) -> Result<String, String> {
    if let Some(builtin) = name.strip_prefix("node:") {
        return if builtin == "path" {
            Ok(PATH_SPECIFIER.to_owned())
        } else {
            Err(format!("No such built-in module: {name}"))
        };
    }
    if name.starts_with(FILE_PREFIX) {
        let target = module_path(name);
        return if target.is_file() {
            Ok(name.to_owned())
        } else {
            Err(format!(
                "Cannot find module '{}' imported from {base}",
                path_text(&target)
            ))
        };
    }
    if name.starts_with('/') || name.starts_with("./") || name.starts_with("../") {
        let target = if name.starts_with('/') {
            normalize(Path::new(name))
        } else {
            normalize(&base_dir(base).join(name))
        };
        return if target.is_file() {
            Ok(file_href(&target))
        } else {
            Err(format!(
                "Cannot find module '{}' imported from {base}",
                path_text(&target)
            ))
        };
    }
    resolve_package(base, name)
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
            return resolve_in_package(&package_dir, subpath, base);
        }
        dir = current.parent().map(Path::to_path_buf);
    }
    Err(format!(
        "Cannot find package '{package}' imported from {base}"
    ))
}

/// First matching target in an `exports` value: a string, or a condition object in key order.
fn pick_target(value: &Value) -> Option<&str> {
    match value {
        Value::String(target) => Some(target),
        Value::Object(conditions) => conditions
            .iter()
            .filter(|(key, _)| CONDITIONS.contains(&key.as_str()))
            .find_map(|(_, target)| pick_target(target)),
        _ => None,
    }
}

fn resolve_in_package(package_dir: &Path, subpath: &str, base: &str) -> Result<String, String> {
    let manifest_path = package_dir.join("package.json");
    let manifest: Option<Value> = match fs::read_to_string(&manifest_path) {
        Ok(text) => Some(serde_json::from_str(&text).map_err(|err| {
            format!(
                "Invalid package config {}: {err}",
                path_text(&manifest_path)
            )
        })?),
        Err(_) => None,
    };
    let exports = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("exports"));
    let key = if subpath.is_empty() {
        ".".to_owned()
    } else {
        format!(".{subpath}")
    };
    if let Some(exports) = exports {
        let has_subpath_keys = exports
            .as_object()
            .is_some_and(|map| map.keys().any(|k| k.starts_with('.')));
        let target = if has_subpath_keys {
            exports.get(&key).and_then(pick_target)
        } else if key == "." {
            pick_target(exports)
        } else {
            None
        };
        let Some(target) = target else {
            return Err(format!(
                "Package subpath '{key}' is not defined by \"exports\" in {}",
                path_text(&manifest_path)
            ));
        };
        let file = normalize(&package_dir.join(target));
        return if file.is_file() {
            Ok(file_href(&file))
        } else {
            Err(format!(
                "Cannot find module '{}' imported from {base}",
                path_text(&file)
            ))
        };
    }
    if !subpath.is_empty() {
        let file = normalize(&package_dir.join(subpath.trim_start_matches('/')));
        return if file.is_file() {
            Ok(file_href(&file))
        } else {
            Err(format!(
                "Cannot find module '{}' imported from {base}",
                path_text(&file)
            ))
        };
    }
    let main = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("main"))
        .and_then(Value::as_str)
        .unwrap_or("index.js");
    for candidate in [main, "index.js"] {
        let file = normalize(&package_dir.join(candidate));
        if file.is_file() {
            return Ok(file_href(&file));
        }
    }
    Err(format!(
        "Cannot find package '{}' imported from {base}",
        path_text(package_dir)
    ))
}

/// Runs `loader.js`'s post-import steps for one plugin entry. `input_json` is the object
/// `plugin_loader.js` reads; the returned text is its JSON result.
pub fn load_plugin(input_json: &str) -> Result<String, String> {
    let runtime = Runtime::new().map_err(|err| err.to_string())?;
    runtime.set_loader(NodeResolver, NodeLoader);
    let context = Context::full(&runtime).map_err(|err| err.to_string())?;
    context.with(|ctx| {
        ctx.eval::<(), _>(LOADER_SOURCE)
            .map_err(|err| describe(&ctx, err))?;
        let load: Function = ctx
            .globals()
            .get("__scarlettLoadPlugin")
            .map_err(|err| describe(&ctx, err))?;
        let promise: Promise = load
            .call((input_json.to_owned(),))
            .map_err(|err| describe(&ctx, err))?;
        promise
            .finish::<String>()
            .map_err(|err| describe(&ctx, err))
    })
}

/// Text of a pending JavaScript exception, or the Rust error when none is pending.
fn describe(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if !matches!(err, rquickjs::Error::Exception) {
        return err.to_string();
    }
    let thrown = ctx.catch();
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
