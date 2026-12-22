use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::util::{
    JsonValue, Result, RunnerError, canonical_existing, ensure_loopback_only_netns, env_non_empty,
    is_executable, reexec_via_scratch_launcher, repo_root, unique_temp_dir,
};

pub fn run(args: &[String]) -> Result<()> {
    if args.len() != 4 {
        return Err(RunnerError::usage(
            "usage: parity-runner native-http LAB NATIVE_RUST_ANYTHING FRONT_DOOR DIOXUS_PUBLIC_DIR",
        ));
    }
    let mut forward = vec!["native-http".to_string()];
    forward.extend(args.iter().cloned());
    reexec_via_scratch_launcher(&forward)?;

    let repo = repo_root()?;
    let parity_dir = repo.join("rust/parity");
    run_with_paths(
        &parity_dir,
        Path::new(&args[0]),
        Path::new(&args[1]),
        Path::new(&args[2]),
        Path::new(&args[3]),
    )
}

pub fn run_with_paths(
    parity_dir: &Path,
    lab_arg: &Path,
    recorder_arg: &Path,
    candidate_arg: &Path,
    public_dir_arg: &Path,
) -> Result<()> {
    let pg_port = env_non_empty("SCARLETT_PARITY_PG_PORT").ok_or_else(|| {
        RunnerError::usage("SCARLETT_PARITY_PG_PORT must be set for native-http replay.")
    })?;
    let db_name =
        env_non_empty("SCARLETT_PARITY_DB").unwrap_or_else(|| "scarlett_rust_parity".to_string());
    let expected_db = format!("postgres://factory:factory@127.0.0.1:{pg_port}/{db_name}");
    if env_non_empty("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Some("yes")
        || env_non_empty("DATABASE_URL").as_deref() != Some(expected_db.as_str())
    {
        return Err(RunnerError::usage(
            "The native HTTP replay requires the isolated Scarlett parity database.",
        ));
    }

    ensure_loopback_only_netns()?;

    let lab = canonical_existing(lab_arg)?;
    let recorder = canonical_existing(recorder_arg)?;
    let candidate = canonical_existing(candidate_arg)?;
    let ui_dist = canonical_existing(public_dir_arg)?;
    if !is_executable(&recorder) || !is_executable(&candidate) || !lab.is_dir() {
        return Err(RunnerError::usage(
            "Invalid lab, recorder, or candidate path for native-http replay.",
        ));
    }

    let index_html = fs::read_to_string(ui_dist.join("index.html")).map_err(|err| {
        RunnerError::usage(format!(
            "Failed to read {}/index.html: {err}",
            ui_dist.display()
        ))
    })?;
    let loader = extract_dioxus_loader(&index_html).ok_or_else(|| {
        RunnerError::usage("The Dioxus bundle index did not name a release JavaScript loader.")
    })?;

    let tmp_base = env_non_empty("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let original_home = unique_temp_dir(&tmp_base, "original-home")?;
    let recording = unique_temp_dir(&tmp_base, "native-http-replay")?;
    let inputs = recording.join("inputs.jsonl");

    let mut combined = fs::read_to_string(parity_dir.join("intake-inputs.jsonl"))?;
    if !combined.ends_with('\n') && !combined.is_empty() {
        combined.push('\n');
    }
    let extra_lines = [
        r#"{"name":"native-ui-root","method":"GET","path":"/"}"#,
        r#"{"name":"native-ui-index","method":"GET","path":"/index.html"}"#,
        r#"{"name":"native-ui-index-with-origin","method":"GET","path":"/index.html","headers":{"Origin":"https://example.test"}}"#,
        r#"{"name":"native-ui-index-with-loopback-origin","method":"GET","path":"/index.html","headers":{"Origin":"http://localhost:5173"}}"#,
        r#"{"name":"native-ui-deep-link","method":"GET","path":"/factories/example/boards/work","headers":{"Accept":"text/html"}}"#,
        r#"{"name":"native-ui-api-not-intercepted","method":"GET","path":"/web/config/features","headers":{"Accept":"text/html"}}"#,
        r#"{"name":"native-ui-health-not-intercepted","method":"GET","path":"/health","headers":{"Accept":"text/html"}}"#,
    ];
    for line in extra_lines {
        combined.push_str(line);
        combined.push('\n');
    }
    combined.push_str(&format!(
        "{{\"name\":\"native-ui-loader\",\"method\":\"GET\",\"path\":\"/{loader}\"}}\n"
    ));
    fs::write(&inputs, combined)?;

    println!("Native HTTP recording: {}", recording.display());

    let record_status = Command::new(&recorder)
        .env(
            "GITHUB_ACCESS_TOKEN",
            "scarlett-parity-synthetic-github-token",
        )
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("SCARLETTCODE_UI_DIST", &ui_dist)
        .args([
            "app",
            "record",
            &recording.to_string_lossy(),
            "--name",
            "spa-intake",
            "--http",
            "--inputs",
            &inputs.to_string_lossy(),
            "--no-traps",
            "--ready",
            "GET /health",
            "--ready-timeout",
            "120",
            "--",
            "env",
            &format!("HOME={}", original_home.display()),
            "SCARLETT_AUTO_REFRESH_PROVIDERS=false",
            "SCARLETT_PARITY_NATIVE_ONLY=yes",
            "SCARLETT_PARITY_DISPOSABLE_DB=yes",
            &format!("DATABASE_URL={expected_db}"),
            &candidate.to_string_lossy(),
        ])
        .status()?;
    if !record_status.success() {
        return Err(RunnerError::fail(
            "recorder app record failed for native-http",
        ));
    }

    let cases = recording.join("rust/app-cases/http");
    let reg_body = fs::read_to_string(cases.join("intake-registered-integration-settings.body"))?;
    if !reg_body.contains("fixture-shared") {
        return Err(RunnerError::fail(
            "Recorded intake-registered-integration-settings.body missing fixture-shared",
        ));
    }
    let rules_body = fs::read_to_string(cases.join("intake-project-rules.body"))?;
    if !rules_body.contains("Everything else goes to Work") {
        return Err(RunnerError::fail(
            "Recorded intake-project-rules.body missing expected rule description",
        ));
    }

    let baseline_replay = Command::new(&recorder)
        .env(
            "GITHUB_ACCESS_TOKEN",
            "scarlett-parity-synthetic-github-token",
        )
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("SCARLETTCODE_UI_DIST", &ui_dist)
        .args(["app", "replay", &recording.to_string_lossy()])
        .status()?;
    if !baseline_replay.success() {
        return Err(RunnerError::fail("Baseline recorder app replay failed"));
    }

    let report_path = recording.join("replay.json");
    let report_file = fs::File::create(&report_path)?;
    let native_status = Command::new(&recorder)
        .env(
            "GITHUB_ACCESS_TOKEN",
            "scarlett-parity-synthetic-github-token",
        )
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("SCARLETT_UI_DIST", &ui_dist)
        .args([
            "app",
            "replay",
            &recording.to_string_lossy(),
            "--build",
            &candidate.to_string_lossy(),
            "--json",
        ])
        .stdout(Stdio::from(report_file))
        .status()?;
    let report_text = fs::read_to_string(&report_path)?;
    print!("{report_text}");
    if !native_status.success() {
        return Err(RunnerError::fail("Native HTTP replay failed"));
    }

    let parsed = JsonValue::parse(&report_text)?;
    let fallback_cases = parsed
        .get("fallback")
        .and_then(|f| f.get("cases"))
        .and_then(JsonValue::as_u64);
    if fallback_cases != Some(0) {
        return Err(RunnerError::fail(format!(
            "Expected fallback.cases == 0, got {fallback_cases:?}"
        )));
    }
    Ok(())
}

pub fn extract_dioxus_loader(index_html: &str) -> Option<String> {
    let needle = "src=\"/";
    let mut rest = index_html;
    while let Some(idx) = rest.find(needle) {
        let after = &rest[idx + needle.len()..];
        let trimmed = after.strip_prefix("./").unwrap_or(after);
        if let Some(end) = trimmed.find('"') {
            let candidate = &trimmed[..end];
            if candidate.starts_with("assets/")
                && candidate.ends_with(".js")
                && !candidate.contains(' ')
            {
                return Some(candidate.to_string());
            }
        }
        rest = after;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_dioxus_loader_variants() {
        assert_eq!(
            extract_dioxus_loader(r#"<script type="module" src="/assets/app-1234.js"></script>"#),
            Some("assets/app-1234.js".to_string())
        );
        assert_eq!(
            extract_dioxus_loader(r#"<script src="/./assets/bundle.js"></script>"#),
            Some("assets/bundle.js".to_string())
        );
        assert_eq!(
            extract_dioxus_loader(r#"<script src="/other/app.js"></script>"#),
            None
        );
    }
}
