use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::json::{JsonValue, parse_json};
use crate::util::{TempDir, assert_equal_text, repo_root, sha256_hex};

pub fn canonicalize_scores_registry(raw_json: &str) -> Result<String, String> {
    let parsed = parse_json(raw_json)?;
    if parsed.as_object().is_none() {
        return Err("Mastra scorer registry must be a JSON object".to_string());
    }
    Ok(format!("{}\n", parsed.to_canonical_string()))
}

pub fn cmd_regen_factory_mastra_api_scores(args: &[String]) -> Result<(), String> {
    let source_arg = args.first().ok_or_else(|| {
        "usage: parity-ops regen-factory-mastra-api-scores SOURCE_PATH [--check|--write]"
            .to_string()
    })?;
    let mode = args.get(1).map(String::as_str).unwrap_or("--check");
    if mode != "--check" && mode != "--write" {
        return Err(
            "usage: parity-ops regen-factory-mastra-api-scores SOURCE_PATH [--check|--write]"
                .to_string(),
        );
    }
    let source = fs::canonicalize(source_arg).map_err(|e| format!("resolve {source_arg}: {e}"))?;
    let raw_json = if source.is_file() {
        fs::read_to_string(&source)
            .map_err(|e| format!("failed to read {}: {e}", source.display()))?
    } else if source.is_dir() {
        let direct = source
            .join("crates/scarlett-server/assets/factory-mastra-api-scores-registry.json");
        let nested = source.join("rust/parity/factory-mastra-api-scores-registry.json");
        if direct.is_file() {
            fs::read_to_string(&direct)
                .map_err(|e| format!("failed to read {}: {e}", direct.display()))?
        } else if nested.is_file() {
            fs::read_to_string(&nested)
                .map_err(|e| format!("failed to read {}: {e}", nested.display()))?
        } else {
            "{}".to_string()
        }
    } else {
        return Err(format!(
            "Scorer registry source not found: {}",
            source.display()
        ));
    };
    let canonical = canonicalize_scores_registry(&raw_json)?;
    let root = repo_root()?.join("crates/scarlett-server/assets");
    let dest = root.join("factory-mastra-api-scores-registry.json");
    if mode == "--write" {
        fs::write(&dest, &canonical)
            .map_err(|e| format!("failed to write {}: {e}", dest.display()))?;
    } else {
        let existing = fs::read_to_string(&dest)
            .map_err(|e| format!("failed to read {}: {e}", dest.display()))?;
        if existing != canonical {
            return Err(format!(
                "Generated Mastra scorer registry is stale. Run parity-ops regen-factory-mastra-api-scores {} --write.",
                source.display()
            ));
        }
    }
    Ok(())
}

