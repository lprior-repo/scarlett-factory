//! Default Factory SPA directory when `MASTRACODE_UI_DIST` is unset.
//!
//! Mirrors the original `resolveFactoryUIDevDist` (`node_modules/mastra/dist/index.js:1082`):
//! a project-local `<mastra public>/factory/index.html` wins. Otherwise the SPA is the
//! `dist/factory` of the pinned Mastra CLI, packaged by `scripts/build-studio-assets.sh`:
//!   1. `<exe>/../share/scarlett/studio` (installed by `--out <prefix>/share/scarlett/studio`);
//!   2. `${XDG_CACHE_HOME:-$HOME/.cache}/scarlett/studio` (the script's default output).
//!
//! Nothing here runs Node or the network, and Cargo builds do not package the SPA.
//! `None` means no SPA is mounted.

use std::path::{Path, PathBuf};

use crate::launch_environment;

const PROJECT_PUBLIC_FACTORY: &str = "src/mastra/public/factory";

/// Returns the SPA directory to serve when no explicit override is configured.
pub(crate) fn default_dist(project_root: &Path) -> Option<PathBuf> {
    resolve(
        project_root,
        installed_dir().as_deref(),
        cache_dir().as_deref(),
    )
}

fn resolve(project_root: &Path, installed: Option<&Path>, cache: Option<&Path>) -> Option<PathBuf> {
    let project = project_root.join(PROJECT_PUBLIC_FACTORY);
    if has_index(&project) {
        return Some(project);
    }
    installed
        .into_iter()
        .chain(cache)
        .find(|candidate| has_index(candidate))
        .map(Path::to_path_buf)
}

fn installed_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("../share/scarlett/studio"))
}

fn cache_dir() -> Option<PathBuf> {
    let base = match launch_environment::var("XDG_CACHE_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(launch_environment::var("HOME")?).join(".cache"),
    };
    Some(base.join("scarlett/studio"))
}

fn has_index(dir: &Path) -> bool {
    dir.join("index.html").is_file()
}

#[cfg(test)]
mod tests {
    use super::resolve;
    use std::fs;
    use tempfile::TempDir;

    fn spa(dir: &std::path::Path) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("index.html"), "<!doctype html>")
    }

    #[test]
    fn project_local_build_wins_over_packaged_copies() -> std::io::Result<()> {
        let root = TempDir::new()?;
        let installed = TempDir::new()?;
        let cache = TempDir::new()?;
        spa(&root.path().join("src/mastra/public/factory"))?;
        spa(installed.path())?;
        spa(cache.path())?;
        let chosen = resolve(root.path(), Some(installed.path()), Some(cache.path()));
        assert_eq!(chosen, Some(root.path().join("src/mastra/public/factory")));
        Ok(())
    }

    #[test]
    fn installed_copy_is_used_before_cached_copy() -> std::io::Result<()> {
        let root = TempDir::new()?;
        let installed = TempDir::new()?;
        let cache = TempDir::new()?;
        spa(installed.path())?;
        spa(cache.path())?;
        assert_eq!(
            resolve(root.path(), Some(installed.path()), Some(cache.path())),
            Some(installed.path().to_path_buf())
        );
        Ok(())
    }

    #[test]
    fn cached_build_is_the_fallback_without_an_install() -> std::io::Result<()> {
        let root = TempDir::new()?;
        let cache = TempDir::new()?;
        spa(cache.path())?;
        assert_eq!(
            resolve(root.path(), None, Some(cache.path())),
            Some(cache.path().to_path_buf())
        );
        Ok(())
    }

    #[test]
    fn no_index_anywhere_mounts_no_spa() -> std::io::Result<()> {
        let root = TempDir::new()?;
        let cache = TempDir::new()?;
        assert_eq!(resolve(root.path(), None, Some(cache.path())), None);
        Ok(())
    }
}
