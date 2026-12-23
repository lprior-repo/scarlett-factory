use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json;
use crate::repo::locate_repo_root;

pub const UNITS: [&str; 3] = [
    "scarlett-native.service",
    "scarlett-native-velvet-feeder.service",
    "scarlett-native-velvet-merge.service",
];

const BUILD_MANIFESTS: [&str; 3] = [
    "crates/scarlett-server/Cargo.toml",
    "verification/legacy-rust/velvet-feeder-rs/Cargo.toml",
    "verification/legacy-rust/velvet-merge-rs/Cargo.toml",
];

const BIN_MAPPINGS: [(&str, &str); 3] = [
    ("dev", "scarlett-native"),
    ("velvet-feeder", "scarlett-velvet-feeder"),
    ("velvet-merge", "scarlett-velvet-merge"),
];

const RELEASE_BINS: [&str; 3] = [
    "scarlett-native",
    "scarlett-velvet-feeder",
    "scarlett-velvet-merge",
];

/// The independent verifier. Releases made before it shipped have neither file.
const VERIFIER_BIN: &str = "scarlett-verify";
const VERIFIER_UNIT: &str = "scarlett-native-verifier.service";
const VERIFIER_PRIVATE_KEY: &str = "verifier.pk8";
const VERIFIER_PUBLIC_KEY: &str = "verifier.pub";

const FLEET_CONTROL_MANIFEST: &str = "crates/scarlett-runtime/Cargo.toml";
const FLEET_CONTROL_BIN: &str = "scarlett-fleet-control";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    StageAndActivate,
    StageAndActivateWithFleetControl,
    StageOnly,
    StageOnlyWithFleetControl,
    Activate(PathBuf),
    Rollback,
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub repo_root: PathBuf,
    pub root: PathBuf,
    pub unit_dir: PathBuf,
    pub native_env: PathBuf,
    pub verifier_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl Paths {
    pub fn from_env(repo_root: PathBuf) -> Result<Self, String> {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| String::from("HOME environment variable is not set"))?;
        let home = PathBuf::from(home);
        Ok(Self {
            repo_root,
            root: home.join(".local").join("lib").join("scarlett-native"),
            unit_dir: home.join(".config").join("systemd").join("user"),
            native_env: home.join(".config").join("scarlett").join("native.env"),
            verifier_dir: home.join(".config").join("scarlett").join("verifier"),
            state_dir: home.join(".local").join("state").join("scarlett"),
        })
    }
}

pub fn parse_args(args: &[OsString]) -> Option<Action> {
    match args {
        [] => Some(Action::StageAndActivate),
        [flag] if flag == "--with-fleet-control" => Some(Action::StageAndActivateWithFleetControl),
        [flag] if flag == "--stage" => Some(Action::StageOnly),
        [stage, fleet] if stage == "--stage" && fleet == "--with-fleet-control" => {
            Some(Action::StageOnlyWithFleetControl)
        }
        [fleet, stage] if fleet == "--with-fleet-control" && stage == "--stage" => {
            Some(Action::StageOnlyWithFleetControl)
        }
        [flag] if flag == "--rollback" => Some(Action::Rollback),
        [flag, release] if flag == "--activate" => Some(Action::Activate(PathBuf::from(release))),
        _ => None,
    }
}

pub fn run_cli(program: &OsStr, args: &[OsString]) -> ExitCode {
    let action = match parse_args(args) {
        Some(action) => action,
        None => {
            let name = Path::new(program)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| String::from("install-native-user-service"));
            eprintln!("Usage: {name} [--with-fleet-control [--stage] | --stage | --activate RELEASE | --rollback]");
            return ExitCode::from(2);
        }
    };

    let repo_root = match locate_repo_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let paths = match Paths::from_env(repo_root) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    match execute(&paths, &action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

pub fn execute(paths: &Paths, action: &Action) -> Result<(), String> {
    if !matches!(action, Action::StageOnly | Action::StageOnlyWithFleetControl)
        && !paths.native_env.is_file()
    {
        return Err(format!(
            "Create {} from {}/deploy/native.env.example and set a dedicated database and encryption key.",
            paths.native_env.display(),
            paths.repo_root.display()
        ));
    }

    fs::create_dir_all(&paths.root)
        .map_err(|err| format!("Failed to create {}: {err}", paths.root.display()))?;
    let canonical_root = fs::canonicalize(&paths.root)
        .map_err(|err| format!("Failed to canonicalize {}: {err}", paths.root.display()))?;
    let paths = Paths {
        repo_root: paths.repo_root.clone(),
        root: canonical_root,
        unit_dir: paths.unit_dir.clone(),
        native_env: paths.native_env.clone(),
        verifier_dir: paths.verifier_dir.clone(),
        state_dir: paths.state_dir.clone(),
    };

    let staged = match action {
        Action::StageAndActivate => Some(stage(&paths)?),
        Action::StageAndActivateWithFleetControl => Some(stage_with_fleet_control(&paths, true)?),
        Action::StageOnly => {
            let _ = stage(&paths)?;
            return Ok(());
        }
        Action::StageOnlyWithFleetControl => {
            let _ = stage_with_fleet_control(&paths, true)?;
            return Ok(());
        }
        Action::Activate(_) | Action::Rollback => None,
    };

    activate(&paths, action, staged)?;
    Ok(())
}

pub fn is_valid_release_name(name: &OsStr) -> bool {
    let Some(text) = name.to_str() else {
        return false;
    };
    let Some(suffix) = text.strip_prefix("release.") else {
        return false;
    };
    suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn resolve_release(root: &Path, candidate: &Path) -> Result<PathBuf, String> {
    let path = fs::canonicalize(candidate).map_err(|_| String::from("Invalid release path"))?;
    let Some(parent) = path.parent() else {
        return Err(String::from("Invalid release path"));
    };
    let Some(name) = path.file_name() else {
        return Err(String::from("Invalid release path"));
    };
    if parent == root && is_valid_release_name(name) && path.is_dir() {
        Ok(path)
    } else {
        Err(String::from("Invalid release path"))
    }
}

fn random_alnum_suffix(len: usize) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut raw = vec![0u8; len];
    let filled = File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut raw))
        .is_ok();
    if !filled {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = u128::from(std::process::id());
        let mut seed = nanos ^ (pid << 64) ^ 0x9E37_79B9_7F4A_7C15_u128;
        for slot in &mut raw {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *slot = (seed & 0xFF) as u8;
        }
    }
    let mut out = String::with_capacity(len);
    for byte in raw {
        let idx = usize::from(byte) % ALPHABET.len();
        out.push(char::from(ALPHABET[idx]));
    }
    out
}

