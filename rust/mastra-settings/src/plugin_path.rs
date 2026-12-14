use rquickjs::function::Rest;
use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::{Coerced, Ctx, Exception, Function, Object, Result, Type, Value};

pub struct PathModule;

impl ModuleDef for PathModule {
    fn declare(declare: &Declarations<'_>) -> Result<()> {
        for name in [
            "sep",
            "delimiter",
            "normalize",
            "join",
            "resolve",
            "isAbsolute",
            "dirname",
            "basename",
            "extname",
            "default",
        ] {
            declare.declare(name)?;
        }
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> Result<()> {
        let normalize_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, path: Value<'js>| {
            Ok::<String, rquickjs::Error>(normalize(expect_path(&ctx, path, "path")?))
        })?;
        let join_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            Ok::<String, rquickjs::Error>(join(&expect_paths(&ctx, &args)?))
        })?;
        let resolve_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            resolve(&ctx, &expect_paths(&ctx, &args)?)
        })?;
        let absolute_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, path: Value<'js>| {
            Ok::<bool, rquickjs::Error>(is_absolute(expect_path(&ctx, path, "path")?))
        })?;
        let dirname_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, path: Value<'js>| {
            Ok::<String, rquickjs::Error>(dirname(expect_path(&ctx, path, "path")?))
        })?;
        let basename_fn = Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, path: Value<'js>, suffix: Option<Coerced<String>>| {
                Ok::<String, rquickjs::Error>(basename(
                    expect_path(&ctx, path, "path")?,
                    suffix.map(|suffix| suffix.0),
                ))
            },
        )?;
        let extname_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, path: Value<'js>| {
            Ok::<String, rquickjs::Error>(extname(expect_path(&ctx, path, "path")?))
        })?;
        let object = Object::new(ctx.clone())?;
        object.set("sep", "/")?;
        object.set("delimiter", ":")?;
        object.set("normalize", normalize_fn.clone())?;
        object.set("join", join_fn.clone())?;
        object.set("resolve", resolve_fn.clone())?;
        object.set("isAbsolute", absolute_fn.clone())?;
        object.set("dirname", dirname_fn.clone())?;
        object.set("basename", basename_fn.clone())?;
        object.set("extname", extname_fn.clone())?;
        exports.export("sep", "/")?;
        exports.export("delimiter", ":")?;
        exports.export("normalize", normalize_fn)?;
        exports.export("join", join_fn)?;
        exports.export("resolve", resolve_fn)?;
        exports.export("isAbsolute", absolute_fn)?;
        exports.export("dirname", dirname_fn)?;
        exports.export("basename", basename_fn)?;
        exports.export("extname", extname_fn)?;
        exports.export("default", object)?;
        Ok(())
    }
}

fn expect_path(ctx: &Ctx<'_>, value: Value<'_>, name: &str) -> Result<String> {
    let Some(path) = value.as_string() else {
        let received = match value.type_of() {
            Type::Uninitialized | Type::Undefined => "undefined",
            Type::Null => "object",
            Type::Bool => "boolean",
            Type::Int | Type::Float => "number",
            Type::String => "string",
            Type::Symbol => "symbol",
            Type::BigInt => "bigint",
            Type::Constructor | Type::Function => "function",
            _ => "object",
        };
        return Err(Exception::throw_type(
            ctx,
            &format!("The \"{name}\" argument must be of type string. Received {received}"),
        ));
    };
    path.to_string()
}

fn expect_paths(ctx: &Ctx<'_>, args: &[Value<'_>]) -> Result<Vec<String>> {
    args.iter()
        .cloned()
        .map(|value| expect_path(ctx, value, "path"))
        .collect()
}

fn normalize(path: String) -> String {
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." if parts.last().is_some_and(|part| *part != "..") => {
                parts.pop();
            }
            ".." if !absolute => parts.push(".."),
            ".." => {}
            _ => parts.push(segment),
        }
    }
    let mut body = parts.join("/");
    if body.is_empty() && !absolute {
        body.push('.');
    }
    if !body.is_empty() && trailing {
        body.push('/');
    }
    if absolute { format!("/{body}") } else { body }
}

fn join(args: &[String]) -> String {
    let joined = args
        .iter()
        .filter(|segment| !segment.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        ".".to_owned()
    } else {
        normalize(joined)
    }
}

fn resolve(ctx: &Ctx<'_>, args: &[String]) -> Result<String> {
    let mut resolved = String::new();
    for segment in args.iter().rev() {
        if resolved.starts_with('/') {
            break;
        }
        if !segment.is_empty() {
            if resolved.is_empty() {
                resolved.push_str(segment);
            } else {
                resolved = format!("{segment}/{resolved}");
            }
        }
    }
    if !resolved.starts_with('/') {
        return Err(Exception::throw_message(
            ctx,
            "path.resolve needs an absolute path: plugins have no working directory",
        ));
    }
    let normalized = normalize(resolved);
    Ok(if normalized.len() > 1 && normalized.ends_with('/') {
        normalized.trim_end_matches('/').to_owned()
    } else {
        normalized
    })
}

fn is_absolute(path: String) -> bool {
    path.starts_with('/')
}

fn strip_trailing_slashes(path: &str) -> &str {
    let mut end = path.len();
    while end > 1 && path.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    &path[..end]
}

