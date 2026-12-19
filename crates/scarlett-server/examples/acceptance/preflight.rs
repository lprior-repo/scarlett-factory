use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus};

const CC: &str = "/usr/bin/cc";
const GCC: &str = "/usr/bin/gcc";
const BWRAP: &str = "/usr/bin/bwrap";
const ALTERNATIVES: &str = "/etc/alternatives";
const OVERLAY_ENV: &str = "SCARLETT_CC_OVERLAY";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Preflight {
    pub(super) missing: Vec<String>,
    pub(super) unresolved: Vec<String>,
}

impl Preflight {
    pub(super) fn failed(&self) -> bool {
        !self.missing.is_empty() || !self.unresolved.is_empty()
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "missing": self.missing,
            "unresolved": self.unresolved,
        })
    }

    pub(super) fn error(&self) -> String {
        let mut parts = Vec::new();
        if !self.missing.is_empty() {
            parts.push(format!("missing tools: {}", self.missing.join(", ")));
        }
        if !self.unresolved.is_empty() {
            parts.push(format!("preflight errors: {}", self.unresolved.join(", ")));
        }
        parts.join("; ")
    }
}

pub(super) enum Start {
    Continue,
    Reexecuted(ExitCode),
}

fn executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.mode() & 0o111 != 0)
}

