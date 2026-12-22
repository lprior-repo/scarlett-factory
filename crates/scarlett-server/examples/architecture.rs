//! From the repository root: cargo run -p scarlett-server --example architecture -- [baseline checkout]
use anyhow::{Result, ensure};
use regex::Regex;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{env, fs};
use toml::Table;

const APP_PACKAGES: [&str; 4] = [
    "crates/scarlett-core",
    "crates/scarlett-runtime",
    "crates/scarlett-server",
    "crates/scarlett-web",
];

fn manifest(root: &Path) -> Result<Table> {
    Ok(fs::read_to_string(root.join("Cargo.toml"))?.parse()?)
}

fn dependency_values<'a>(
    section: Option<&'a toml::Value>,
) -> impl Iterator<Item = (&'a String, &'a toml::Value)> {
    section
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
}

fn production_dependencies(config: &Table) -> Vec<(&String, &toml::Value)> {
    let mut found = Vec::new();
    for section in ["dependencies", "build-dependencies"] {
        found.extend(dependency_values(config.get(section)));
    }
    if let Some(targets) = config.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            for section in ["dependencies", "build-dependencies"] {
                found.extend(dependency_values(target.get(section)));
            }
        }
    }
    found
}

fn packages(root: &Path, workspace: bool) -> Result<BTreeMap<PathBuf, Table>> {
    let workspace_config = workspace.then(|| manifest(root)).transpose()?;
    let mut app = BTreeMap::new();
    let mut pending = if workspace {
        ["crates/scarlett-server", "crates/scarlett-web"]
    } else {
        ["rust/app", "rust/web"]
    }
    .map(|dir| root.join(dir))
    .to_vec();
    while let Some(dir) = pending.pop() {
        if app.contains_key(&dir) {
            continue;
        }
        let config = manifest(&dir)?;
        for (key, declared) in production_dependencies(&config) {
            let inherited = declared.get("workspace").and_then(toml::Value::as_bool) == Some(true);
            let dep = if inherited {
                workspace_config
                    .as_ref()
                    .and_then(|config| config.get("workspace"))
                    .and_then(|workspace| workspace.get("dependencies"))
                    .and_then(|dependencies| dependencies.get(key))
                    .ok_or_else(|| anyhow::anyhow!("missing workspace dependency {key}"))?
            } else {
                declared
            };
            if let Some(path) = dep.get("path").and_then(toml::Value::as_str) {
                let base = if inherited { root } else { &dir };
                pending.push(base.join(path).canonicalize()?);
            }
        }
        app.insert(dir, config);
    }
    Ok(app)
}

fn crate_layout(root: &Path) -> Result<(BTreeSet<PathBuf>, usize)> {
    let base = root.join("crates");
    let mut pending = vec![base];
    let mut manifests = BTreeSet::new();
    let mut locks = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !matches!(
                    entry.file_name().to_str(),
                    Some(
                        "target"
                            | "proof"
                            | "proofs"
                            | ".git"
                            | ".lake"
                            | ".moon"
                            | "node_modules"
                            | "dist"
                            | ".venv"
                    )
                ) {
                    pending.push(path);
                }
            } else if kind.is_file() {
                match entry.file_name().to_str() {
                    Some("Cargo.toml") => {
                        manifests.insert(
                            path.parent()
                                .ok_or_else(|| anyhow::anyhow!("manifest has no parent"))?
                                .to_path_buf(),
                        );
                    }
                    Some("Cargo.lock") => locks += 1,
                    _ => {}
                }
            }
        }
    }
    Ok((manifests, locks))
}

fn production_source(text: &str) -> &str {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("#[cfg(test)]") {
            return &text[..offset];
        }
        offset += line.len();
    }
    text
}
fn is_legacy_input(path: &Path) -> bool {
    let parts: Vec<_> = path
        .components()
        .filter_map(|part| part.as_os_str().to_str())
        .collect();
    parts.iter().enumerate().any(|(index, part)| {
        *part == "parity"
            || matches!(*part, "runtime-assets" | "runtime_assets")
            || (*part == "runtime" && parts.get(index + 1) == Some(&"assets"))
    })
}

