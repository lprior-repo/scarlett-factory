use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::util::{Result, SupportError, is_executable, json_extract_string_field, realpath_e};

pub fn build_fake_provider(parity_root: &Path) -> Result<PathBuf> {
    if let Ok(explicit) = env::var("FAKE_PROVIDER_SERVER")
        && !explicit.is_empty()
    {
        return Ok(realpath_e(Path::new(&explicit))?);
    }
    let manifest = parity_root.join("fake-provider/Cargo.toml");
    let build_status = Command::new("cargo")
        .args(["build", "--locked", "--release", "--manifest-path"])
        .arg(&manifest)
        .stdout(Stdio::from(std::io::stderr()))
        .status()?;
    if !build_status.success() {
        return Err(SupportError::new(
            build_status.code().unwrap_or(1),
            "failed to build fake-provider",
        ));
    }

    let meta_out = Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()?;
    if !meta_out.status.success() {
        return Err(SupportError::new(
            meta_out.status.code().unwrap_or(1),
            "cargo metadata failed",
        ));
    }
    let meta_json = String::from_utf8_lossy(&meta_out.stdout);
    let target_dir = json_extract_string_field(&meta_json, "target_directory")
        .ok_or_else(|| SupportError::fail("missing target_directory in cargo metadata"))?;
    let binary = PathBuf::from(target_dir).join("release/fake-provider");
    if !is_executable(&binary) {
        return Err(SupportError::new(
            2,
            format!("fake-provider binary missing: {}", binary.display()),
        ));
    }
    Ok(binary)
}