fn create_temp_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    for _ in 0..64 {
        let suffix = random_alnum_suffix(8);
        let candidate = parent.join(format!("{prefix}{suffix}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                set_mode(&candidate, 0o700)?;
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "Failed to create temporary directory {}: {err}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!(
        "Failed to allocate unique directory under {}",
        parent.display()
    ))
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|err| format!("Failed to chmod {}: {err}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;

    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &fs::Metadata) -> bool {
    true
}

fn install_file(src: &Path, dst: &Path, mode: u32) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create {}: {err}", parent.display()))?;
    }
    fs::copy(src, dst).map_err(|err| {
        format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            dst.display()
        )
    })?;
    set_mode(dst, mode)
}

struct DirCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl DirCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn extract_dx_client_path(stdout: &str) -> Option<PathBuf> {
    let mut found = None;
    for line in stdout.lines() {
        let Ok(outer) = json::parse(line) else {
            continue;
        };
        let Some(inner_str) = outer.get("json").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(inner) = json::parse(inner_str) else {
            continue;
        };
        let Some(path) = inner
            .get("BuildsFinished")
            .and_then(|v| v.get("client"))
            .and_then(|v| v.get("path"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        if !path.is_empty() {
            found = Some(PathBuf::from(path));
        }
    }
    found
}

fn is_loader_asset(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("scarlett-web-") else {
        return false;
    };
    let Some(hash) = rest.strip_suffix(".js") else {
        return false;
    };
    !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_wasm_asset(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("scarlett-web_bg-") else {
        return false;
    };
    let Some(hash) = rest.strip_suffix(".wasm") else {
        return false;
    };
    !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn extract_manifest_assets(manifest_text: &str) -> Result<Vec<String>, String> {
    let root = json::parse(manifest_text)
        .map_err(|err| format!("Failed to parse Dioxus .manifest.json: {err}"))?;
    let outer_groups = root
        .get("assets")
        .and_then(json::Value::values)
        .ok_or_else(|| String::from("Missing assets map in Dioxus .manifest.json"))?;
    let mut bundled = Vec::new();
    for group in outer_groups {
        let items = group
            .values()
            .ok_or_else(|| String::from("Invalid asset group in Dioxus .manifest.json"))?;
        for item in items {
            let path = item
                .get("bundled_path")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| String::from("Missing bundled_path in Dioxus .manifest.json"))?;
            bundled.push(path.to_string());
        }
    }
    if bundled.is_empty() {
        return Err(String::from(
            "Dioxus .manifest.json contains no bundled assets",
        ));
    }
    Ok(bundled)
}

fn stage_web_bundle(ui_dir: &Path, dest_ui_dir: &Path) -> Result<(), String> {
    let manifest_parent = ui_dir
        .parent()
        .ok_or_else(|| format!("Invalid Dioxus output directory {}", ui_dir.display()))?;
    let manifest_path = manifest_parent.join(".manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|err| format!("Failed to read {}: {err}", manifest_path.display()))?;
    let assets = extract_manifest_assets(&manifest_text)?;

    let loaders: Vec<&str> = assets
        .iter()
        .map(String::as_str)
        .filter(|a| is_loader_asset(a))
        .collect();
    if loaders.len() != 1 {
        return Err(String::from(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory.",
        ));
    }
    let loader = loaders[0];
    let wasms: Vec<&str> = assets
        .iter()
        .map(String::as_str)
        .filter(|a| is_wasm_asset(a))
        .collect();
    if wasms.len() != 1 {
        return Err(String::from(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory.",
        ));
    }
    let wasm = wasms[0];

    let index_path = ui_dir.join("index.html");
    let index_html = fs::read_to_string(&index_path).map_err(|_| {
        String::from(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory.",
        )
    })?;
    let loader_path = ui_dir.join("assets").join(loader);
    let loader_js = fs::read_to_string(&loader_path).map_err(|_| {
        String::from(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory.",
        )
    })?;

    let loader_ref = format!("/assets/{loader}");
    let wasm_ref = format!("/assets/{wasm}");
    if !index_html.contains(&loader_ref)
        || !loader_js.contains(&wasm_ref)
        || loader_js.contains("./snippets/")
    {
        return Err(String::from(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory.",
        ));
    }

    for asset in &assets {
        let asset_path = ui_dir.join("assets").join(asset);
        let valid = !asset.contains('/')
            && fs::metadata(&asset_path)
                .map(|m| m.is_file() && m.len() > 0)
                .unwrap_or(false);
        if !valid {
            return Err(format!("Missing or invalid bundled asset: {asset}"));
        }
    }

    install_file(&index_path, &dest_ui_dir.join("index.html"), 0o644)?;
    for asset in &assets {
        install_file(
            &ui_dir.join("assets").join(asset),
            &dest_ui_dir.join("assets").join(asset),
            0o644,
        )?;
    }
    Ok(())
}

fn build_web_ui(repo_root: &Path, dest_ui_dir: &Path) -> Result<(), String> {
    let web_dir = repo_root.join("crates").join("scarlett-web");
    let dx_bin = env::var_os("DX_BIN")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from("dx"));
    let output = Command::new(&dx_bin)
        .args([
            "build",
            "--platform",
            "web",
            "--release",
            "--locked",
            "--json-output",
        ])
        .current_dir(&web_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("Failed to invoke {:?} build: {err}", dx_bin))?;
    if !output.status.success() {
        return Err(format!(
            "{:?} build failed with status {}",
            dx_bin, output.status
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|err| format!("dx build output was not valid UTF-8: {err}"))?;
    let ui_dir = extract_dx_client_path(&stdout)
        .ok_or_else(|| String::from("dx build did not report BuildsFinished.client.path"))?;
    stage_web_bundle(&ui_dir, dest_ui_dir)
}

fn resolve_cargo_target_dir(repo_root: &Path) -> PathBuf {
    resolve_cargo_target_dir_from(repo_root, env::var_os("CARGO_TARGET_DIR"))
}

fn resolve_cargo_target_dir_from(repo_root: &Path, configured: Option<OsString>) -> PathBuf {
    match configured {
        Some(val) if !val.is_empty() => {
            let path = PathBuf::from(val);
            if path.is_absolute() {
                path
            } else {
                repo_root.join(path)
            }
        }
        _ => repo_root.join("target"),
    }
}

fn release_build_command(
    repo_root: &Path,
    cargo_target_dir: &Path,
    manifest_rel: &str,
) -> Result<Command, String> {
    let bin = if manifest_rel == BUILD_MANIFESTS[0] {
        Some("dev")
    } else if manifest_rel == FLEET_CONTROL_MANIFEST {
        Some(FLEET_CONTROL_BIN)
    } else {
        None
    };
    build_command(repo_root, cargo_target_dir, manifest_rel, bin)
}

fn build_command(
    repo_root: &Path,
    cargo_target_dir: &Path,
    manifest_rel: &str,
    bin: Option<&str>,
) -> Result<Command, String> {
    let manifest = repo_root.join(manifest_rel);
    if !manifest.is_file() {
        return Err(format!("Missing manifest {}", manifest.display()));
    }
    let mut command = Command::new("cargo");
    command
        .arg("build")
        .arg("--locked")
        .arg("--release")
        .arg("--manifest-path")
        .arg(manifest);
    if let Some(bin) = bin {
        command.arg("--bin").arg(bin);
    }
    command
        .current_dir(repo_root)
        .env("CARGO_TARGET_DIR", cargo_target_dir);
    Ok(command)
}

pub fn stage(paths: &Paths) -> Result<PathBuf, String> {
    stage_with_fleet_control(paths, false)
}

fn stage_with_fleet_control(paths: &Paths, fleet_control: bool) -> Result<PathBuf, String> {
    let cargo_target_dir = resolve_cargo_target_dir(&paths.repo_root);
    for manifest_rel in BUILD_MANIFESTS {
        let mut command = release_build_command(&paths.repo_root, &cargo_target_dir, manifest_rel)?;
        let status = command
            .status()
            .map_err(|err| format!("Failed to run cargo build for {manifest_rel}: {err}"))?;
        if !status.success() {
            return Err(format!(
                "cargo build failed for {manifest_rel} with status {status}"
            ));
        }
    }
    let status = build_command(
        &paths.repo_root,
        &cargo_target_dir,
        FLEET_CONTROL_MANIFEST,
        Some(VERIFIER_BIN),
    )?
    .status()
    .map_err(|err| format!("Failed to run cargo build for {VERIFIER_BIN}: {err}"))?;
    if !status.success() {
        return Err(format!(
            "cargo build failed for {VERIFIER_BIN} with status {status}"
        ));
    }
    if fleet_control {
        let mut command = release_build_command(
            &paths.repo_root,
            &cargo_target_dir,
            FLEET_CONTROL_MANIFEST,
        )?;
        let status = command.status().map_err(|err| {
            format!("Failed to run cargo build for {FLEET_CONTROL_MANIFEST}: {err}")
        })?;
        if !status.success() {
            return Err(format!(
                "cargo build failed for {FLEET_CONTROL_MANIFEST} with status {status}"
            ));
        }
    }

    let release = create_temp_dir(&paths.root, "release.")?;
    let mut guard = DirCleanupGuard::new(release.clone());

    build_web_ui(&paths.repo_root, &release.join("ui"))?;

    let release_target = cargo_target_dir.join("release");
    for (src_bin, dst_bin) in BIN_MAPPINGS {
        install_file(&release_target.join(src_bin), &release.join(dst_bin), 0o755)?;
    }
    install_file(
        &release_target.join(VERIFIER_BIN),
        &release.join(VERIFIER_BIN),
        0o755,
    )?;
    install_optional_fleet_control(&release_target, &release, fleet_control)?;

    let release_systemd = release.join("systemd");
    fs::create_dir(&release_systemd)
        .map_err(|err| format!("Failed to create {}: {err}", release_systemd.display()))?;
    for unit in UNITS.into_iter().chain([VERIFIER_UNIT]) {
        install_file(
            &paths.repo_root.join("deploy").join("systemd").join(unit),
            &release_systemd.join(unit),
            0o644,
        )?;
    }

    guard.disarm();
    println!("Staged release {}", release.display());
    Ok(release)
}

fn install_optional_fleet_control(
    release_target: &Path,
    release: &Path,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        install_file(
            &release_target.join(FLEET_CONTROL_BIN),
            &release.join(FLEET_CONTROL_BIN),
            0o755,
        )?;
    }
    Ok(())
}

fn validate_release(release: &Path) -> Result<(), String> {
    let fleet_control = release.join(FLEET_CONTROL_BIN);
    match fs::symlink_metadata(&fleet_control) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() || !is_executable(&meta) => {
            return Err(format!("Invalid executable {FLEET_CONTROL_BIN}"));
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("Failed to inspect {FLEET_CONTROL_BIN}: {err}")),
    }
    for bin in RELEASE_BINS {
        let path = release.join(bin);
        let ok = fs::symlink_metadata(&path)
            .map(|m| !m.file_type().is_symlink() && m.is_file() && is_executable(&m))
            .unwrap_or(false);
        if !ok {
            return Err(format!("Missing executable {bin}"));
        }
    }

    let ui_index = release.join("ui").join("index.html");
    let ui_ok = fs::metadata(&ui_index)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false);
    if !ui_ok {
        return Err(String::from("Missing release UI"));
    }

    let verifier = ships_verifier(release)?;
    for unit in UNITS.into_iter().chain(verifier.then_some(VERIFIER_UNIT)) {
        let path = release.join("systemd").join(unit);
        let ok = fs::symlink_metadata(&path)
            .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
            .unwrap_or(false);
        if !ok {
            return Err(format!("Missing unit {unit}"));
        }
    }

    Ok(())
}

/// Whether the release carries the verifier. An older release has neither the
/// binary nor the unit; one without the other is a damaged release.
fn ships_verifier(release: &Path) -> Result<bool, String> {
    let binary = fs::symlink_metadata(release.join(VERIFIER_BIN));
    let unit = fs::symlink_metadata(release.join("systemd").join(VERIFIER_UNIT));
    let absent = |result: &io::Result<fs::Metadata>| {
        matches!(result, Err(err) if err.kind() == io::ErrorKind::NotFound)
    };
    if absent(&binary) && absent(&unit) {
        return Ok(false);
    }
    match binary {
        Ok(meta) if meta.is_file() && is_executable(&meta) => Ok(true),
        _ => Err(format!("Missing executable {VERIFIER_BIN}")),
    }
}

fn create_private_dir(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|err| format!("Failed to create {}: {err}", path.display()))
}

/// Creates the directories shared by the server and the verifier. Existing
/// ones keep their mode, so a separate verifier account can be granted access.
fn prepare_verifier_state(state_dir: &Path) -> Result<(), String> {
    for name in [
        "artifacts",
        "verification/requests",
        "verification/receipts",
        "verification/scratch",
    ] {
        create_private_dir(&state_dir.join(name))?;
    }
    Ok(())
}

/// Generates the verifier key pair once. Never replaces or prints a key.
fn ensure_verifier_key(verifier_bin: &Path, verifier_dir: &Path) -> Result<(), String> {
    create_private_dir(verifier_dir)?;
    set_mode(verifier_dir, 0o700)?;
    let private_key = verifier_dir.join(VERIFIER_PRIVATE_KEY);
    let public_key = verifier_dir.join(VERIFIER_PUBLIC_KEY);
    let present = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("Failed to inspect {}: {err}", path.display())),
    };
    match (present(&private_key)?, present(&public_key)?) {
        (false, false) => {
            let status = Command::new(verifier_bin)
                .arg("keygen")
                .arg("--private-key")
                .arg(&private_key)
                .arg("--public-key")
                .arg(&public_key)
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .status()
                .map_err(|err| format!("Failed to run {VERIFIER_BIN} keygen: {err}"))?;
            if !status.success() {
                return Err(format!("{VERIFIER_BIN} keygen failed with status {status}"));
            }
            println!("Created the verifier key pair in {}", verifier_dir.display());
        }
        (true, false) => {
            return Err(format!(
                "{} exists without {}. Restore the public key, or move the private key away to generate a new pair.",
                private_key.display(),
                public_key.display()
            ));
        }
        // Only the public key: another account holds the signing key.
        (false, true) => return Ok(()),
        (true, true) => {}
    }
    let meta = fs::symlink_metadata(&private_key)
        .map_err(|err| format!("Failed to inspect {}: {err}", private_key.display()))?;
    if !meta.is_file() || !is_private(&meta) {
        return Err(format!(
            "{} must be a regular file with mode 0600. If others could read it, move both key files away to generate a new pair.",
            private_key.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn is_private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;

    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn is_private(_meta: &fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _link: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symlinks are only supported on Unix",
    ))
}

fn backup_existing(path: &Path, backup_path: &Path) -> Result<(), String> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        let target = fs::read_link(path)
            .map_err(|err| format!("Failed to read symlink {}: {err}", path.display()))?;
        create_symlink(&target, backup_path).map_err(|err| {
            format!(
                "Failed to back up symlink {} to {}: {err}",
                path.display(),
                backup_path.display()
            )
        })?;
    } else if meta.is_file() {
        fs::copy(path, backup_path).map_err(|err| {
            format!(
                "Failed to back up file {} to {}: {err}",
                path.display(),
                backup_path.display()
            )
        })?;
        fs::set_permissions(backup_path, meta.permissions()).map_err(|err| {
            format!(
                "Failed to preserve permissions on {}: {err}",
                backup_path.display()
            )
        })?;
    }
    Ok(())
}

