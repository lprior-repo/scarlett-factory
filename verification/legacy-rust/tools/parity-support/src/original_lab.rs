use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util::{Result, SupportError, realpath_e, realpath_m};

pub const MARKER_NAME: &str = ".scarlett-replay-lab-marker";
pub const EXPECTED_DB: &str =
    "postgres:\x2f\x2ffactory:factory@127.0.0.1:54347/scarlett_rust_parity";

#[derive(Debug, Clone)]
pub struct OriginalLabConfig {
    pub repo_root: PathBuf,
    pub home: PathBuf,
    pub xdg_cache_home: Option<PathBuf>,
    pub lab_node_modules: PathBuf,
    pub disposable_db: Option<String>,
    pub database_url: Option<String>,
    pub required_vars: Vec<(&'static str, Option<String>)>,
}

impl OriginalLabConfig {
    pub fn from_env(repo_root: PathBuf) -> Result<Self> {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| SupportError::refuse("HOME is not set"))?;
        let xdg_cache_home = env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let lab_node_modules = env::var_os("SCARLETT_LAB_NODE_MODULES")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from("/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules")
            });
        let disposable_db = env::var("SCARLETT_PARITY_DISPOSABLE_DB").ok();
        let database_url = env::var("DATABASE_URL").ok();
        let names = [
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "FACTORY_STATE_SECRET",
            "PGHOST",
            "PGPORT",
            "PGUSER",
            "PGPASSWORD",
        ];
        let required_vars = names.into_iter().map(|n| (n, env::var(n).ok())).collect();
        Ok(Self {
            repo_root,
            home,
            xdg_cache_home,
            lab_node_modules,
            disposable_db,
            database_url,
            required_vars,
        })
    }
}

fn is_excluded_name(name: &str) -> bool {
    name == "target"
        || name == "node_modules"
        || name == ".git"
        || name.starts_with(".env")
        || name == MARKER_NAME
}

fn sync_tree_with_delete(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    let mut keep_names: HashSet<OsString> = HashSet::new();
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_excluded_name(&name_str) {
            continue;
        }
        keep_names.insert(name.clone());
        let from = entry.path();
        let to = dst.join(&name);
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            let target = fs::read_link(&from)?;
            if let Ok(meta) = fs::symlink_metadata(&to) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    fs::remove_dir_all(&to)?;
                } else {
                    fs::remove_file(&to)?;
                }
            }
            symlink(target, &to)?;
        } else if ft.is_dir() {
            if let Ok(meta) = fs::symlink_metadata(&to)
                && (!meta.is_dir() || meta.file_type().is_symlink())
            {
                fs::remove_file(&to)?;
            }
            sync_tree_with_delete(&from, &to)?;
        } else {
            if let Ok(meta) = fs::symlink_metadata(&to) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    fs::remove_dir_all(&to)?;
                } else if meta.file_type().is_symlink() {
                    fs::remove_file(&to)?;
                }
            }
            fs::copy(&from, &to)?;
            let perms = fs::metadata(&from)?.permissions();
            fs::set_permissions(&to, perms)?;
        }
    }

    for entry in fs::read_dir(dst)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_excluded_name(&name_str) {
            continue;
        }
        if !keep_names.contains(&name) {
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

pub fn prepare_original_lab(scratch: &Path, cfg: &OriginalLabConfig) -> Result<PathBuf> {
    if scratch.as_os_str().is_empty() {
        return Err(SupportError::refuse("empty SCRATCH_DIR"));
    }
    if let Ok(meta) = fs::symlink_metadata(scratch)
        && meta.file_type().is_symlink()
    {
        return Err(SupportError::refuse(format!(
            "SCRATCH_DIR {} is a symlink",
            scratch.display()
        )));
    }
    let cache_base = cfg
        .xdg_cache_home
        .clone()
        .unwrap_or_else(|| cfg.home.join(".cache"));
    let lab_parent = cache_base.join("scarlett-replay-labs");
    fs::create_dir_all(&lab_parent)?;

    let parent_real = realpath_e(&lab_parent)?;
    let scratch_real = realpath_m(scratch)?;
    let home_real = realpath_e(&cfg.home)?;
    let repo_root = realpath_e(&cfg.repo_root)?;

    if scratch_real == Path::new("/") {
        return Err(SupportError::refuse("SCRATCH_DIR is /"));
    }
    if scratch_real == home_real {
        return Err(SupportError::refuse("SCRATCH_DIR is $HOME"));
    }
    if scratch_real == parent_real {
        return Err(SupportError::refuse(format!(
            "SCRATCH_DIR is the lab parent {}",
            parent_real.display()
        )));
    }
    let is_direct_child = scratch_real
        .parent()
        .map(|p| p == parent_real)
        .unwrap_or(false)
        && scratch_real.file_name().is_some();
    if !is_direct_child {
        return Err(SupportError::refuse(format!(
            "SCRATCH_DIR must be a direct child of {} (got {})",
            parent_real.display(),
            scratch_real.display()
        )));
    }
    if scratch_real == repo_root {
        return Err(SupportError::refuse("SCRATCH_DIR is the repository root"));
    }
    if repo_root.starts_with(&scratch_real) {
        return Err(SupportError::refuse(format!(
            "SCRATCH_DIR {} contains the repository",
            scratch_real.display()
        )));
    }
    if scratch_real.starts_with(&repo_root) {
        return Err(SupportError::refuse(format!(
            "SCRATCH_DIR {} is inside the repository",
            scratch_real.display()
        )));
    }

    let marker = scratch_real.join(MARKER_NAME);
    if scratch_real.exists() {
        if !scratch_real.is_dir() {
            return Err(SupportError::refuse(format!(
                "SCRATCH_DIR {} exists and is not a directory",
                scratch_real.display()
            )));
        }
        let non_empty = fs::read_dir(&scratch_real)?.next().is_some();
        if non_empty {
            let valid_marker = fs::symlink_metadata(&marker)
                .map(|m| m.is_file() && !m.file_type().is_symlink())
                .unwrap_or(false);
            if !valid_marker {
                return Err(SupportError::refuse(format!(
                    "SCRATCH_DIR {} is non-empty and has no {MARKER_NAME} marker",
                    scratch_real.display()
                )));
            }
        }
    } else {
        fs::create_dir(&scratch_real)?;
    }

    if !marker.exists() {
        fs::write(
            &marker,
            "created by parity-support original-lab; only this directory's contents are synced with --delete\n",
        )?;
    }

    if cfg.disposable_db.as_deref() != Some("yes")
        || cfg.database_url.as_deref() != Some(EXPECTED_DB)
    {
        return Err(SupportError::refuse(format!(
            "set SCARLETT_PARITY_DISPOSABLE_DB=yes and DATABASE_URL={EXPECTED_DB}"
        )));
    }
    for (name, val) in &cfg.required_vars {
        if val.as_deref().unwrap_or("").is_empty() {
            return Err(SupportError::refuse(format!(
                "{name} must be set for the original Factory server"
            )));
        }
    }
    if !cfg.lab_node_modules.is_dir() {
        return Err(SupportError::refuse(format!(
            "missing installed dependencies at {} (run npm ci in the lab first)",
            cfg.lab_node_modules.display()
        )));
    }

    sync_tree_with_delete(&repo_root, &scratch_real)?;

    let nm_link = scratch_real.join("node_modules");
    if let Ok(meta) = fs::symlink_metadata(&nm_link) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir_all(&nm_link)?;
        } else {
            fs::remove_file(&nm_link)?;
        }
    }
    symlink(&cfg.lab_node_modules, &nm_link)?;
    Ok(scratch_real)
}

