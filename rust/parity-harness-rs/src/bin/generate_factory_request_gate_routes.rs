use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use regex::Regex;

const OUTPUT_NAME: &str = "factory-request-gate-contract-routes.rs";
const EXTRAS_NAME: &str = "factory-request-gate-extras.txt";

fn normalize_path(path: &str) -> Result<String> {
    let parameter = Regex::new(r":([A-Za-z_$][\w$]*)")?;
    Ok(parameter
        .replace_all(path, |captures: &regex::Captures<'_>| {
            let mut snake = String::new();
            for (index, ch) in captures[1].chars().enumerate() {
                if index > 0 && ch.is_ascii_uppercase() {
                    snake.push('_');
                }
                snake.extend(ch.to_lowercase());
            }
            format!("{{{snake}}}")
        })
        .into_owned())
}

fn extra_routes(extras: &Path) -> Result<Vec<(String, String)>> {
    let direct = Regex::new(r"\A([A-Z]+)\s+(/\S+)\z")?;
    let mut routes = Vec::new();
    for (index, raw) in fs::read_to_string(extras)
        .with_context(|| format!("read {}", extras.display()))?
        .lines()
        .enumerate()
    {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(captures) = direct
            .captures(line)
            .filter(|captures| captures[2].starts_with("/web/"))
        else {
            bail!("invalid direct route at {}:{}", extras.display(), index + 1);
        };
        routes.push((captures[1].to_string(), normalize_path(&captures[2])?));
    }
    Ok(routes)
}

fn add(
    grouped: &mut Vec<(String, Vec<String>)>,
    index: &mut HashMap<String, usize>,
    path: &str,
    method: &str,
) {
    let slot = *index.entry(path.to_string()).or_insert_with(|| {
        grouped.push((path.to_string(), Vec::new()));
        grouped.len() - 1
    });
    if !grouped[slot].1.iter().any(|known| known == method) {
        grouped[slot].1.push(method.to_string());
    }
}

fn locate_factory_routes(modules: &Path) -> Result<PathBuf> {
    let mut matches = Vec::new();
    for entry in fs::read_dir(modules).with_context(|| format!("read {}", modules.display()))? {
        let entry = entry?;
        let first = entry.path();
        if !fs::metadata(&first)
            .with_context(|| format!("read module metadata {}", first.display()))?
            .is_dir()
        {
            continue;
        }
        if first.file_name().is_some_and(|name| name.to_string_lossy().starts_with('@')) {
            for package in fs::read_dir(&first)? {
                let package = package?;
                let routes = package.path().join("dist/routes");
                if routes.join("contracts.js").is_file() {
                    matches.push(routes);
                }
            }
        } else {
            let routes = first.join("dist/routes");
            if routes.join("contracts.js").is_file() {
                matches.push(routes);
            }
        }
    }
    match matches.as_slice() {
        [routes] => Ok(routes.clone()),
        [] => bail!("missing installed Factory route contracts under {}", modules.display()),
        _ => bail!("multiple installed route contract packages under {}", modules.display()),
    }
}

fn generated(app: &Path, extras: &Path) -> Result<String> {
    let routes = app.join("node_modules");
    let routes = locate_factory_routes(&routes)?;
    let contracts_path = routes.join("contracts.js");
    if !contracts_path.is_file() {
        bail!(
            "missing shipped Factory contracts: {}",
            contracts_path.display()
        );
    }
    let contract = Regex::new(
        r#"(?m)^\s*([A-Za-z_$][\w$]*):\s*\{\s*\n\s*method:\s*"([A-Z]+)",\s*\n\s*path:\s*"([^"]+)""#,
    )?;
    let mut order: Vec<String> = Vec::new();
    let mut definitions: HashMap<String, (String, String)> = HashMap::new();
    for captures in contract.captures_iter(&fs::read_to_string(&contracts_path)?) {
        let name = captures[1].to_string();
        if !definitions.contains_key(&name) {
            order.push(name.clone());
        }
        definitions.insert(
            name,
            (captures[2].to_string(), normalize_path(&captures[3])?),
        );
    }
    let reference = Regex::new(r"\b(?:FACTORY_ROUTE_CONTRACTS|contracts)\.([A-Za-z_$][\w$]*)\b")?;
    let mut registered: BTreeSet<String> = BTreeSet::new();
    for entry in fs::read_dir(&routes)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "js")
            && path.file_name().is_some_and(|name| name != "contracts.js")
        {
            for captures in reference.captures_iter(&fs::read_to_string(&path)?) {
                registered.insert(captures[1].to_string());
            }
        }
    }
    registered.remove("js");
    registered.remove("ts");
    let unknown: Vec<&str> = registered
        .iter()
        .filter(|name| !definitions.contains_key(*name))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        bail!(
            "route modules reference unknown contract(s): {}",
            unknown.join(", ")
        );
    }

    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for name in &order {
        if registered.contains(name) {
            let (method, path) = &definitions[name];
            add(&mut grouped, &mut index, path, method);
        }
    }
    for (method, path) in extra_routes(extras)? {
        add(&mut grouped, &mut index, &path, &method);
    }

    let mut out = String::from("&[\n");
    for (path, methods) in grouped {
        let listed: Vec<String> = methods
            .iter()
            .map(|method| format!("\"{method}\""))
            .collect();
        out.push_str(&format!(
            "    Route {{\n        path: \"{path}\",\n        methods: &[{}],\n    }},\n",
            listed.join(", ")
        ));
    }
    out.push_str("]\n");
    Ok(out)
}

fn main() -> ExitCode {
    let mut app: Option<PathBuf> = None;
    let mut check = false;
    let mut parity = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../parity");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--parity-dir" => match args.next() {
                Some(dir) => parity = PathBuf::from(dir),
                None => return usage(),
            },
            other if app.is_none() && !other.starts_with("--") => app = Some(PathBuf::from(other)),
            _ => return usage(),
        }
    }
    let Some(app) = app else { return usage() };
    let output = parity.join(OUTPUT_NAME);
    let content = match app
        .canonicalize()
        .map_err(anyhow::Error::from)
        .and_then(|app| generated(&app, &parity.join(EXTRAS_NAME)))
    {
        Ok(content) => content,
        Err(error) => {
            eprintln!("{error:#}");
            return ExitCode::from(2);
        }
    };
    if check {
        if fs::read_to_string(&output).ok().as_deref() != Some(content.as_str()) {
            eprintln!("stale generated route table: {}", output.display());
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    match fs::write(&output, content) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}: {error}", output.display());
            ExitCode::from(2)
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: generate-factory-request-gate-routes <app> [--check] [--parity-dir <dir>]");
    ExitCode::from(2)
}