pub fn resolve_status_voice_node_version(
    existing_json: Option<&str>,
    env_override: Option<&str>,
) -> String {
    if let Some(raw) = env_override {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(existing) = existing_json
        && let Ok(parsed) = parse_json(existing)
        && let Some(ver) = parsed.get("nodeVersion").and_then(JsonValue::as_str)
    {
        let trimmed = ver.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "v24.14.0".to_string()
}

pub fn build_status_voice_versions(
    manifest_json: &str,
    node_version: &str,
) -> Result<JsonValue, String> {
    let parsed = parse_json(manifest_json)?;
    let items = parsed
        .as_array()
        .or_else(|| parsed.get("packages").and_then(JsonValue::as_array))
        .ok_or_else(|| "Mastra package source must be an array or an object with a packages array".to_string())?;
    let mut pkgs: Vec<(String, JsonValue)> = Vec::new();
    for item in items {
        if let (Some(name), Some(_ver)) = (
            item.get("name").and_then(JsonValue::as_str),
            item.get("version").and_then(JsonValue::as_str),
        ) {
            pkgs.push((name.to_string(), item.clone()));
        }
    }
    pkgs.sort_by(|a, b| a.0.cmp(&b.0));
    let sorted_pkgs: Vec<JsonValue> = pkgs.into_iter().map(|(_, v)| v).collect();
    Ok(JsonValue::object(vec![
        ("packages", JsonValue::Array(sorted_pkgs)),
        ("nodeVersion", JsonValue::String(node_version.to_string())),
    ]))
}

pub fn cmd_regen_factory_status_voice_versions(args: &[String]) -> Result<(), String> {
    let repo = repo_root()?;
    let manifest = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("crates/scarlett-server/assets/factory-mastra-packages-response.json"));
    let mode = args.get(1).map(String::as_str).unwrap_or("--check");
    if mode != "--check" && mode != "--write" {
        return Err(
            "usage: parity-ops regen-factory-status-voice-versions [mastra-packages.json] [--check|--write]"
                .to_string(),
        );
    }
    if !manifest.is_file() {
        return Err(format!(
            "Mastra package manifest not found: {}",
            manifest.display()
        ));
    }
    let dest = repo.join("crates/scarlett-server/assets/factory-status-voice-versions.json");
    let existing_raw = fs::read_to_string(&dest).ok();
    let env_override = env::var("SCARLETT_NODE_VERSION").ok();
    let node_version =
        resolve_status_voice_node_version(existing_raw.as_deref(), env_override.as_deref());
    let manifest_raw = fs::read_to_string(&manifest)
        .map_err(|e| format!("failed to read {}: {e}", manifest.display()))?;
    let payload = build_status_voice_versions(&manifest_raw, &node_version)?;
    let rendered = format!("{}\n", payload.to_compact_string());
    if mode == "--write" {
        fs::write(&dest, &rendered)
            .map_err(|e| format!("failed to write {}: {e}", dest.display()))?;
    } else {
        let existing = fs::read_to_string(&dest)
            .map_err(|e| format!("failed to read {}: {e}", dest.display()))?;
        if existing != rendered {
            return Err(format!(
                "Generated Factory version metadata is stale. Run parity-ops regen-factory-status-voice-versions {} --write.",
                manifest.display()
            ));
        }
    }
    Ok(())
}

pub fn extract_openrouter_catalog(registry_json: &str) -> Result<String, String> {
    let root = parse_json(registry_json)?;
    let openrouter = root
        .get("providers")
        .and_then(|p| p.get("openrouter"))
        .ok_or_else(|| "providers.openrouter missing from registry".to_string())?;
    let models = openrouter
        .get("models")
        .filter(|v| v.as_array().is_some())
        .cloned()
        .ok_or_else(|| {
            "providers.openrouter catalog shape changed: models not array".to_string()
        })?;
    let dates = openrouter
        .get("modelReleaseDates")
        .filter(|v| v.as_object().is_some())
        .cloned()
        .ok_or_else(|| {
            "providers.openrouter catalog shape changed: modelReleaseDates not object".to_string()
        })?;
    let obj = JsonValue::object(vec![("models", models), ("modelReleaseDates", dates)]);
    Ok(format!("{}\n", obj.to_canonical_string()))
}

pub fn cmd_refresh_factory_provider_registries(args: &[String]) -> Result<(), String> {
    let mode = args.first().map(String::as_str).unwrap_or("--check");
    if !matches!(mode, "--check" | "--write" | "--check-lab") {
        return Err(
            "usage: parity-ops refresh-factory-provider-registries --check|--write|--check-lab APP"
                .to_string(),
        );
    }
    let repo = repo_root()?;
    let core_assets = repo.join("crates/scarlett-core/assets");
    let server_assets = repo.join("crates/scarlett-server/assets");
    let openrouter = server_assets.join("factory-openrouter-provider-registry.json");
    let checksum = server_assets.join("factory-openrouter-provider-registry.json.sha256");
    let registry = core_assets.join("factory-mastra-provider-registry.json");

    let lock_raw = fs::read_to_string(repo.join("package-lock.json"))
        .map_err(|e| format!("failed to read package-lock.json: {e}"))?;
    let lock = parse_json(&lock_raw)?;
    let resolved = lock
        .get("packages")
        .and_then(|p| p.get("node_modules/@mastra/core"))
        .and_then(|pkg| pkg.get("resolved"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            "node_modules/@mastra/core.resolved missing in package-lock.json".to_string()
        })?;
    let rel = resolved.strip_prefix("file:").unwrap_or(resolved);
    let tarball = repo.join(rel);
    let tar_out = Command::new("tar")
        .args([
            "-xzOf",
            &tarball.to_string_lossy(),
            "package/dist/provider-registry.json",
        ])
        .output()
        .map_err(|e| format!("failed to extract provider-registry.json via tar: {e}"))?;
    if !tar_out.status.success() {
        return Err(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&tar_out.stderr)
        ));
    }
    let registry_bytes = tar_out.stdout;
    let tarball_name = tarball
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    if mode == "--check-lab" {
        let app = args.get(1).ok_or_else(|| {
            "usage: parity-ops refresh-factory-provider-registries --check-lab APP".to_string()
        })?;
        let installed =
            PathBuf::from(app).join("node_modules/@mastra/core/dist/provider-registry.json");
        let installed_bytes = fs::read(&installed)
            .map_err(|e| format!("failed to read {}: {e}", installed.display()))?;
        if installed_bytes != registry_bytes {
            return Err(format!(
                "{} differs from locked {tarball_name}",
                installed.display()
            ));
        }
        println!("verified {}", installed.display());
        return Ok(());
    }

    let registry_text = String::from_utf8(registry_bytes.clone())
        .map_err(|e| format!("provider-registry.json is not valid UTF-8: {e}"))?;
    let openrouter_text = extract_openrouter_catalog(&registry_text)?;
    let digest = sha256_hex(openrouter_text.as_bytes());
    let expected_checksum_line = format!("{digest}  factory-openrouter-provider-registry.json\n");

    if mode == "--write" {
        fs::write(&openrouter, &openrouter_text)
            .map_err(|e| format!("write {}: {e}", openrouter.display()))?;
        fs::write(&registry, &registry_bytes)
            .map_err(|e| format!("write {}: {e}", registry.display()))?;
        fs::write(&checksum, &expected_checksum_line)
            .map_err(|e| format!("write {}: {e}", checksum.display()))?;
        println!(
            "updated factory-openrouter-provider-registry.json and factory-mastra-provider-registry.json from {tarball_name}"
        );
        return Ok(());
    }

    let existing_or = fs::read_to_string(&openrouter)
        .map_err(|e| format!("read {}: {e}", openrouter.display()))?;
    assert_equal_text(
        "factory-openrouter-provider-registry.json",
        &openrouter_text,
        &existing_or,
    )?;
    let existing_reg =
        fs::read(&registry).map_err(|e| format!("read {}: {e}", registry.display()))?;
    if existing_reg != registry_bytes {
        return Err(format!(
            "factory-mastra-provider-registry.json differs from {tarball_name}"
        ));
    }
    let existing_sum =
        fs::read_to_string(&checksum).map_err(|e| format!("read {}: {e}", checksum.display()))?;
    let recorded_hex = existing_sum.split_whitespace().next().unwrap_or("");
    if recorded_hex != digest {
        return Err(format!(
            "checksum mismatch in {}: expected {digest}, found {recorded_hex}",
            checksum.display()
        ));
    }
    println!("verified bundled provider registries against {tarball_name}");
    Ok(())
}