pub fn run_original_lab(
    scratch: &Path,
    rust_anything_bin: &Path,
    app_args: &[String],
    cfg: &OriginalLabConfig,
) -> Result<()> {
    let scratch_real = prepare_original_lab(scratch, cfg)?;
    let status = Command::new(rust_anything_bin)
        .arg("app")
        .args(app_args)
        .current_dir(&scratch_real)
        .status()?;
    if !status.success() {
        return Err(SupportError::new(
            status.code().unwrap_or(1),
            "rust-anything app failed",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDirGuard;

    fn test_fixture() -> (TempDirGuard, OriginalLabConfig, PathBuf, PathBuf) {
        let tmp = TempDirGuard::new("original-lab-test").unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/index.ts"), "export const ok = true;\n").unwrap();

        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();

        let xdg = tmp.path().join("cache");
        let parent = xdg.join("scarlett-replay-labs");

        let nm = tmp.path().join("node_modules");
        fs::create_dir_all(&nm).unwrap();

        let cfg = OriginalLabConfig {
            repo_root: repo.clone(),
            home,
            xdg_cache_home: Some(xdg),
            lab_node_modules: nm,
            disposable_db: Some("yes".to_string()),
            database_url: Some(EXPECTED_DB.to_string()),
            required_vars: vec![
                (
                    "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
                    Some("test".to_string()),
                ),
                ("FACTORY_STATE_SECRET", Some("test".to_string())),
                ("PGHOST", Some("127.0.0.1".to_string())),
                ("PGPORT", Some("54347".to_string())),
                ("PGUSER", Some("factory".to_string())),
                ("PGPASSWORD", Some("test".to_string())),
            ],
        };
        (tmp, cfg, parent, repo)
    }

    fn sentinel_dir(dir: &Path) {
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/precious.txt"), "keep\n").unwrap();
    }

    fn expect_refused(target: &Path, cfg: &OriginalLabConfig) {
        let err = run_original_lab(
            target,
            Path::new("/bin/true"),
            &["replay".to_string(), ".".to_string()],
            cfg,
        )
        .unwrap_err();
        assert_eq!(
            err.code, 2,
            "expected exit 2, got {}: {}",
            err.code, err.message
        );
    }

    #[test]
    fn original_lab_guard_checks() {
        let (tmp, cfg, parent, repo) = test_fixture();

        expect_refused(Path::new("/"), &cfg);
        expect_refused(&cfg.home, &cfg);
        expect_refused(&parent, &cfg);
        expect_refused(&parent.join("a/b"), &cfg);
        expect_refused(&repo, &cfg);
        expect_refused(repo.parent().unwrap(), &cfg);
        expect_refused(&parent.join("../../.."), &cfg);

        let unmarked = parent.join("unmarked");
        sentinel_dir(&unmarked);
        expect_refused(&unmarked, &cfg);
        assert!(unmarked.join("sub/precious.txt").is_file());

        let outside = tmp.path().join("outside");
        sentinel_dir(&outside);
        fs::create_dir_all(&parent).unwrap();
        symlink(&outside, parent.join("link")).unwrap();
        expect_refused(&parent.join("link"), &cfg);
        assert!(outside.join("sub/precious.txt").is_file());

        let lab = parent.join("lab");
        run_original_lab(
            &lab,
            Path::new("/bin/true"),
            &["replay".to_string(), ".".to_string()],
            &cfg,
        )
        .unwrap();
        assert!(lab.join(MARKER_NAME).is_file());
        assert!(lab.join("src/index.ts").is_file());

        fs::write(lab.join("stray.txt"), "stray\n").unwrap();
        run_original_lab(
            &lab,
            Path::new("/bin/true"),
            &["replay".to_string(), ".".to_string()],
            &cfg,
        )
        .unwrap();
        assert!(!lab.join("stray.txt").exists());
    }
}
