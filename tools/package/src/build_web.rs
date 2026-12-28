use scraper::{ElementRef, Html, Selector};
use serde_json::Value;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Seek};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildWebOptions {
    pub repo_root: Option<PathBuf>,
    pub dest_dir: Option<PathBuf>,
}

pub fn cli_main(prog_name: &str, args: &[String]) -> ExitCode {
    let opts = match parse_args(prog_name, args) {
        Ok(Some(opts)) => opts,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("build-web: {msg}");
            return ExitCode::FAILURE;
        }
    };
    match run(&opts) {
        Ok(_) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

pub fn parse_args(prog_name: &str, args: &[String]) -> Result<Option<BuildWebOptions>, String> {
    let mut repo_root: Option<PathBuf> = None;
    let mut dest_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("Usage: {prog_name} [--repo-root DIRECTORY] [DEST_DIR]");
                return Ok(None);
            }
            "--repo-root" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--repo-root needs a directory".to_owned());
                };
                repo_root = Some(PathBuf::from(val));
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("unknown argument: {arg}"));
            }
            arg => {
                if dest_dir.is_some() {
                    return Err(format!("unexpected extra argument: {arg}"));
                }
                dest_dir = Some(PathBuf::from(arg));
                i += 1;
            }
        }
    }
    Ok(Some(BuildWebOptions {
        repo_root,
        dest_dir,
    }))
}