fn alternatives_chain_under(link: &Path, alternatives: &Path) -> bool {
    let mut visited = 0;
    let mut current = link.to_owned();
    loop {
        let metadata = match std::fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(_) => return false,
        };
        if !metadata.file_type().is_symlink() {
            return false;
        }
        if current.starts_with(alternatives) {
            return true;
        }
        match std::fs::read_link(&current) {
            Ok(target) => {
                current = if target.is_absolute() {
                    target.clone()
                } else {
                    current
                        .parent()
                        .map(|parent| parent.join(&target))
                        .unwrap_or(target)
                };
                visited += 1;
                if visited > 8 {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

pub(super) fn check() -> Preflight {
    let mut missing = Vec::new();
    let mut unresolved = Vec::new();
    for path in [CC, GCC, BWRAP] {
        if !executable(Path::new(path)) {
            missing.push(path.to_owned());
        }
    }
    if let Err(message) = namespace_probe() {
        unresolved.push(message);
    }
    Preflight { missing, unresolved }
}

fn namespace_probe() -> Result<(), String> {
    let output = Command::new(BWRAP)
        .args([
            "--unshare-user",
            "--bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--",
            "/usr/bin/true",
        ])
        .output()
        .map_err(|error| format!("cannot run {BWRAP}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "user namespaces unavailable: bwrap --unshare-user exited {}",
        output.status.code().unwrap_or(-1)
    ))
}

fn overlay_argv(executable: &Path, root: &Path) -> Vec<OsString> {
    vec![
        "--unshare-user".into(),
        "--bind".into(),
        "/".into(),
        "/".into(),
        "--dev".into(),
        "/dev".into(),
        "--overlay-src".into(),
        "/usr/bin".into(),
        "--overlay-src".into(),
        root.as_os_str().to_owned(),
        "--ro-overlay".into(),
        "/usr/bin".into(),
        "--".into(),
        executable.as_os_str().to_owned(),
    ]
}

fn exit_code(status: ExitStatus) -> ExitCode {
    match status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(code) if (1..=255).contains(&code) => ExitCode::from(code as u8),
        _ => ExitCode::FAILURE,
    }
}

fn reexec() -> Result<ExitCode> {
    let root = tempfile::Builder::new()
        .prefix("scarlett-cc")
        .permissions(0o755)
        .tempdir()
        .context("could not create compiler overlay directory")?;
    std::os::unix::fs::symlink(GCC, root.path().join("cc"))
        .context("could not create compiler overlay link")?;
    let executable = std::env::current_exe().context("could not locate acceptance driver")?;
    let status = Command::new(BWRAP)
        .args(overlay_argv(&executable, root.path()))
        .args(std::env::args_os().skip(1))
        .env(OVERLAY_ENV, "1")
        .status()
        .context("could not run acceptance driver in compiler overlay")?;
    Ok(exit_code(status))
}

fn failure(report: &mut Value, findings: &Preflight) -> anyhow::Error {
    report["preflight"] = findings.to_json();
    anyhow::anyhow!(
        "host compiler and namespace preflight failed: {}",
        findings.error()
    )
}

pub(super) fn start(report: &mut Value) -> Result<Start> {
    let findings = check();
    if findings.failed() {
        return Err(failure(report, &findings));
    }
    if !alternatives_chain_under(Path::new(CC), Path::new(ALTERNATIVES)) {
        return Ok(Start::Continue);
    }
    if std::env::var_os(OVERLAY_ENV).is_some() {
        let findings = Preflight {
            missing: Vec::new(),
            unresolved: vec![format!(
                "{CC} still resolves through {ALTERNATIVES} inside the compiler overlay"
            )],
        };
        return Err(failure(report, &findings));
    }
    reexec().map(Start::Reexecuted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("preflight-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn direct_symlink_to_executable_passes() {
        let dir = scratch("direct");
        fs::write(dir.join("gcc"), "#!/bin/sh\n").unwrap();
        let mut perms = fs::metadata(dir.join("gcc")).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(dir.join("gcc"), perms).unwrap();
        symlink(dir.join("gcc"), dir.join("cc")).unwrap();
        assert!(executable(&dir.join("cc")));
        assert!(!alternatives_chain_under(
            &dir.join("cc"),
            Path::new(ALTERNATIVES)
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn alternatives_chain_is_detected() {
        let dir = scratch("alternatives");
        fs::write(dir.join("gcc"), "x").unwrap();
        let alt = dir.join("etc/alternatives");
        fs::create_dir_all(&alt).unwrap();
        symlink(dir.join("gcc"), alt.join("cc")).unwrap();
        symlink(alt.join("cc"), dir.join("cc")).unwrap();
        assert!(alternatives_chain_under(&dir.join("cc"), &alt));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn relative_symlink_chain_follows_parent() {
        let dir = scratch("relative");
        fs::write(dir.join("gcc"), "x").unwrap();
        symlink(dir.join("gcc"), dir.join("real")).unwrap();
        symlink(Path::new("real"), dir.join("cc")).unwrap();
        assert!(!alternatives_chain_under(
            &dir.join("cc"),
            Path::new("/nonexistent/alternatives")
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_link_is_not_a_chain() {
        let dir = scratch("missing");
        assert!(!alternatives_chain_under(
            &dir.join("absent"),
            Path::new(ALTERNATIVES)
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deep_chains_stop() {
        let dir = scratch("deep");
        let mut prev = dir.join("gcc");
        fs::write(&prev, "x").unwrap();
        for index in 0..20 {
            let next = dir.join(format!("link{index}"));
            symlink(&prev, &next).unwrap();
            prev = next;
        }
        assert!(!alternatives_chain_under(&prev, Path::new(ALTERNATIVES)));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_tools_are_collected() {
        let mut report = Preflight {
            missing: vec!["/usr/bin/gcc".into()],
            unresolved: vec![],
        };
        assert!(report.failed());
        let value = report.to_json();
        assert_eq!(value["missing"][0], "/usr/bin/gcc");
        assert_eq!(value["unresolved"].as_array().map(Vec::len), Some(0));
        report.unresolved.push("user namespaces unavailable".into());
        let message = report.error();
        assert!(message.contains("missing tools: /usr/bin/gcc"));
        assert!(message.contains("preflight errors: user namespaces unavailable"));
    }

    #[test]
    fn overlay_uses_direct_compiler_symlink() {
        let argv = overlay_argv(
            Path::new("/target/debug/examples/acceptance"),
            Path::new("/tmp/scarlett-cc"),
        );
        let expected: Vec<OsString> = [
            "--unshare-user",
            "--bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--overlay-src",
            "/usr/bin",
            "--overlay-src",
            "/tmp/scarlett-cc",
            "--ro-overlay",
            "/usr/bin",
            "--",
            "/target/debug/examples/acceptance",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        assert_eq!(argv, expected);
    }

    #[test]
    fn executable_check_rejects_non_executable() {
        let dir = scratch("perms");
        fs::write(dir.join("gcc"), "x").unwrap();
        let mut perms = fs::metadata(dir.join("gcc")).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(dir.join("gcc"), perms).unwrap();
        assert!(!executable(&dir.join("gcc")));
        let _ = fs::remove_dir_all(dir);
    }
}