fn replace_path_with_file_or_symlink(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
            let parent = dst.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent")
            })?;
            let staging = parent.join(format!(".scarlett-swap.{}", random_alnum_suffix(8)));
            let meta = fs::symlink_metadata(src)?;
            if meta.file_type().is_symlink() {
                let target = fs::read_link(src)?;
                create_symlink(&target, &staging)?;
            } else {
                fs::copy(src, &staging)?;
                fs::set_permissions(&staging, meta.permissions())?;
            }
            if let Err(rename_err) = fs::rename(&staging, dst) {
                let _ = fs::remove_file(&staging);
                return Err(rename_err);
            }
            let _ = fs::remove_file(src);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

struct RestoreGuard {
    backup_dir: PathBuf,
    changed: Vec<(PathBuf, PathBuf)>,
    armed: bool,
}

impl RestoreGuard {
    fn new(backup_dir: PathBuf) -> Self {
        Self {
            backup_dir,
            changed: Vec::new(),
            armed: true,
        }
    }

    fn link_release(&mut self, target: &Path, path: &Path) -> Result<(), String> {
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
            && fs::read_link(path).ok().as_deref() == Some(target)
        {
            return Ok(());
        }

        let name = path
            .file_name()
            .ok_or_else(|| format!("Invalid link path {}", path.display()))?;
        let backup_entry = self.backup_dir.join(name);
        backup_existing(path, &backup_entry)?;

        let next_link = self.backup_dir.join("next");
        let _ = fs::remove_file(&next_link);
        create_symlink(target, &next_link).map_err(|err| {
            format!(
                "Failed to create symlink {} -> {}: {err}",
                next_link.display(),
                target.display()
            )
        })?;
        replace_path_with_file_or_symlink(&next_link, path).map_err(|err| {
            let _ = fs::remove_file(&next_link);
            format!(
                "Failed to atomically replace {} with link to {}: {err}",
                path.display(),
                target.display()
            )
        })?;
        self.changed.push((path.to_path_buf(), backup_entry));
        Ok(())
    }