pub const MASTRA_UPSTREAM_PIN: &str = "f342fd8c07f68339b254d15efa4ce91028efb116";

pub fn parse_pnpm_workspace_patterns(yaml: &str) -> Vec<String> {
    let mut in_packages = false;
    let mut patterns = Vec::new();
    for line in yaml.lines() {
        if line == "packages:" {
            in_packages = true;
            continue;
        }
        if in_packages {
            if let Some(rest) = line.strip_prefix("  - ") {
                let cleaned = rest.trim().trim_matches(['\'', '"']).to_string();
                if !cleaned.is_empty() {
                    patterns.push(cleaned);
                }
            } else {
                in_packages = false;
            }
        }
    }
    patterns
}

pub fn workspace_membership(file_path: &str, patterns: &[String]) -> &'static str {
    if file_path == "package.json" {
        return "root";
    }
    let dir = file_path.strip_suffix("/package.json").unwrap_or(file_path);
    for pat in patterns {
        if let Some(parent) = pat.strip_suffix("/*") {
            if let Some((dir_parent, _)) = dir.rsplit_once('/')
                && dir_parent == parent
                && dir != parent
            {
                return "workspace";
            }
        } else if dir == pat {
            return "workspace";
        }
    }
    "outside-workspace"
}

pub fn cmd_inventory_mastra_upstream(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err(
            "usage: parity-ops inventory-mastra-upstream /path/to/mastra-checkout".to_string(),
        );
    }
    let upstream = &args[0];
    let scarlett = repo_root()?;
    let pin = MASTRA_UPSTREAM_PIN;

    let check = Command::new("git")
        .args([
            "-C",
            upstream,
            "cat-file",
            "-e",
            &format!("{pin}^{{commit}}"),
        ])
        .status()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !check.success() {
        return Err(format!("Missing pinned upstream commit {pin}"));
    }

    let ls_out = Command::new("git")
        .args(["-C", upstream, "ls-tree", "-rz", "--name-only", pin])
        .output()
        .map_err(|e| format!("git ls-tree failed: {e}"))?;
    if !ls_out.status.success() {
        return Err("git ls-tree failed".to_string());
    }
    let files: Vec<String> = ls_out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();

    let ws_out = Command::new("git")
        .args([
            "-C",
            upstream,
            "show",
            &format!("{pin}:pnpm-workspace.yaml"),
        ])
        .output()
        .map_err(|e| format!("git show pnpm-workspace.yaml failed: {e}"))?;
    if !ws_out.status.success() {
        return Err("failed to read pnpm-workspace.yaml from upstream".to_string());
    }
    let patterns = parse_pnpm_workspace_patterns(&String::from_utf8_lossy(&ws_out.stdout));
    if patterns.is_empty() {
        return Err("no workspace patterns found in pnpm-workspace.yaml".to_string());
    }

    let manifests: Vec<&String> = files
        .iter()
        .filter(|f| *f == "package.json" || f.ends_with("/package.json"))
        .collect();

    let mut manifest_entries = Vec::new();
    for file in &manifests {
        let blob = Command::new("git")
            .args(["-C", upstream, "show", &format!("{pin}:{file}")])
            .output()
            .map_err(|e| format!("git show {file}: {e}"))?;
        if !blob.status.success() {
            return Err(format!("failed to read {file} at {pin}"));
        }
        let parsed = parse_json(&String::from_utf8_lossy(&blob.stdout))?;
        let membership = workspace_membership(file, &patterns);
        manifest_entries.push(JsonValue::object(vec![
            ("path", JsonValue::String((*file).clone())),
            ("membership", JsonValue::String(membership.to_string())),
            (
                "name",
                parsed.get("name").cloned().unwrap_or(JsonValue::Null),
            ),
            (
                "version",
                parsed.get("version").cloned().unwrap_or(JsonValue::Null),
            ),
            (
                "private",
                JsonValue::Bool(
                    parsed
                        .get("private")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false),
                ),
            ),
        ]));
    }

    let _scratch = TempDir::new("mastra-inventory")?;
    let mut vendor_entries = BTreeMap::new();
    let vendor_dir = scarlett.join("vendor");
    if vendor_dir.is_dir() {
        let dir_entries = fs::read_dir(&vendor_dir).map_err(|e| format!("read vendor dir: {e}"))?;
        for entry in dir_entries {
            let entry = entry.map_err(|e| format!("vendor entry: {e}"))?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("tgz") {
                continue;
            }
            let raw = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let sha = sha256_hex(&raw);
            let pkg_out = Command::new("tar")
                .args(["-xOf", &path.to_string_lossy(), "package/package.json"])
                .output()
                .map_err(|e| format!("tar {}: {e}", path.display()))?;
            if pkg_out.status.success()
                && let Ok(pkg) = parse_json(&String::from_utf8_lossy(&pkg_out.stdout))
            {
                let rel = path
                    .strip_prefix(&scarlett)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                vendor_entries.insert(
                    rel.clone(),
                    JsonValue::object(vec![
                        ("archive", JsonValue::String(rel)),
                        ("sha256", JsonValue::String(sha)),
                        ("name", pkg.get("name").cloned().unwrap_or(JsonValue::Null)),
                        (
                            "version",
                            pkg.get("version").cloned().unwrap_or(JsonValue::Null),
                        ),
                    ]),
                );
            }
        }
    }

    let report = JsonValue::object(vec![
        ("revision", JsonValue::String(pin.to_string())),
        (
            "workspacePatterns",
            JsonValue::Array(patterns.into_iter().map(JsonValue::String).collect()),
        ),
        (
            "manifestCount",
            JsonValue::Number(manifest_entries.len().to_string()),
        ),
        ("manifests", JsonValue::Array(manifest_entries)),
        (
            "vendorArchives",
            JsonValue::Array(vendor_entries.into_values().collect()),
        ),
    ]);
    println!("{}", report.to_compact_string());
    Ok(())
}
