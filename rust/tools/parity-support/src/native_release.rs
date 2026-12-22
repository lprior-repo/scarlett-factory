use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util::{Result, SupportError, realpath_m};

pub fn launch_native_release(
    repo_root: &Path,
    build_only: bool,
    args: &[String],
) -> Result<Option<PathBuf>> {
    let target_dir = match env::var_os("CARGO_TARGET_DIR") {
        Some(val) if !val.is_empty() => Some(realpath_m(Path::new(&val))?),
        _ => None,
    };

    let mut build_cmd = Command::new("cargo");
    build_cmd
        .args([
            "build",
            "--release",
            "--locked",
            "--manifest-path",
            repo_root.join("Cargo.toml").to_str().ok_or_else(|| {
                SupportError::fail("repository Cargo manifest path is not valid UTF-8")
            })?,
            "--package",
            "scarlett-server",
            "--bin",
            "dev",
        ])
        .current_dir(repo_root)
        .env("RUSTC_WRAPPER", "")
        .env("CARGO_NET_OFFLINE", "true");
    if let Some(ref td) = target_dir {
        build_cmd.env("CARGO_TARGET_DIR", td);
    }
    let status = build_cmd.status()?;
    if !status.success() {
        return Err(SupportError::new(
            status.code().unwrap_or(1),
            "cargo build --release --locked --bin dev failed",
        ));
    }

    let binary = target_dir
        .unwrap_or_else(|| repo_root.join("target"))
        .join("release/dev");
    if build_only {
        return Ok(Some(binary));
    }

    let run_status = Command::new(&binary)
        .args(args)
        .env("PATH", "/nonexistent")
        .status()?;
    if !run_status.success() {
        return Err(SupportError::new(
            run_status.code().unwrap_or(1),
            "native release binary exited with error",
        ));
    }
    Ok(None)
}
