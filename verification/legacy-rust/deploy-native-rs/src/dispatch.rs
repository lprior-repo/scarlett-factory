use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::repo::locate_repo_root;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VelvetTarget {
    Feed,
    Merge,
}

impl VelvetTarget {
    pub fn manifest_rel_path(self) -> &'static str {
        match self {
            Self::Feed => "verification/legacy-rust/velvet-feeder-rs/Cargo.toml",
            Self::Merge => "verification/legacy-rust/velvet-merge-rs/Cargo.toml",
        }
    }

    pub fn manifest_path(self, repo_root: &Path) -> PathBuf {
        repo_root.join(self.manifest_rel_path())
    }

    fn binary_name(self) -> &'static str {
        match self {
            Self::Feed => "velvet-feeder",
            Self::Merge => "velvet-merge",
        }
    }
}

pub fn build_cargo_command(
    repo_root: &Path,
    target: VelvetTarget,
    args: &[OsString],
) -> Result<Command, String> {
    let manifest = target.manifest_path(repo_root);
    if !manifest.is_file() {
        return Err(format!("Missing manifest {}", manifest.display()));
    }
    let mut cmd = Command::new("cargo");
    cmd.arg("run")
        .arg("--release")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--bin")
        .arg(target.binary_name())
        .arg("--")
        .args(args);
    Ok(cmd)
}

pub fn exec_velvet(target: VelvetTarget, args: &[OsString]) -> ExitCode {
    let repo_root = match locate_repo_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let mut cmd = match build_cargo_command(&repo_root, target, args) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    exec_command(&mut cmd)
}

#[cfg(unix)]
fn exec_command(cmd: &mut Command) -> ExitCode {
    use std::os::unix::process::CommandExt;

    let err = cmd.exec();
    eprintln!("Failed to exec cargo: {err}");
    ExitCode::FAILURE
}

#[cfg(not(unix))]
fn exec_command(cmd: &mut Command) -> ExitCode {
    match cmd.status() {
        Ok(status) => match status.code() {
            Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            None => ExitCode::FAILURE,
        },
        Err(err) => {
            eprintln!("Failed to run cargo: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{VelvetTarget, build_cargo_command};
    use std::ffi::OsString;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn builds_feed_and_merge_cargo_invocations() -> Result<(), Box<dyn std::error::Error>> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!("deploy-native-dispatch-{stamp}"));
        fs::create_dir_all(root.join("verification/legacy-rust/velvet-feeder-rs"))?;
        fs::create_dir_all(root.join("verification/legacy-rust/velvet-merge-rs"))?;
        fs::write(root.join("verification/legacy-rust/velvet-feeder-rs/Cargo.toml"), "[package]\n")?;
        fs::write(root.join("verification/legacy-rust/velvet-merge-rs/Cargo.toml"), "[package]\n")?;

        let feed_args = vec![OsString::from("feed"), OsString::from("--once")];
        let feed_cmd = build_cargo_command(&root, VelvetTarget::Feed, &feed_args)?;
        let feed_collected: Vec<OsString> = feed_cmd
            .get_args()
            .map(std::ffi::OsStr::to_os_string)
            .collect();
        assert_eq!(feed_cmd.get_program(), "cargo");
        assert_eq!(
            feed_collected,
            vec![
                OsString::from("run"),
                OsString::from("--release"),
                OsString::from("--locked"),
                OsString::from("--manifest-path"),
                root.join("verification/legacy-rust/velvet-feeder-rs/Cargo.toml")
                    .into_os_string(),
                OsString::from("--bin"),
                OsString::from("velvet-feeder"),
                OsString::from("--"),
                OsString::from("feed"),
                OsString::from("--once"),
            ]
        );

        let merge_args = vec![OsString::from("merge")];
        let merge_cmd = build_cargo_command(&root, VelvetTarget::Merge, &merge_args)?;
        let merge_collected: Vec<OsString> = merge_cmd
            .get_args()
            .map(std::ffi::OsStr::to_os_string)
            .collect();
        assert_eq!(
            merge_collected,
            vec![
                OsString::from("run"),
                OsString::from("--release"),
                OsString::from("--locked"),
                OsString::from("--manifest-path"),
                root.join("verification/legacy-rust/velvet-merge-rs/Cargo.toml")
                    .into_os_string(),
                OsString::from("--bin"),
                OsString::from("velvet-merge"),
                OsString::from("--"),
                OsString::from("merge"),
            ]
        );

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