    fn remove_link(&mut self, path: &Path) -> Result<(), String> {
        if fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        let name = path
            .file_name()
            .ok_or_else(|| format!("Invalid link path {}", path.display()))?;
        let backup_entry = self.backup_dir.join(name);
        backup_existing(path, &backup_entry)?;
        fs::remove_file(path)
            .map_err(|err| format!("Failed to remove {}: {err}", path.display()))?;
        self.changed.push((path.to_path_buf(), backup_entry));
        Ok(())
    }

    fn disarm_and_cleanup(&mut self) {
        self.armed = false;
        let _ = fs::remove_dir_all(&self.backup_dir);
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for (path, backup_entry) in &self.changed {
            if fs::symlink_metadata(backup_entry).is_ok() {
                let _ = replace_path_with_file_or_symlink(backup_entry, path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir_all(&self.backup_dir);
    }
}

pub fn activate(
    paths: &Paths,
    action: &Action,
    staged: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let lock_file = File::open(&paths.root)
        .map_err(|err| format!("Failed to open {}: {err}", paths.root.display()))?;
    lock_file
        .lock()
        .map_err(|err| format!("Failed to lock {}: {err}", paths.root.display()))?;

    let current = paths.root.join("current");
    let previous = paths.root.join("previous");

    let old = if fs::symlink_metadata(&current).is_ok() {
        Some(
            resolve_release(&paths.root, &current)
                .map_err(|_| String::from("Invalid current release"))?,
        )
    } else {
        None
    };

    if let Ok(meta) = fs::symlink_metadata(&previous)
        && (!meta.file_type().is_symlink() || resolve_release(&paths.root, &previous).is_err())
    {
        return Err(String::from("Invalid previous release"));
    }

    let release = match action {
        Action::Activate(candidate) => resolve_release(&paths.root, candidate)
            .map_err(|_| String::from("Invalid release path"))?,
        Action::Rollback => {
            let has_prev_link = fs::symlink_metadata(&previous)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if old.is_none() || !has_prev_link {
                return Err(String::from("No previous release to restore"));
            }
            resolve_release(&paths.root, &previous)?
        }
        Action::StageAndActivate | Action::StageAndActivateWithFleetControl => {
            staged.ok_or_else(|| String::from("Invalid release path"))?
        }
        Action::StageOnly | Action::StageOnlyWithFleetControl => {
            return Err(String::from("Cannot activate in --stage mode"));
        }
    };

    validate_release(&release)?;
    let verifier = ships_verifier(&release)?;
    if verifier {
        prepare_verifier_state(&paths.state_dir)?;
        ensure_verifier_key(&release.join(VERIFIER_BIN), &paths.verifier_dir)?;
    }

    fs::create_dir_all(&paths.unit_dir)
        .map_err(|err| format!("Failed to create {}: {err}", paths.unit_dir.display()))?;
    let backup = create_temp_dir(&paths.root, ".activate.")?;
    let mut guard = RestoreGuard::new(backup);

    for unit in UNITS.into_iter().chain(verifier.then_some(VERIFIER_UNIT)) {
        guard.link_release(
            &current.join("systemd").join(unit),
            &paths.unit_dir.join(unit),
        )?;
    }
    if !verifier {
        guard.remove_link(&paths.unit_dir.join(VERIFIER_UNIT))?;
    }
    if let Some(old_path) = &old
        && old_path != &release
    {
        guard.link_release(old_path, &previous)?;
    }
    guard.link_release(&release, &current)?;

    guard.disarm_and_cleanup();
    println!(
        "Activated {}. Service state is unchanged. Run systemctl --user daemon-reload before restarting services.",
        release.display()
    );
    Ok(release)
}

#[cfg(test)]
mod tests {
    use super::{
        Action, BUILD_MANIFESTS, FLEET_CONTROL_BIN, FLEET_CONTROL_MANIFEST, Paths, RELEASE_BINS,
        UNITS, VERIFIER_BIN, VERIFIER_UNIT, activate, build_command, ensure_verifier_key, execute, extract_dx_client_path, install_optional_fleet_control,
        is_valid_release_name, parse_args, release_build_command, resolve_cargo_target_dir_from,
        set_mode, stage_web_bundle, validate_release,
    };
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_test_dir(tag: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("deploy-native-{tag}-{nanos}"));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn make_valid_release(
        root: &Path,
        suffix: &str,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let rel = root.join(format!("release.{suffix}"));
        fs::create_dir_all(rel.join("ui"))?;
        fs::create_dir_all(rel.join("systemd"))?;
        fs::write(rel.join("ui/index.html"), "<html></html>")?;
        for bin in RELEASE_BINS {
            let p = rel.join(bin);
            fs::write(&p, b"ELF")?;
            set_mode(&p, 0o755)?;
        }
        for unit in UNITS {
            fs::write(rel.join("systemd").join(unit), "[Unit]\n")?;
        }
        Ok(rel)
    }

    #[test]
    fn parses_all_cli_flag_shapes() {
        assert_eq!(parse_args(&[]), Some(Action::StageAndActivate));
        assert_eq!(
            parse_args(&[OsString::from("--stage")]),
            Some(Action::StageOnly)
        );
        assert_eq!(
            parse_args(&[OsString::from("--rollback")]),
            Some(Action::Rollback)
        );
        assert_eq!(
            parse_args(&[OsString::from("--activate"), OsString::from("/tmp/rel")]),
            Some(Action::Activate(PathBuf::from("/tmp/rel")))
        );
        assert!(parse_args(&[OsString::from("--activate")]).is_none());
        assert!(parse_args(&[OsString::from("--unknown")]).is_none());
        assert_eq!(
            parse_args(&[OsString::from("--with-fleet-control")]),
            Some(Action::StageAndActivateWithFleetControl)
        );
        assert_eq!(
            parse_args(&[OsString::from("--with-fleet-control"), OsString::from("--stage")]),
            Some(Action::StageOnlyWithFleetControl)
        );
        assert_eq!(
            parse_args(&[OsString::from("--stage"), OsString::from("--with-fleet-control")]),
            Some(Action::StageOnlyWithFleetControl)
        );
        assert!(parse_args(&[OsString::from("--stage"), OsString::from("extra")]).is_none());
    }

    #[test]
    fn native_units_load_optional_fleet_config_without_staging_it() {
        let native = include_str!("../../../../deploy/systemd/scarlett-native.service");
        let feeder = include_str!("../../../../deploy/systemd/scarlett-native-velvet-feeder.service");
        let merge = include_str!("../../../../deploy/systemd/scarlett-native-velvet-merge.service");
        for unit in [native, feeder, merge] {
            assert!(unit.contains("EnvironmentFile=-%h/.config/scarlett/fleet.env"));
            assert!(!unit.contains("Environment=SCARLETT_FLEET_CONFIG="));
        }
        assert!(native.contains("EnvironmentFile=%h/.config/scarlett/native.env"));
        assert!(feeder.contains("ExecStart=%h/.local/lib/scarlett-native/current/scarlett-velvet-feeder feed"));
        assert!(merge.contains("ExecStart=%h/.local/lib/scarlett-native/current/scarlett-velvet-merge merge"));
    }

    #[test]
    fn validates_release_dir_names() {
        assert!(is_valid_release_name(OsStr::new("release.AbCd1234")));
        assert!(!is_valid_release_name(OsStr::new("release.short")));
        assert!(!is_valid_release_name(OsStr::new("release.bad-char")));
        assert!(!is_valid_release_name(OsStr::new("other.AbCd1234")));
    }

    #[test]
    fn requires_native_env_unless_staging() -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("envcheck")?;
        let paths = Paths {
            repo_root: base.join("repo"),
            root: base.join("root"),
            unit_dir: base.join("units"),
            native_env: base.join("missing.env"),
            verifier_dir: base.join("verifier"),
            state_dir: base.join("state"),
        };
        let err = execute(&paths, &Action::Rollback)
            .err()
            .ok_or("expected error")?;
        assert!(err.contains("native.env.example"));
        let _ = fs::remove_dir_all(&base);
        Ok(())
    }

    #[test]
    fn activates_and_rolls_back_releases() -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("activate")?;
        let root = base.join("root");
        let unit_dir = base.join("units");
        let native_env = base.join("native.env");
        fs::create_dir_all(&root)?;
        fs::write(&native_env, "DATABASE_URL=test\n")?;
        let canonical_root = fs::canonicalize(&root)?;

        let rel1 = make_valid_release(&canonical_root, "AAAA1111")?;
        let rel2 = make_valid_release(&canonical_root, "BBBB2222")?;
        let binary = rel2.join(FLEET_CONTROL_BIN);
        fs::write(&binary, b"fleet-control-b")?;
        set_mode(&binary, 0o755)?;

        let paths = Paths {
            repo_root: base.join("repo"),
            root: canonical_root.clone(),
            unit_dir: unit_dir.clone(),
            native_env,
            verifier_dir: base.join("verifier"),
            state_dir: base.join("state"),
        };

        let activated1 = activate(&paths, &Action::Activate(rel1.clone()), None)?;
        assert_eq!(activated1, rel1);
        assert_eq!(fs::read_link(canonical_root.join("current"))?, rel1);
        assert!(fs::symlink_metadata(canonical_root.join("previous")).is_err());
        assert!(!canonical_root.join("current").join(FLEET_CONTROL_BIN).exists());
        for unit in UNITS {
            assert_eq!(
                fs::read_link(unit_dir.join(unit))?,
                canonical_root.join("current").join("systemd").join(unit)
            );
        }

        let activated2 = activate(&paths, &Action::Activate(rel2.clone()), None)?;
        assert_eq!(activated2, rel2);
        assert_eq!(fs::read_link(canonical_root.join("current"))?, rel2);
        assert_eq!(fs::read_link(canonical_root.join("previous"))?, rel1);
        assert_eq!(
            fs::read(canonical_root.join("current").join(FLEET_CONTROL_BIN))?,
            b"fleet-control-b"
        );

        let rolled_back = activate(&paths, &Action::Rollback, None)?;
        assert_eq!(rolled_back, rel1);
        assert_eq!(fs::read_link(canonical_root.join("current"))?, rel1);
        assert_eq!(fs::read_link(canonical_root.join("previous"))?, rel2);
        assert!(!canonical_root.join("current").join(FLEET_CONTROL_BIN).exists());

        let _ = fs::remove_dir_all(&base);
        Ok(())
    }

    /// Stands in for `scarlett-verify`: its keygen writes both files once.
    fn add_verifier(release: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let binary = release.join(VERIFIER_BIN);
        fs::write(
            &binary,
            "#!/bin/sh\nset -eC\n[ \"$1 $2 $4\" = 'keygen --private-key --public-key' ]\numask 077\necho secret-material\necho private-$$ > \"$3\"\necho public-$$ > \"$5\"\n",
        )?;
        set_mode(&binary, 0o755)?;
        fs::write(release.join("systemd").join(VERIFIER_UNIT), "[Unit]\n")?;
        Ok(binary)
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> Result<u32, Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        Ok(fs::metadata(path)?.permissions().mode() & 0o777)
    }

    #[cfg(unix)]
    #[test]
    fn verifier_ships_with_a_release_and_rolls_back_to_one_without_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("verifier-rollback")?;
        let root = base.join("root");
        fs::create_dir_all(&root)?;
        let root = fs::canonicalize(&root)?;
        let paths = Paths {
            repo_root: base.join("repo"),
            root: root.clone(),
            unit_dir: base.join("units"),
            native_env: base.join("native.env"),
            verifier_dir: base.join("config/verifier"),
            state_dir: base.join("state"),
        };
        let old = make_valid_release(&root, "AAAA1111")?;
        let new = make_valid_release(&root, "BBBB2222")?;
        add_verifier(&new)?;
        let unit = paths.unit_dir.join(VERIFIER_UNIT);

        activate(&paths, &Action::Activate(old.clone()), None)?;
        assert!(fs::symlink_metadata(&unit).is_err());
        assert!(!paths.verifier_dir.exists());

        activate(&paths, &Action::Activate(new.clone()), None)?;
        assert_eq!(
            fs::read_link(&unit)?,
            root.join("current/systemd").join(VERIFIER_UNIT)
        );
        assert_eq!(mode_of(&paths.verifier_dir)?, 0o700);
        assert_eq!(mode_of(&paths.verifier_dir.join("verifier.pk8"))?, 0o600);
        for name in ["artifacts", "verification/requests", "verification/receipts", "verification/scratch"] {
            assert_eq!(mode_of(&paths.state_dir.join(name))?, 0o700, "{name}");
        }
        let key = fs::read(paths.verifier_dir.join("verifier.pk8"))?;

        assert_eq!(activate(&paths, &Action::Rollback, None)?, old);
        assert!(fs::symlink_metadata(&unit).is_err(), "a dangling unit must not stay");
        assert_eq!(activate(&paths, &Action::Rollback, None)?, new);
        assert!(unit.is_file());
        assert_eq!(fs::read(paths.verifier_dir.join("verifier.pk8"))?, key);
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn removed_unit_links_are_restored_when_activation_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("unit-restore")?;
        let backup = base.join("backup");
        fs::create_dir(&backup)?;
        let unit = base.join(VERIFIER_UNIT);
        std::os::unix::fs::symlink("/release/unit", &unit)?;
        let mut guard = super::RestoreGuard::new(backup.clone());
        guard.remove_link(&unit)?;
        assert!(fs::symlink_metadata(&unit).is_err());
        drop(guard);
        assert_eq!(fs::read_link(&unit)?, Path::new("/release/unit"));
        assert!(!backup.exists());
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    fn half_a_verifier_is_a_damaged_release() -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("verifier-partial")?;
        let release = make_valid_release(&base, "AAAA1111")?;
        let binary = add_verifier(&release)?;
        validate_release(&release)?;
        set_mode(&binary, 0o644)?;
        assert!(validate_release(&release).is_err());
        fs::remove_file(&binary)?;
        assert!(validate_release(&release).is_err());
        let binary = add_verifier(&release)?;
        fs::remove_file(release.join("systemd").join(VERIFIER_UNIT))?;
        assert!(binary.is_file() && validate_release(&release).is_err());
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn verifier_key_is_created_once_and_never_replaced() -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("verifier-key")?;
        let release = make_valid_release(&base, "AAAA1111")?;
        let binary = add_verifier(&release)?;
        let dir = base.join("verifier");
        let (private, public) = (dir.join("verifier.pk8"), dir.join("verifier.pub"));
        fs::create_dir(&dir)?;
        set_mode(&dir, 0o755)?;

        ensure_verifier_key(&binary, &dir)?;
        assert_eq!((mode_of(&dir)?, mode_of(&private)?), (0o700, 0o600));
        let pair = (fs::read(&private)?, fs::read(&public)?);
        ensure_verifier_key(&binary, &dir)?;
        assert_eq!((fs::read(&private)?, fs::read(&public)?), pair);

        set_mode(&private, 0o640)?;
        let error = ensure_verifier_key(&binary, &dir).err().ok_or("exposed key was accepted")?;
        assert!(error.contains("0600"));
        assert_eq!(fs::read(&private)?, pair.0);
        set_mode(&private, 0o600)?;

        fs::rename(&public, base.join("moved.pub"))?;
        assert!(ensure_verifier_key(&binary, &dir).is_err());
        assert_eq!(fs::read(&private)?, pair.0);

        // The signing key may live with a separate verifier account.
        fs::rename(base.join("moved.pub"), &public)?;
        fs::remove_file(&private)?;
        ensure_verifier_key(&binary, &dir)?;
        assert!(!private.exists());
        assert_eq!(fs::read(&public)?, pair.1);
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    fn only_the_verifier_unit_names_the_signing_key() {
        let server = include_str!("../../../../deploy/systemd/scarlett-native.service");
        let verifier = include_str!("../../../../deploy/systemd/scarlett-native-verifier.service");
        assert!(!server.contains("SIGNING_KEY") && !server.contains("verifier.pk8"));
        assert!(verifier.contains(
            "Environment=SCARLETT_VERIFIER_SIGNING_KEY=%h/.config/scarlett/verifier/verifier.pk8"
        ));
        // The verifier must not receive the server's database URL or tokens.
        assert!(!verifier.contains("native.env") && !verifier.contains("fleet.env"));
        assert!(verifier.contains(
            "ExecStart=%h/.local/lib/scarlett-native/current/scarlett-verify serve"
        ));
        for shared in [
            "SCARLETT_ARTIFACT_STORE=%h/.local/state/scarlett/artifacts",
            "SCARLETT_VERIFICATION_REQUESTS=%h/.local/state/scarlett/verification/requests",
            "SCARLETT_VERIFIED_RECEIPTS=%h/.local/state/scarlett/verification/receipts",
        ] {
            assert!(server.contains(shared) && verifier.contains(shared), "{shared}");
        }
    }

    #[test]
    fn verifier_build_selects_only_its_binary() -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_test_dir("verifier-build")?;
        let manifest = root.join(FLEET_CONTROL_MANIFEST);
        fs::create_dir_all(manifest.parent().ok_or("manifest has no parent")?)?;
        fs::write(&manifest, "[package]\n")?;
        let command = build_command(
            &root,
            &root.join("target"),
            FLEET_CONTROL_MANIFEST,
            Some(VERIFIER_BIN),
        )?;
        let args: Vec<_> = command.get_args().collect();
        assert!(args.contains(&OsStr::new("--locked")));
        assert!(args.ends_with(&[OsStr::new("--bin"), OsStr::new(VERIFIER_BIN)]));
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn release_build_commands_use_root_target_and_native_entry()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_test_dir("build-command")?;
        let target = root.join("target");
        for manifest in BUILD_MANIFESTS {
            let path = root.join(manifest);
            fs::create_dir_all(path.parent().ok_or("manifest has no parent")?)?;
            fs::write(&path, "[package]\n")?;
        }

        let server = release_build_command(&root, &target, BUILD_MANIFESTS[0])?;
        let server_manifest = root.join(BUILD_MANIFESTS[0]);
        let server_args: Vec<_> = server.get_args().collect();
        assert_eq!(server.get_program(), "cargo");
        assert_eq!(server.get_current_dir(), Some(root.as_path()));
        assert_eq!(
            server
                .get_envs()
                .find(|(key, _)| *key == "CARGO_TARGET_DIR")
                .map(|(_, value)| value),
            Some(Some(target.as_os_str()))
        );
        assert_eq!(
            server_args,
            [
                std::ffi::OsStr::new("build"),
                std::ffi::OsStr::new("--locked"),
                std::ffi::OsStr::new("--release"),
                std::ffi::OsStr::new("--manifest-path"),
                server_manifest.as_os_str(),
                std::ffi::OsStr::new("--bin"),
                std::ffi::OsStr::new("dev"),
            ]
        );

        let feeder = release_build_command(&root, &target, BUILD_MANIFESTS[1])?;
        assert!(!feeder.get_args().any(|arg| arg == "--bin"));
        let runtime_manifest = root.join(FLEET_CONTROL_MANIFEST);
        fs::create_dir_all(runtime_manifest.parent().ok_or("runtime manifest has no parent")?)?;
        fs::write(&runtime_manifest, "[package]\n")?;
        let fleet = release_build_command(&root, &target, FLEET_CONTROL_MANIFEST)?;
        let fleet_args: Vec<_> = fleet.get_args().collect();
        assert_eq!(
            fleet_args,
            [
                std::ffi::OsStr::new("build"),
                std::ffi::OsStr::new("--locked"),
                std::ffi::OsStr::new("--release"),
                std::ffi::OsStr::new("--manifest-path"),
                runtime_manifest.as_os_str(),
                std::ffi::OsStr::new("--bin"),
                std::ffi::OsStr::new(FLEET_CONTROL_BIN),
            ]
        );
        assert_eq!(
            fleet.get_envs()
                .find(|(key, _)| *key == "CARGO_TARGET_DIR")
                .map(|(_, value)| value),
            Some(Some(target.as_os_str()))
        );
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn packages_fleet_control_only_when_opted_in() -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("fleet-control-package")?;
        let target = base.join("target/release");
        let release = base.join("release");
        fs::create_dir_all(&target)?;
        fs::create_dir_all(&release)?;
        let binary = target.join(FLEET_CONTROL_BIN);
        fs::write(&binary, b"fixture executable")?;

        install_optional_fleet_control(&target, &release, false)?;
        assert!(!release.join(FLEET_CONTROL_BIN).exists());
        install_optional_fleet_control(&target, &release, true)?;
        assert_eq!(
            fs::read(release.join(FLEET_CONTROL_BIN))?,
            b"fixture executable"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(release.join(FLEET_CONTROL_BIN))?
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0);
        }
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    fn release_validation_accepts_optional_fleet_control()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("optional-fleet-validation")?;
        let legacy_release = make_valid_release(&base, "AAAA1111")?;
        validate_release(&legacy_release)?;