fn is_forbidden_include(path: &Path) -> bool {
    let parts: Vec<_> = path
        .components()
        .filter_map(|part| part.as_os_str().to_str())
        .collect();
    let runtime_asset = parts.iter().enumerate().any(|(index, part)| {
        matches!(*part, "runtime-assets" | "runtime_assets")
            || (*part == "runtime" && parts.get(index + 1) == Some(&"assets"))
    });
    let parity_source =
        path.extension().is_some_and(|extension| extension == "rs") && parts.contains(&"parity");
    runtime_asset || parity_source
}

fn is_test_source(path: &Path, stem: &str, dedicated: &Regex) -> bool {
    dedicated.is_match(stem)
        || path.iter().any(|part| {
            matches!(
                part.to_str(),
                Some(
                    "tests"
                        | "examples"
                        | "benches"
                        | "factory-mounted-contracts"
                        | "fake-provider"
                )
            )
        })
}

fn is_parity_test_source(path: &Path) -> bool {
    let Ok(path) = path.strip_prefix("verification/legacy-rust/parity") else {
        return false;
    };
    matches!(
        path.to_str(),
        Some(
            "gitlab-issue-read-fixture.rs"
                | "gitlab-projects-fixture.rs"
                | "provider-check-fixture.rs"
                | "platform-connect-fixture.rs"
                | "gitlab-status-fixture.rs"
                | "gitlab-merge-request-read-fixture.rs"
                | "ui-native-only-driver.rs"
                | "ui-native-only-report.rs"
                | "fake-provider/src/main.rs"
        )
    )
}

fn is_legacy_package(name: &str) -> bool {
    name.split(['-', '_']).any(|part| part == "parity")
        || name.contains("runtime") && name.contains("assets")
}

fn audit(root: &Path, app: &BTreeMap<PathBuf, Table>) -> Result<()> {
    let workspace_config = manifest(root)?;
    let members = workspace_config["workspace"]["members"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing workspace members"))?;
    let expected: BTreeSet<_> = APP_PACKAGES.into_iter().collect();
    let actual: BTreeSet<_> = members
        .iter()
        .map(|member| {
            member
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("workspace member is not a path"))
        })
        .collect::<Result<_>>()?;
    ensure!(
        actual == expected && members.len() == expected.len() && app.len() == expected.len(),
        "unexpected application packages: {members:?}"
    );
    let (crate_manifests, crate_locks) = crate_layout(root)?;
    let expected_paths: BTreeSet<_> = APP_PACKAGES
        .into_iter()
        .map(|path| root.join(path))
        .collect();
    ensure!(
        crate_manifests == expected_paths,
        "unexpected application manifests: {crate_manifests:?}"
    );
    ensure!(
        crate_locks == 0,
        "unexpected application lockfile under crates/"
    );

    for (name, edges) in [
        ("core", &[][..]),
        ("runtime", &["core"][..]),
        ("server", &["core", "runtime"][..]),
        ("web", &["core"][..]),
    ] {
        let package = format!("scarlett-{name}");
        let path = format!("crates/{package}");
        let config = app
            .get(&root.join(&path))
            .ok_or_else(|| anyhow::anyhow!("unreachable {package}"))?;
        ensure!(
            config["package"]["name"].as_str() == Some(&package),
            "incorrect package name: {path}"
        );
        let mut local = BTreeSet::new();
        for (key, declared) in production_dependencies(config) {
            let dep = if declared.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                workspace_config["workspace"]["dependencies"]
                    .get(key)
                    .ok_or_else(|| anyhow::anyhow!("missing workspace dependency {key}"))?
            } else {
                declared
            };
            let id = dep
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            if dep.get("path").is_some() {
                local.insert(id);
            }
        }
        ensure!(
            local
                .iter()
                .copied()
                .eq(edges.iter().map(|edge| format!("scarlett-{edge}"))),
            "unexpected {package} dependencies: {local:?}"
        );
        for (key, declared) in production_dependencies(config) {
            let dep = if declared.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                workspace_config["workspace"]["dependencies"]
                    .get(key)
                    .ok_or_else(|| anyhow::anyhow!("missing workspace dependency {key}"))?
            } else {
                declared
            };
            let dep_path = dep.get("path").and_then(toml::Value::as_str);
            let package_name = dep
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            ensure!(
                !is_legacy_input(Path::new(package_name)) && !is_legacy_package(package_name),
                "production dependency {} uses legacy package name",
                key
            );
            ensure!(
                name != "core" || package_name != "chrono" || key == "chrono",
                "core aliases chrono dependency as {key}"
            );
            ensure!(
                name != "core"
                    || !matches!(
                        package_name,
                        "tokio"
                            | "axum"
                            | "reqwest"
                            | "sqlx"
                            | "postgres"
                            | "rand"
                            | "getrandom"
                            | "uuid"
                    ),
                "core depends on {package_name}"
            );
            let Some(dep_path) = dep_path else {
                continue;
            };
            ensure!(
                !is_legacy_input(Path::new(dep_path)),
                "production dependency {} uses legacy path {}",
                key,
                dep_path
            );
            let dependency_root =
                if declared.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                    root.to_path_buf()
                } else {
                    root.join(&path)
                };
            let resolved = dependency_root.join(dep_path).canonicalize()?;
            if let Ok(relative) = resolved.strip_prefix(root) {
                ensure!(
                    !is_legacy_input(relative),
                    "production dependency {} uses legacy input {}",
                    key,
                    relative.display()
                );
            }
        }
    }
    Ok(())
}

