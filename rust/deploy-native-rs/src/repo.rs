use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn is_repo_root(dir: &Path) -> bool {
    dir.join("rust").join("app").join("Cargo.toml").is_file()
        && dir
            .join("deploy")
            .join("systemd")
            .join("scarlett-native.service")
            .is_file()
}

fn find_in_ancestors(start: &Path) -> Option<PathBuf> {
    let mut current = Some(start);
    while let Some(dir) = current {
        if is_repo_root(dir) {
            return Some(fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()));
        }
        current = dir.parent();
    }
    None
}

pub fn locate_repo_root() -> Result<PathBuf, String> {
    if let Some(override_root) = env::var_os("SCARLETT_REPO_ROOT")
        && !override_root.is_empty()
    {
        let path = PathBuf::from(override_root);
        let canon = fs::canonicalize(&path)
            .map_err(|err| format!("Invalid SCARLETT_REPO_ROOT {}: {err}", path.display()))?;
        return Ok(canon);
    }

    if let Ok(exe) = env::current_exe() {
        let exe = fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(dir) = exe.parent()
            && let Some(found) = find_in_ancestors(dir)
        {
            return Ok(found);
        }
    }

    if let Ok(cwd) = env::current_dir()
        && let Some(found) = find_in_ancestors(&cwd)
    {
        return Ok(found);
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(found) = find_in_ancestors(manifest_dir) {
        return Ok(found);
    }

    Err(String::from(
        "Unable to locate Scarlett repository root; set SCARLETT_REPO_ROOT or run from inside the repository.",
    ))
}
