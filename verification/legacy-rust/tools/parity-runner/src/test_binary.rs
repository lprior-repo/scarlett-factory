use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util::{
    JsonValue, Result, RunnerError, canonical_existing, env_non_empty, home_dir, is_executable,
    reexec_via_scratch_launcher, repo_root, set_mode, sha256_file, unique_temp_dir,
};

pub fn run(args: &[String]) -> Result<()> {
    let inner = args.first().map(String::as_str) == Some("--inner");
    if !inner {
        let mut forward = vec!["test-binary".to_string(), "--inner".to_string()];
        forward.extend(args.iter().cloned());
        reexec_via_scratch_launcher(&forward)?;
    }
    run_inner()
}

fn run_inner() -> Result<()> {
    let repo = repo_root()?;
    let home = home_dir()?;
    let current_path = env::var("PATH").unwrap_or_default();
    let cargo_bin_dir = home.join(".cargo/bin");
    let full_path = if current_path.is_empty() {
        cargo_bin_dir.display().to_string()
    } else {
        format!("{}:{current_path}", cargo_bin_dir.display())
    };

    let manifest = repo.join("crates/scarlett-server/Cargo.toml");
    let output = Command::new("cargo")
        .env("PATH", &full_path)
        .args([
            "test",
            "--locked",
            "--offline",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--bin",
            "dev",
            "--no-run",
            "--message-format=json",
        ])
        .output()?;

    let stderr_str = String::from_utf8_lossy(&output.stderr);
    if !stderr_str.is_empty() {
        eprint!("{stderr_str}");
    }
    if !output.status.success() {
        return Err(RunnerError::fail(
            "cargo test --no-run -p scarlett-server --bin dev failed",
        ));
    }

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let bin_path = extract_dev_test_binary(&stdout_str)?;
    if !is_executable(&bin_path) {
        return Err(RunnerError::fail(format!(
            "Built dev test binary is not executable: {}",
            bin_path.display()
        )));
    }

    let cache_base = env_non_empty("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"));
    let bin_dir_raw = cache_base.join("scarlett-dev-bin");
    fs::create_dir_all(&bin_dir_raw)?;
    let bin_dir = canonical_existing(&bin_dir_raw)?;

    let stage_dir = unique_temp_dir(&bin_dir, ".dev-test-stage")?;
    let staged = stage_dir.join("dev-test-replay");
    let publish_result = (|| -> Result<PathBuf> {
        fs::copy(&bin_path, &staged)?;
        set_mode(&staged, 0o555)?;
        let digest = sha256_file(&staged)?;
        let published = bin_dir.join(format!("dev-test-replay-{digest}"));
        if fs::hard_link(&staged, &published).is_err() {
            verify_cached_entry(&published, &digest)?;
        }
        Ok(published)
    })();
    let _ = fs::remove_dir_all(&stage_dir);

    let published = publish_result?;
    println!("{}", published.display());
    Ok(())
}

pub fn extract_dev_test_binary(cargo_json_stdout: &str) -> Result<PathBuf> {
    for line in cargo_json_stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = JsonValue::parse(trimmed) else {
            continue;
        };
        if val.get("reason").and_then(JsonValue::as_str) != Some("compiler-artifact") {
            continue;
        }
        let is_test = val
            .get("profile")
            .and_then(|p| p.get("test"))
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        if !is_test {
            continue;
        }
        let is_dev_bin = val
            .get("target")
            .is_some_and(|target| target.get("name").and_then(JsonValue::as_str) == Some("dev"));
        if !is_dev_bin {
            continue;
        }
        let is_bin = val
            .get("target")
            .and_then(|t| t.get("kind"))
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().any(|k| k.as_str() == Some("bin")))
            .unwrap_or(false);
        if !is_bin {
            continue;
        }
        if let Some(exe) = val.get("executable").and_then(JsonValue::as_str) {
            return Ok(PathBuf::from(exe));
        }
    }
    Err(RunnerError::fail(
        "Could not locate the dev binary test executable from cargo JSON output",
    ))
}

fn verify_cached_entry(published: &Path, expected_digest: &str) -> Result<()> {
    let meta = fs::symlink_metadata(published).map_err(|_| {
        RunnerError::fail(format!(
            "replay-test-binary: refusing unusable cache entry {}",
            published.display()
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(RunnerError::fail(format!(
            "replay-test-binary: refusing unusable cache entry {}",
            published.display()
        )));
    }
    let mode = meta.permissions().mode();
    let is_exec = (mode & 0o111) != 0;
    let is_writable = (mode & 0o222) != 0;
    if !is_exec || is_writable {
        return Err(RunnerError::fail(format!(
            "replay-test-binary: refusing unusable cache entry {}",
            published.display()
        )));
    }
    let existing = sha256_file(published)?;
    if existing != expected_digest {
        return Err(RunnerError::fail(format!(
            "replay-test-binary: refusing unusable cache entry {}",
            published.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bin_test_executable_from_cargo_json() {
        let sample = r#"{"reason":"compiler-artifact","profile":{"test":true},"target":{"name":"dev","kind":["bin"]},"executable":"/tmp/dev_bin_test"}
{"reason":"compiler-artifact","profile":{"test":true},"target":{"name":"other","kind":["bin"]},"executable":"/tmp/other_bin_test"}"#;
        let found = extract_dev_test_binary(sample);
        assert!(found.is_ok());
        if let Ok(path) = found {
            assert_eq!(path, PathBuf::from("/tmp/dev_bin_test"));
        }
    }
}