pub fn resolve_repo_root(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(root) = explicit {
        if web_manifest(root).is_file() {
            return Ok(root.to_path_buf());
        }
        return Err(format!(
            "repo root {} does not contain crates/scarlett-web/Cargo.toml",
            root.display()
        ));
    }
    if let Ok(env_root) = env::var("SCARLETT_REPO_ROOT")
        && !env_root.is_empty()
    {
        let root = PathBuf::from(&env_root);
        if web_manifest(&root).is_file() {
            return Ok(root);
        }
        return Err(format!(
            "SCARLETT_REPO_ROOT {} does not contain crates/scarlett-web/Cargo.toml",
            root.display()
        ));
    }
    if let Ok(cwd) = env::current_dir()
        && let Some(found) = find_ancestor_with_web(&cwd)
    {
        return Ok(found);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
        && let Some(found) = find_ancestor_with_web(parent)
    {
        return Ok(found);
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(found) = find_ancestor_with_web(manifest_dir) {
        return Ok(found);
    }
    Err("could not locate repository root containing crates/scarlett-web/Cargo.toml".to_owned())
}

fn web_manifest(repo_root: &Path) -> PathBuf {
    repo_root
        .join("crates")
        .join("scarlett-web")
        .join("Cargo.toml")
}

fn find_ancestor_with_web(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        if web_manifest(ancestor).is_file() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub fn run(opts: &BuildWebOptions) -> Result<PathBuf, String> {
    let repo_root = resolve_repo_root(opts.repo_root.as_deref())?;
    let web_dir = repo_root.join("crates").join("scarlett-web");
    let dx_bin = env::var_os("DX_BIN")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "dx".into());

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
        .map_err(|e| format!("failed to run {:?} in {}: {e}", dx_bin, web_dir.display()))?;

    if !output.status.success() {
        return Err(dx_build_failure(&dx_bin, output.status));
    }

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let ui_str = parse_dx_client_path(&stdout_str)?;
    let ui_dir = PathBuf::from(&ui_str);

    validate_and_install(&ui_dir, &ui_str, opts.dest_dir.as_deref())?;
    Ok(ui_dir)
}

fn dx_build_failure(dx_bin: &OsStr, status: impl std::fmt::Display) -> String {
    format!(
        "{} build exited with status {status}",
        dx_bin.to_string_lossy()
    )
}

pub fn parse_dx_client_path(stdout: &str) -> Result<String, String> {
    let mut matches = Vec::new();
    for line in stdout.lines() {
        let Ok(outer) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(inner_raw) = outer.get("json").and_then(Value::as_str) else {
            continue;
        };
        let Ok(inner) = serde_json::from_str::<Value>(inner_raw) else {
            continue;
        };
        if let Some(path) = inner
            .get("BuildsFinished")
            .and_then(|v| v.get("client"))
            .and_then(|v| v.get("path"))
            .and_then(Value::as_str)
            && !path.is_empty()
        {
            matches.push(path.to_owned());
        }
    }
    match matches.len() {
        0 => Err("dx build did not emit BuildsFinished.client.path".to_owned()),
        1 => Ok(matches.remove(0)),
        _ => Err("dx build emitted multiple BuildsFinished.client.path entries".to_owned()),
    }
}

fn children(value: &Value) -> Option<Vec<&Value>> {
    match value {
        Value::Array(items) => Some(items.iter().collect()),
        Value::Object(entries) => Some(entries.values().collect()),
        _ => None,
    }
}

pub fn extract_bundled_assets(manifest_text: &str) -> Result<Vec<String>, String> {
    let root: Value =
        serde_json::from_str(manifest_text).map_err(|e| format!("invalid .manifest.json: {e}"))?;
    let assets_node = root
        .get("assets")
        .ok_or_else(|| ".manifest.json missing assets field".to_owned())?;
    let outer_groups = children(assets_node)
        .ok_or_else(|| ".manifest.json assets field is not iterable".to_owned())?;
    let mut bundled = Vec::new();
    for group in outer_groups {
        let inner_items = children(group)
            .ok_or_else(|| ".manifest.json asset group is not iterable".to_owned())?;
        for item in inner_items {
            let path = item
                .get("bundled_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ".manifest.json entry missing bundled_path".to_owned())?;
            bundled.push(path.to_owned());
        }
    }
    if bundled.is_empty() {
        return Err(".manifest.json contains no bundled assets".to_owned());
    }
    Ok(bundled)
}

pub fn is_loader_asset(name: &str) -> bool {
    name.strip_prefix("scarlett-web-")
        .and_then(|rest| rest.strip_suffix(".js"))
        .is_some_and(|hash| !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub fn is_wasm_asset(name: &str) -> bool {
    name.strip_prefix("scarlett-web_bg-")
        .and_then(|rest| rest.strip_suffix(".wasm"))
        .is_some_and(|hash| !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn has_loader_script(index: &[u8], loader: &str) -> bool {
    let Ok(index) = std::str::from_utf8(index) else {
        return false;
    };
    let Ok(selector) = Selector::parse("script[src]") else {
        return false;
    };
    let root = Html::parse_document(index);
    // Dioxus emits the configured base path; packaged fixtures also use the root path.
    // This checks a static declaration, not browser resolution or execution.
    let asset = format!("/assets/{loader}");
    let prefixed_asset = format!("/dioxus/assets/{loader}");
    root.select(&selector).any(|script| {
        let element = script.value();
        let appropriate_src = element
            .attr("src")
            .is_some_and(|src| src == asset || src == prefixed_asset);
        let appropriate_type = element.attr("type").is_none_or(|kind| {
            let kind = kind.trim();
            kind.is_empty()
                || kind.eq_ignore_ascii_case("module")
                || kind.eq_ignore_ascii_case("text/javascript")
                || kind.eq_ignore_ascii_case("application/javascript")
        });
        appropriate_src
            && appropriate_type
            && !script
                .ancestors()
                .filter_map(ElementRef::wrap)
                .any(|parent| {
                    matches!(
                        parent.value().name(),
                        "template" | "noscript" | "svg" | "math"
                    )
                })
    })
}

const WASM_V1_HEADER: [u8; 8] = *b"\0asm\x01\0\0\0";

fn wasm_section_len(reader: &mut impl Read) -> io::Result<u64> {
    let mut len = 0;
    for shift in [0, 7, 14, 21, 28] {
        let mut byte = [0; 1];
        reader.read_exact(&mut byte)?;
        let [byte] = byte;
        if shift == 28 && byte > 0x0f {
            break;
        }
        len |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(len);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid section size",
    ))
}

// Check framing, not WebAssembly instruction validity or browser readiness.
fn validate_wasm_file(path: &Path) -> io::Result<()> {
    let mut wasm = io::BufReader::new(fs::File::open(path)?);
    let file_len = wasm.get_ref().metadata()?.len();
    let mut header = [0; WASM_V1_HEADER.len()];
    wasm.read_exact(&mut header)?;
    if header != WASM_V1_HEADER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid WebAssembly v1 header",
        ));
    }
    let mut has_code = false;
    while wasm.stream_position()? < file_len {
        let mut id = [0; 1];
        wasm.read_exact(&mut id)?;
        let len = wasm_section_len(&mut wasm)?;
        let start = wasm.stream_position()?;
        let Some(end) = start.checked_add(len).filter(|end| *end <= file_len) else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated WebAssembly section",
            ));
        };
        // The code section begins with a function-body count and must
        // contain at least one body in a built Scarlett frontend.
        if id == [10] {
            if has_code {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate WebAssembly code section",
                ));
            }
            let count = wasm_section_len(&mut (&mut wasm).take(len))?;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "WebAssembly has no code bodies",
                ));
            }
            for _ in 0..count {
                let remaining = end - wasm.stream_position()?;
                let body_len = wasm_section_len(&mut (&mut wasm).take(remaining))?;
                let body_start = wasm.stream_position()?;
                if body_len == 0 || body_len > end - body_start {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid WebAssembly body extent",
                    ));
                }
                wasm.seek(io::SeekFrom::Start(body_start + body_len))?;
            }
            if wasm.stream_position()? != end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "bytes remain after WebAssembly code bodies",
                ));
            }
            has_code = true;
        }
        wasm.seek(io::SeekFrom::Start(end))?;
    }
    if has_code {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebAssembly has no code bodies",
        ))
    }
}