fn dirname(path: String) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let trimmed = strip_trailing_slashes(&path);
    match trimmed.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(index) => trimmed[..index].to_owned(),
    }
}

fn basename(path: String, suffix: Option<String>) -> String {
    let trimmed = strip_trailing_slashes(&path);
    let base = trimmed.rsplit('/').next().unwrap_or_default();
    match suffix {
        Some(suffix) if base != suffix && base.ends_with(&suffix) => {
            base[..base.len() - suffix.len()].to_owned()
        }
        _ => base.to_owned(),
    }
}

fn extname(path: String) -> String {
    let base = basename(path, None);
    if base == ".." {
        return String::new();
    }
    match base.rfind('.') {
        Some(index) if index > 0 => base[index..].to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{PathModule, basename, dirname, extname, is_absolute, join, normalize, resolve};
    use rquickjs::{Context, Function, IntoJs, Module, Runtime};

    #[test]
    fn path_operations_match_recorded_contracts() -> Result<(), String> {
        assert_eq!(normalize("a//b/../c/".to_owned()), "a/c/");
        assert_eq!(normalize("/../../a".to_owned()), "/a");
        assert_eq!(normalize("".to_owned()), ".");
        assert_eq!(
            join(&["a".to_owned(), "".to_owned(), "b/..".to_owned()]),
            "a"
        );
        assert_eq!(dirname("/a/b/".to_owned()), "/a");
        assert_eq!(
            basename("/a/file.ts".to_owned(), Some(".ts".to_owned())),
            "file"
        );
        assert_eq!(extname("/a/.env".to_owned()), "");
        assert!(is_absolute("/root".to_owned()));
        assert!(!is_absolute("root".to_owned()));
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        context.with(|ctx| {
            for (line_number, line) in include_str!("../tests/fixtures/plugin_path/vectors.jsonl")
                .lines()
                .enumerate()
            {
                let case: serde_json::Value = serde_json::from_str(line)
                    .map_err(|err| format!("fixture line {line_number}: {err}"))?;
                let args = case["args"]
                    .as_array()
                    .ok_or_else(|| format!("fixture line {line_number}: args missing"))?;
                let strings: Vec<String> = args
                    .iter()
                    .map(|value| value.as_str().map(str::to_owned))
                    .collect::<Option<_>>()
                    .ok_or_else(|| format!("fixture line {line_number}: non-string arg"))?;
                let actual = match case["op"].as_str() {
                    Some("normalize") => serde_json::json!(normalize(strings[0].clone())),
                    Some("join") => serde_json::json!(join(&strings)),
                    Some("resolve") => {
                        serde_json::json!(resolve(&ctx, &strings).map_err(|err| err.to_string())?)
                    }
                    Some("isAbsolute") => serde_json::json!(is_absolute(strings[0].clone())),
                    Some("dirname") => serde_json::json!(dirname(strings[0].clone())),
                    Some("basename") => {
                        serde_json::json!(basename(strings[0].clone(), strings.get(1).cloned()))
                    }
                    Some("extname") => serde_json::json!(extname(strings[0].clone())),
                    other => {
                        return Err(format!("fixture line {line_number}: unknown op {other:?}"));
                    }
                };
                assert_eq!(actual, case["expected"], "fixture line {line_number}");
            }
            Ok::<_, String>(())
        })
    }

    #[test]
    fn quickjs_module_exports_native_path_functions() -> Result<(), String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        let result = context.with(|ctx| {
            let module = Module::declare_def::<PathModule, _>(ctx.clone(), "node:path")?;
            let (evaluated, promise) = module.eval()?;
            promise.finish::<()>()?;
            let namespace = evaluated.namespace()?;
            let normalize: Function = namespace.get("normalize")?;
            let default: rquickjs::Object = namespace.get("default")?;
            let basename: Function = default.get("basename")?;
            let absolute: Function = namespace.get("isAbsolute")?;
            let resolve: Function = namespace.get("resolve")?;
            let normalized: String = normalize.call(("a//b/../c/",))?;
            let base: String = basename.call(("/plugins/index.ts", ".ts"))?;
            let invalid = 42.into_js(&ctx)?;
            let invalid_argument = match absolute.call::<_, bool>((invalid,)) {
                Ok(_) => String::new(),
                Err(_) => {
                    let thrown = ctx.catch();
                    let object = thrown.as_object().ok_or_else(|| {
                        rquickjs::Exception::throw_message(&ctx, "expected a TypeError")
                    })?;
                    object.get::<_, String>("message")?
                }
            };
            let no_absolute = match resolve.call::<_, String>(("relative",)) {
                Ok(_) => String::new(),
                Err(_) => {
                    let thrown = ctx.catch();
                    let object = thrown.as_object().ok_or_else(|| {
                        rquickjs::Exception::throw_message(&ctx, "expected an Error")
                    })?;
                    object.get::<_, String>("message")?
                }
            };
            Ok::<_, rquickjs::Error>((normalized, base, invalid_argument, no_absolute))
        });
        assert_eq!(
            result.map_err(|err| err.to_string())?,
            (
                "a/c/".to_owned(),
                "index".to_owned(),
                "The \"path\" argument must be of type string. Received number".to_owned(),
                "path.resolve needs an absolute path: plugins have no working directory".to_owned()
            )
        );
        Ok(())
    }
}