fn measure(root: &Path, check: bool) -> Result<serde_json::Value> {
    let root = root.canonicalize()?;
    let workspace = root.join("Cargo.toml").is_file();
    let app = packages(&root, workspace)?;
    let mut locks = usize::from(root.join("Cargo.lock").is_file())
        + app
            .keys()
            .filter(|p| p.join("Cargo.lock").is_file())
            .count();
    if check {
        ensure!(
            workspace && root.join("Cargo.lock").is_file(),
            "expected one application lockfile"
        );
        audit(&root, &app)?;
    } else if workspace {
        let (_, crate_locks) = crate_layout(&root)?;
        locks = usize::from(root.join("Cargo.lock").is_file()) + crate_locks;
    }
    let dedicated = Regex::new(r"(^|[-_])tests?($|[-_])")?;
    let effects = Regex::new(
        r"(?x)(?:\bstd\s*::\s*(?:fs|io|net|env|process|thread)\b|\bstd\s*::\s*time\s*::\s*(?:SystemTime|Instant)\b|\b(?:tokio|sqlx|reqwest|axum|rand|getrandom)\s*(?:::|\bas\b)|\bchrono\s*::[^;\n]*\bLocal\b|\b(?:SystemTime|Instant|Utc|Local)\s*::\s*now\s*\(|\bUuid\s*::\s*new_v4\s*\()",
    )?;
    let effect_imports = Regex::new(
        r"(?s)\buse\s+[^;]*(?:\bstd\s+as\b|\bstd\s*::\s*\*|\bstd\s*::\s*time\s*::\s*\*|\bstd\s*::\s*time\s+as\b|\bstd\s*::\s*time\s*::[^;]*(?:\bSystemTime\b|\bInstant\b)|\bstd\s*::[^;]*(?:\b(?:fs|io|net|env|process|thread)\b)|\bstd\s*::[^;]*\b(?:fs|io|net|env|process|thread)\s+as\b|\bstd\s*::?\s*\{[^;]*(?:\b(?:fs|io|net|env|process|thread|SystemTime|Instant)\b|\btime\s+as\b|\bself\s+as\b|\*)|\bchrono\s+as\b|\bchrono\s*::\s*\*|\bchrono\s*::[^;]*\b(?:Local|prelude)\b|\bchrono\s*::[^;]*\boffset\b|\bchrono\s*::?\s*\{[^;]*(?:\bLocal\b|\bprelude\b|\boffset\b|\bself\s+as\b|\*)|\bchrono\s*::[^;]*\bUtc\s+as\b|\bchrono\s*::?\s*\{[^;]*\bUtc\s+as\b|\b(?:tokio|sqlx|reqwest|axum|rand|getrandom)\b|\buuid\s*::[^;]*\bUuid\b|\buuid\s+as\b|\bUuid\s+as\b)[^;]*;",
    )?;
    let include = Regex::new(
        r##"(?s)(?:#\[\s*path\s*=|include(?:_str|_bytes)?!\s*\()\s*(?:"([^"]+)"|r[#]*"([^"]+)"[#]*)"##,
    )?;
    let mut queue = vec![root.clone()];
    let (mut rust, mut application, mut parity, mut parity_test, mut parity_production) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    while let Some(dir) = queue.pop() {
        for file in fs::read_dir(dir)? {
            let file = file?;
            let path = file.path();
            let kind = file.file_type()?;
            if kind.is_dir() {
                let parity_subtree = path
                    .strip_prefix(&root)
                    .is_ok_and(|relative| relative.starts_with(Path::new("verification/legacy-rust/parity")));
                if !matches!(
                    file.file_name().to_str(),
                    Some(
                        "target"
                            | "proof"
                            | "proofs"
                            | ".git"
                            | ".lake"
                            | ".moon"
                            | "node_modules"
                            | "dist"
                            | ".venv"
                    )
                ) || parity_subtree
                    && matches!(file.file_name().to_str(), Some("proof" | "proofs"))
                {
                    queue.push(path);
                }
                continue;
            }
            if !kind.is_file() || path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let relative = path.strip_prefix(&root)?;
            if relative
                .iter()
                .any(|part| matches!(part.to_str(), Some("target")))
            {
                continue;
            }
            let text = fs::read_to_string(&path)?;
            if !relative.starts_with(Path::new("verification/legacy-rust/parity"))
                && relative
                    .iter()
                    .any(|part| matches!(part.to_str(), Some("proof" | "proofs")))
            {
                continue;
            }
            let count = text.lines().count();
            rust += count;
            let parity_source = relative.starts_with(Path::new("verification/legacy-rust/parity"));
            if parity_source {
                parity += count;
                if is_parity_test_source(&relative) {
                    parity_test += count;
                } else {
                    parity_production += count;
                }
                ensure!(
                    !check || is_parity_test_source(&relative),
                    "remaining parity production module: {}",
                    relative.display()
                );
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let test_source = is_test_source(&relative, stem, &dedicated);
            if !path.ancestors().any(|p| app.contains_key(p)) {
                continue;
            }
            if !test_source {
                application += count;
            }
            if check {
                let production = production_source(&text);
                if relative.starts_with("crates/scarlett-core/src") {
                    ensure!(
                        test_source || !effect_imports.is_match(production),
                        "effect import in {}",
                        relative.display()
                    );
                    for (i, line) in production.lines().enumerate() {
                        if test_source || line.trim_start().starts_with("//") {
                            continue;
                        }
                        ensure!(
                            !effects.is_match(line),
                            "effect in {}:{}",
                            relative.display(),
                            i + 1
                        );
                    }
                }
                for captures in include.captures_iter(production) {
                    let included = captures
                        .get(1)
                        .or_else(|| captures.get(2))
                        .ok_or_else(|| anyhow::anyhow!("missing include path"))?
                        .as_str();
                    let resolved = path
                        .parent()
                        .ok_or_else(|| anyhow::anyhow!("source has no parent"))?
                        .join(included)
                        .canonicalize()?;
                    if !is_forbidden_include(&resolved) {
                        continue;
                    }
                    let relative_target = resolved.strip_prefix(&root)?;
                    if relative_target.starts_with(Path::new("verification/legacy-rust/parity"))
                        && relative_target
                            .extension()
                            .is_some_and(|extension| extension == "rs")
                    {
                        ensure!(
                            is_parity_test_source(relative_target),
                            "source {} imports parity production module {}",
                            relative.display(),
                            relative_target.display()
                        );
                    }
                    anyhow::ensure!(
                        test_source,
                        "production source {} includes legacy input {}",
                        relative.display(),
                        relative_target.display()
                    );
                }
            }
        }
    }
    if workspace {
        let (_, crate_locks) = crate_layout(&root)?;
        locks = usize::from(root.join("Cargo.lock").is_file()) + crate_locks;
        if check {
            ensure!(
                locks == 1,
                "expected one application lockfile, found {locks}"
            );
        }
    }
    Ok(json!({
        "packages": app.len(),
        "locks": locks,
        "rust": rust,
        "application": application,
        "parity": parity,
        "parity_test": parity_test,
        "parity_production": parity_production,
    }))
}

fn main() -> Result<()> {
    if let Some(before) = env::args_os().nth(1) {
        println!("before {}", measure(Path::new(&before), false)?);
    }
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    println!("after {}", measure(&workspace_root, true)?);
    Ok(())
}