pub fn validate_and_install(
    ui_dir: &Path,
    ui_raw: &str,
    dest_dir: Option<&Path>,
) -> Result<(), String> {
    let manifest_path = ui_dir.join("..").join(".manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
    let assets = extract_bundled_assets(&manifest_text)?;

    let loaders: Vec<&str> = assets
        .iter()
        .map(String::as_str)
        .filter(|name| is_loader_asset(name))
        .collect();
    if loaders.len() != 1 {
        return Err(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory."
                .to_owned(),
        );
    }
    let loader = loaders[0];

    let wasms: Vec<&str> = assets
        .iter()
        .map(String::as_str)
        .filter(|name| is_wasm_asset(name))
        .collect();
    if wasms.len() != 1 {
        return Err(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory."
                .to_owned(),
        );
    }
    let wasm = wasms[0];

    let index_path = ui_dir.join("index.html");
    let loader_path = ui_dir.join("assets").join(loader);
    let index_bytes = fs::read(&index_path).ok();
    let loader_bytes = fs::read(&loader_path).ok();

    let bundle_ok = match (index_bytes.as_deref(), loader_bytes.as_deref()) {
        (Some(idx), Some(ldr)) => {
            let expected_wasm_ref = format!("/assets/{wasm}");
            has_loader_script(idx, loader)
                && contains_bytes(ldr, expected_wasm_ref.as_bytes())
                && !contains_bytes(ldr, b"./snippets/")
        }
        _ => false,
    };

    if !bundle_ok {
        return Err(
            "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory."
                .to_owned(),
        );
    }

    for asset in &assets {
        let asset_path = ui_dir.join("assets").join(asset);
        let valid = !asset.contains('/')
            && fs::metadata(&asset_path).is_ok_and(|meta| meta.is_file() && meta.len() > 0);
        if !valid {
            return Err(format!("Missing or invalid bundled asset: {asset}"));
        }
    }

    let wasm_path = ui_dir.join("assets").join(wasm);
    validate_wasm_file(&wasm_path)
        .map_err(|error| format!("Invalid bundled WebAssembly {wasm}: {error}"))?;

    let Some(dest) = dest_dir else {
        println!("{ui_raw}");
        return Ok(());
    };

    install_file(&index_path, &dest.join("index.html"), 0o644)
        .map_err(|e| format!("failed to install index.html: {e}"))?;
    for asset in &assets {
        install_file(
            &ui_dir.join("assets").join(asset),
            &dest.join("assets").join(asset),
            0o644,
        )
        .map_err(|e| format!("failed to install asset {asset}: {e}"))?;
    }
    Ok(())
}

pub fn install_file(src: &Path, dst: &Path, mode: u32) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(dst).is_ok() {
        fs::remove_file(dst)?;
    }
    fs::copy(src, dst)?;
    #[cfg(unix)]
    {
        fs::set_permissions(dst, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    const WASM_FIXTURE: &[u8] =
        b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x04\x01\x02\0\x0b";

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!(
            "scarlett-package-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn resolves_the_four_crate_workspace_web_path() -> Result<(), Box<dyn std::error::Error>> {
        let root = unique_tmp_dir("web-root");
        let older_data = unique_tmp_dir("legacy-web-root");
        for crate_name in [
            "scarlett-core",
            "scarlett-runtime",
            "scarlett-server",
            "scarlett-web",
        ] {
            let crate_dir = root.join("crates").join(crate_name);
            fs::create_dir_all(&crate_dir)?;
            fs::write(crate_dir.join("Cargo.toml"), "[package]\n")?;
        }
        let cli_source = root.join("tools/package/src");
        fs::create_dir_all(&cli_source)?;
        fs::create_dir_all(older_data.join("rust/web"))?;
        fs::write(older_data.join("rust/web/Cargo.toml"), "[package]\n")?;

        assert_eq!(resolve_repo_root(Some(&root))?, root);
        assert_eq!(find_ancestor_with_web(&cli_source), Some(root.clone()));
        assert!(find_ancestor_with_web(&older_data).is_none());
        let error = resolve_repo_root(Some(&older_data)).err();
        assert_eq!(
            error,
            Some(format!(
                "repo root {} does not contain crates/scarlett-web/Cargo.toml",
                older_data.display()
            ))
        );
        fs::remove_dir_all(root)?;
        fs::remove_dir_all(older_data)?;
        Ok(())
    }

    #[test]
    fn formats_dx_failure_diagnostic_for_os_string_path() {
        assert_eq!(
            dx_build_failure(OsStr::new("dx-custom"), "exit status: 9"),
            "dx-custom build exited with status exit status: 9"
        );
    }

    #[test]
    fn parses_dx_stdout_ignoring_non_json_and_unrelated_events() {
        let stdout = concat!(
            "plain log line\n",
            "{\"json\":\"not valid json\"}\n",
            "{\"json\":\"{\\\"Other\\\":1}\"}\n",
            "{\"json\":\"{\\\"BuildsFinished\\\":{\\\"client\\\":{\\\"path\\\":\\\"/tmp/dx/public\\\"}}}\"}\n"
        );
        assert_eq!(
            parse_dx_client_path(stdout).ok().as_deref(),
            Some("/tmp/dx/public")
        );
    }

    #[test]
    fn validates_and_installs_complete_bundle() {
        let root = unique_tmp_dir("build-web-ok");
        let ui = root.join("public");
        let assets_dir = ui.join("assets");
        let dest = root.join("installed");
        assert!(fs::create_dir_all(&assets_dir).is_ok());

        let manifest = r#"{
            "assets": {
                "js": [{"bundled_path": "scarlett-web-abc123.js"}],
                "wasm": [{"bundled_path": "scarlett-web_bg-def456.wasm"}],
                "css": [{"bundled_path": "app-999.css"}]
            }
        }"#;
        assert!(fs::write(root.join(".manifest.json"), manifest).is_ok());
        assert!(
            fs::write(
                ui.join("index.html"),
                "<script src=\"/assets/scarlett-web-abc123.js\"></script>"
            )
            .is_ok()
        );
        assert!(
            fs::write(
                assets_dir.join("scarlett-web-abc123.js"),
                "fetch('/assets/scarlett-web_bg-def456.wasm');"
            )
            .is_ok()
        );
        assert!(fs::write(assets_dir.join("scarlett-web_bg-def456.wasm"), WASM_FIXTURE).is_ok());
        assert!(fs::write(assets_dir.join("app-999.css"), b"body{}").is_ok());

        let res = validate_and_install(&ui, &ui.to_string_lossy(), Some(&dest));
        assert!(res.is_ok());
        assert!(dest.join("index.html").is_file());
        assert!(dest.join("assets/scarlett-web-abc123.js").is_file());
        assert!(dest.join("assets/scarlett-web_bg-def456.wasm").is_file());
        assert!(dest.join("assets/app-999.css").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn requires_loader_script_reference_not_text() -> Result<(), Box<dyn std::error::Error>> {
        let root = unique_tmp_dir("build-web-script-declaration");
        let test = || -> Result<(), Box<dyn std::error::Error>> {
            let ui = root.join("public");
            let assets = ui.join("assets");
            fs::create_dir_all(&assets)?;
            fs::write(
                root.join(".manifest.json"),
                r#"{"assets":[[
                {"bundled_path":"scarlett-web-abc.js"},
                {"bundled_path":"scarlett-web_bg-def.wasm"}
            ]]}"#,
            )?;
            fs::write(
                assets.join("scarlett-web-abc.js"),
                "fetch('/assets/scarlett-web_bg-def.wasm');",
            )?;
            fs::write(assets.join("scarlett-web_bg-def.wasm"), WASM_FIXTURE)?;
            for (name, html, expected) in [
                (
                    "fixture",
                    r#"<script src="/assets/scarlett-web-abc.js"></script>"#,
                    true,
                ),
                (
                    "dioxus module",
                    r#"<script type="module" async src="/dioxus/assets/scarlett-web-abc.js"></script>"#,
                    true,
                ),
                (
                    "dioxus module with preload",
                    r#"<link rel="modulepreload" href="/dioxus/assets/scarlett-web-abc.js"><script type="module" async src="/dioxus/assets/scarlett-web-abc.js"></script>"#,
                    true,
                ),
                (
                    "HTML attribute case",
                    r#"<SCRIPT SRC='/dioxus/assets/scarlett-web-abc.js' TYPE='module'></SCRIPT>"#,
                    true,
                ),
                ("text", r#"<p>/assets/scarlett-web-abc.js</p>"#, false),
                (
                    "wrong suffix",
                    r#"<script src="/assets/scarlett-web-abc.js.bak"></script>"#,
                    false,
                ),
                (
                    "comment",
                    r#"<script src="/assets/other.js"></script><!-- /assets/scarlett-web-abc.js -->"#,
                    false,
                ),
                (
                    "preload only",
                    r#"<link rel="modulepreload" href="/dioxus/assets/scarlett-web-abc.js">"#,
                    false,
                ),
                (
                    "inert template",
                    r#"<template><script src="/assets/scarlett-web-abc.js"></script></template>"#,
                    false,
                ),
                (
                    "inert noscript",
                    r#"<noscript><script src="/assets/scarlett-web-abc.js"></script></noscript>"#,
                    false,
                ),
                (
                    "non-script type",
                    r#"<script type="application/json" src="/assets/scarlett-web-abc.js"></script>"#,
                    false,
                ),
                (
                    "inactive attribute",
                    r#"<script data-src="/assets/scarlett-web-abc.js"></script>"#,
                    false,
                ),
                (
                    "foreign asset path",
                    r#"<script src="https://example.invalid/assets/scarlett-web-abc.js"></script>"#,
                    false,
                ),
                (
                    "wrong prefix",
                    r#"<script src="/unrelated/assets/scarlett-web-abc.js"></script>"#,
                    false,
                ),
            ] {
                fs::write(ui.join("index.html"), html)?;
                assert_eq!(
                    validate_and_install(&ui, "", None).is_ok(),
                    expected,
                    "{name}"
                );
            }
            Ok(())
        };
        let result = test();
        fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn rejects_snippets_reference_in_loader() {
        let root = unique_tmp_dir("build-web-snippets");
        let ui = root.join("public");
        let assets_dir = ui.join("assets");
        assert!(fs::create_dir_all(&assets_dir).is_ok());

        let manifest = r#"{
            "assets": [
                [{"bundled_path": "scarlett-web-abc123.js"}],
                [{"bundled_path": "scarlett-web_bg-def456.wasm"}]
            ]
        }"#;
        assert!(fs::write(root.join(".manifest.json"), manifest).is_ok());
        assert!(
            fs::write(
                ui.join("index.html"),
                "<script src=\"/assets/scarlett-web-abc123.js\"></script>"
            )
            .is_ok()
        );
        assert!(
            fs::write(
                assets_dir.join("scarlett-web-abc123.js"),
                "import './snippets/foo.js'; fetch('/assets/scarlett-web_bg-def456.wasm');"
            )
            .is_ok()
        );
        assert!(fs::write(assets_dir.join("scarlett-web_bg-def456.wasm"), WASM_FIXTURE).is_ok());

        let err = validate_and_install(&ui, &ui.to_string_lossy(), None).err();
        assert_eq!(
            err.as_deref(),
            Some(
                "Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory."
            )
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_nested_or_empty_asset() {
        let root = unique_tmp_dir("build-web-empty-asset");
        let ui = root.join("public");
        let assets_dir = ui.join("assets");
        assert!(fs::create_dir_all(&assets_dir).is_ok());

        let manifest = r#"{
            "assets": {
                "a": [
                    {"bundled_path": "scarlett-web-abc123.js"},
                    {"bundled_path": "scarlett-web_bg-def456.wasm"},
                    {"bundled_path": "empty.css"}
                ]
            }
        }"#;
        assert!(fs::write(root.join(".manifest.json"), manifest).is_ok());
        assert!(
            fs::write(
                ui.join("index.html"),
                "<script src=\"/assets/scarlett-web-abc123.js\"></script>"
            )
            .is_ok()
        );
        assert!(
            fs::write(
                assets_dir.join("scarlett-web-abc123.js"),
                "fetch('/assets/scarlett-web_bg-def456.wasm');"
            )
            .is_ok()
        );
        assert!(fs::write(assets_dir.join("scarlett-web_bg-def456.wasm"), WASM_FIXTURE).is_ok());
        assert!(fs::write(assets_dir.join("empty.css"), b"").is_ok());

        let err = validate_and_install(&ui, &ui.to_string_lossy(), None).err();
        assert_eq!(
            err.as_deref(),
            Some("Missing or invalid bundled asset: empty.css")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_malformed_wasm_before_installing_bundle() -> Result<(), Box<dyn std::error::Error>> {
        let root = unique_tmp_dir("build-web-corrupt-wasm");
        let test = || -> Result<(), Box<dyn std::error::Error>> {
            let ui = root.join("public");
            let assets = ui.join("assets");
            let dest = root.join("installed");
            fs::create_dir_all(&assets)?;
            fs::write(
                root.join(".manifest.json"),
                r#"{"assets":[[
                {"bundled_path":"scarlett-web-abc.js"},
                {"bundled_path":"scarlett-web_bg-def.wasm"}
            ]]}"#,
            )?;
            fs::write(
                ui.join("index.html"),
                r#"<script src="/assets/scarlett-web-abc.js"></script>"#,
            )?;
            fs::write(
                assets.join("scarlett-web-abc.js"),
                "fetch('/assets/scarlett-web_bg-def.wasm');",
            )?;
            let wasm = assets.join("scarlett-web_bg-def.wasm");
            for (tag, fixture) in [
                ("text", b"wasm".as_slice()),
                ("only header", &WASM_FIXTURE[..8]),
                ("truncated code", &WASM_FIXTURE[..WASM_FIXTURE.len() - 1]),
                (
                    "truncated body within intact section",
                    b"\0asm\x01\0\0\0\x0a\x03\x01\x02\0",
                ),
                (
                    "missing declared second body",
                    b"\0asm\x01\0\0\0\x0a\x04\x02\x02\0\x0b",
                ),
                (
                    "trailing body data",
                    b"\0asm\x01\0\0\0\x0a\x05\x01\x02\0\x0b\0",
                ),
                (
                    "oversized length",
                    b"\0asm\x01\0\0\0\x0a\xff\xff\xff\xff\x10",
                ),
            ] {
                fs::write(&wasm, fixture)?;
                assert!(
                    validate_and_install(&ui, "", Some(&dest)).is_err(),
                    "accepted {tag}"
                );
                assert!(!dest.exists(), "installed files before rejecting {tag}");
            }
            fs::write(&wasm, WASM_FIXTURE)?;
            validate_and_install(&ui, "", Some(&dest))?;
            assert_eq!(
                fs::read(dest.join("assets/scarlett-web_bg-def.wasm"))?,
                WASM_FIXTURE
            );
            Ok(())
        };
        let result = test();
        fs::remove_dir_all(root)?;
        result
    }
}
