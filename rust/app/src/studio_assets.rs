use std::path::{Path, PathBuf};

use crate::launch_environment;

const PROJECT_PUBLIC_FACTORY: &str = "src/mastra/public/factory";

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

pub(crate) fn installed_dioxus_dist() -> Option<PathBuf> {
    installed_dir().filter(|path| has_index(path))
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
