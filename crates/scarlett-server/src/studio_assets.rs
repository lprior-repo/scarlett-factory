use std::path::{Path, PathBuf};

const PACKAGED_BUNDLE: &str = "share/scarlett/studio";

/// Finds the Dioxus bundle shipped with the running executable.
///
/// Linux reports the executable behind the `bin/dev` and `current` links as its
/// release path, so both release layouts resolve from that one path:
/// - `scripts/install-service.sh`: `release.*/ui` beside `release.*/scarlett-native`.
/// - `package-native`: `releases/<id>/share/scarlett/studio` beside `releases/<id>/bin/dev`.
pub(crate) fn installed_dioxus_dist() -> Option<PathBuf> {
    installed_dioxus_dist_at(&std::env::current_exe().ok()?)
}

fn installed_dioxus_dist_at(executable: &Path) -> Option<PathBuf> {
    let directory = executable.parent()?;
    let beside = directory.join("ui");
    let packaged = directory
        .parent()
        .map(|release| release.join(PACKAGED_BUNDLE));
    std::iter::once(beside)
        .chain(packaged)
        .find(|candidate| has_index(candidate))
}

fn has_index(dir: &Path) -> bool {
    dir.join("index.html").is_file()
}

#[cfg(all(test, unix))]
#[path = "studio_install_tests.rs"]
mod install_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::installed_dioxus_dist_at;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use tempfile::TempDir;

    fn assets_only(dir: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dir.join("assets"))?;
        fs::write(dir.join("assets/loader.js"), "loader")
    }

    fn index(dir: &Path) -> std::io::Result<()> {
        fs::write(dir.join("index.html"), "<!doctype html>")
    }

    #[test]
    fn package_native_release_is_found_from_the_resolved_bin_link() -> std::io::Result<()> {
        let id = "20261214T221459Z-0123456789ab-4242";
        let prefix = TempDir::new()?;
        let release = prefix.path().join("releases").join(id);
        fs::create_dir_all(release.join("bin"))?;
        fs::write(release.join("bin/dev"), "server")?;
        fs::create_dir_all(prefix.path().join("bin"))?;
        symlink(format!("releases/{id}"), prefix.path().join("current"))?;
        symlink("../current/bin/dev", prefix.path().join("bin/dev"))?;
        let release = fs::canonicalize(release)?;
        let running = fs::canonicalize(prefix.path().join("bin/dev"))?;
        assert_eq!(running, release.join("bin/dev"));

        let bundle = release.join("share/scarlett/studio");
        assets_only(&bundle)?;
        assert_eq!(installed_dioxus_dist_at(&running), None);
        index(&bundle)?;
        assert_eq!(installed_dioxus_dist_at(&running), Some(bundle));
        Ok(())
    }

    #[test]
    fn user_service_release_is_found_from_the_resolved_current_link() -> std::io::Result<()> {
        let root = TempDir::new()?;
        let release = root.path().join("release.Ab12Cd34");
        fs::create_dir_all(&release)?;
        fs::write(release.join("scarlett-native"), "server")?;
        symlink("release.Ab12Cd34", root.path().join("current"))?;
        let release = fs::canonicalize(release)?;
        let running = fs::canonicalize(root.path().join("current/scarlett-native"))?;
        assert_eq!(running, release.join("scarlett-native"));

        let bundle = release.join("ui");
        assets_only(&bundle)?;
        assert_eq!(installed_dioxus_dist_at(&running), None);
        index(&bundle)?;
        assert_eq!(installed_dioxus_dist_at(&running), Some(bundle));
        Ok(())
    }
}