        let binary = legacy_release.join(FLEET_CONTROL_BIN);
        fs::write(&binary, b"fixture executable")?;
        set_mode(&binary, 0o755)?;
        validate_release(&legacy_release)?;
        fs::remove_file(&binary)?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing", &binary)?;
            assert!(validate_release(&legacy_release).is_err());
        }
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    fn native_build_inputs_use_new_server_and_root_target_layout() {
        assert_eq!(
            BUILD_MANIFESTS,
            [
                "crates/scarlett-server/Cargo.toml",
                "verification/legacy-rust/velvet-feeder-rs/Cargo.toml",
                "verification/legacy-rust/velvet-merge-rs/Cargo.toml",
            ]
        );
        assert_eq!(
            resolve_cargo_target_dir_from(Path::new("/repo"), None),
            PathBuf::from("/repo/target")
        );
        assert_eq!(
            resolve_cargo_target_dir_from(Path::new("/repo"), Some(OsString::from("cache"))),
            PathBuf::from("/repo/cache")
        );
        assert_eq!(
            resolve_cargo_target_dir_from(Path::new("/repo"), Some(OsString::from("/tmp/cache"))),
            PathBuf::from("/tmp/cache")
        );
    }

    #[test]
    fn stages_valid_dioxus_bundle_and_rejects_snippets() -> Result<(), Box<dyn std::error::Error>> {
        let base = temp_test_dir("web")?;
        let dx_public = base.join("dx/public");
        fs::create_dir_all(dx_public.join("assets"))?;
        fs::write(
            base.join("dx/.manifest.json"),
            r#"{"assets":{"js":[{"bundled_path":"scarlett-web-abc123.js"}],"wasm":[{"bundled_path":"scarlett-web_bg-def456.wasm"}]}}"#,
        )?;
        fs::write(
            dx_public.join("index.html"),
            r#"<script src="/assets/scarlett-web-abc123.js"></script>"#,
        )?;
        fs::write(
            dx_public.join("assets/scarlett-web-abc123.js"),
            r#"init("/assets/scarlett-web_bg-def456.wasm");"#,
        )?;
        fs::write(
            dx_public.join("assets/scarlett-web_bg-def456.wasm"),
            &[
                0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 3, 2, 1, 0, 10, 4, 1, 2, 0, 11,
            ],
        )?;

        let dest = base.join("out-ui");
        stage_web_bundle(&dx_public, &dest)?;
        assert!(dest.join("index.html").is_file());
        assert!(dest.join("assets/scarlett-web-abc123.js").is_file());
        assert!(dest.join("assets/scarlett-web_bg-def456.wasm").is_file());

        fs::write(
            dx_public.join("assets/scarlett-web-abc123.js"),
            r#"import "./snippets/bad.js"; init("/assets/scarlett-web_bg-def456.wasm");"#,
        )?;
        let err = stage_web_bundle(&dx_public, &base.join("out-ui-2"))
            .err()
            .ok_or("expected snippets rejection")?;
        assert!(err.contains("Incomplete Dioxus bundle"));

        let dx_stdout = "non-json line\n{\"json\":\"{\\\"BuildsFinished\\\":{\\\"client\\\":{\\\"path\\\":\\\"/a/b/public\\\"}}}\"}\n";
        assert_eq!(
            extract_dx_client_path(dx_stdout),
            Some(PathBuf::from("/a/b/public"))
        );

        fs::write(
            base.join("dx/.manifest.json"),
            r#"{"assets":{"crate":{"a":{"bundled_path":"scarlett-web-abc123.js"},"b":{"bundled_path":"scarlett-web_bg-def456.wasm"}}}}"#,
        )?;
        fs::write(
            dx_public.join("assets/scarlett-web-abc123.js"),
            r#"init("/assets/scarlett-web_bg-def456.wasm");"#,
        )?;
        stage_web_bundle(&dx_public, &base.join("out-ui-3"))?;
        assert!(
            base.join("out-ui-3/assets/scarlett-web-abc123.js")
                .is_file()
        );

        let _ = fs::remove_dir_all(&base);
        Ok(())
    }
}
