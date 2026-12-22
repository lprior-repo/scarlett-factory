use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn is_repo_root(dir: &Path) -> bool {
    dir.join("crates")
        .join("scarlett-server")
        .join("Cargo.toml")
        .is_file()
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
        if !is_repo_root(&canon) {
            return Err(format!(
                "SCARLETT_REPO_ROOT {} does not contain crates/scarlett-server/Cargo.toml and the native systemd unit",
                canon.display()
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::{find_in_ancestors, is_repo_root};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn identifies_server_crate_layout_not_legacy_app_path() -> Result<(), Box<dyn std::error::Error>>
    {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!("deploy-native-repo-{stamp}"));
        let new_layout = root.join("new");
        let legacy_layout = root.join("legacy");
        fs::create_dir_all(new_layout.join("crates/scarlett-server"))?;
        fs::create_dir_all(new_layout.join("deploy/systemd"))?;
        fs::write(
            new_layout.join("crates/scarlett-server/Cargo.toml"),
            "[package]\n",
        )?;
        fs::write(
            new_layout.join("deploy/systemd/scarlett-native.service"),
            "[Unit]\n",
        )?;
        fs::create_dir_all(legacy_layout.join("rust/app"))?;
        fs::create_dir_all(legacy_layout.join("deploy/systemd"))?;
        fs::write(legacy_layout.join("rust/app/Cargo.toml"), "[package]\n")?;
        fs::write(
            legacy_layout.join("deploy/systemd/scarlett-native.service"),
            "[Unit]\n",
        )?;

        assert!(is_repo_root(&new_layout));
        assert!(!is_repo_root(&legacy_layout));
        let nested = new_layout.join("crates/scarlett-server/src");
        fs::create_dir_all(&nested)?;
        assert_eq!(
            find_in_ancestors(&nested),
            Some(fs::canonicalize(&new_layout)?)
        );

        fs::remove_dir_all(root)?;
        Ok(())
    }
}
