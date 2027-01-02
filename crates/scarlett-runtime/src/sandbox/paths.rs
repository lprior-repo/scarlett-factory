use std::path::{Component, Path, PathBuf};

use crate::sandbox::{AllowedRoots, SandboxError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    Worktree,
    Temp,
}

impl Root {
    fn path(self, scope: &Scope) -> &Path {
        match self {
            Root::Worktree => scope.worktree(),
            Root::Temp => scope.temp(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    worktree: PathBuf,
    temp: PathBuf,
}

impl Scope {
    pub fn new(roots: AllowedRoots) -> Result<Self, SandboxError> {
        let worktree = canonical_root(roots.worktree)?;
        let temp = canonical_root(roots.temp)?;
        // The per-job temp overlay (workspace snapshot plus writable
        // scratch) is created under the temp root. When that root sits
        // inside the worktree, the read-only source snapshot copies the
        // overlay itself and every job dies on the digest recheck, so
        // the two roots must stay disjoint.
        if temp.starts_with(&worktree) || worktree.starts_with(&temp) {
            return Err(SandboxError::PathEscape { path: temp });
        }
        Ok(Self { worktree, temp })
    }

    pub fn worktree(&self) -> &Path {
        &self.worktree
    }

    pub fn temp(&self) -> &Path {
        &self.temp
    }

    pub fn validate(&self, path: &Path, root: Root) -> Result<PathBuf, SandboxError> {
        if !path.is_absolute() {
            return Err(SandboxError::NotAbsolute {
                path: path.to_path_buf(),
            });
        }
        if path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
        {
            return Err(SandboxError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        let resolved = path.canonicalize().map_err(|_| SandboxError::PathEscape {
            path: path.to_path_buf(),
        })?;
        if !resolved.starts_with(root.path(self)) {
            return Err(SandboxError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        Ok(resolved)
    }

    pub(crate) fn cargo_directory(&self, directory: &Path) -> Result<PathBuf, SandboxError> {
        let mut path = self.worktree.clone();
        for component in directory.components() {
            match component {
                Component::Normal(name) if !name.eq_ignore_ascii_case(".git") => path.push(name),
                _ => {
                    return Err(SandboxError::PathEscape {
                        path: directory.into(),
                    });
                }
            }
            if path.is_symlink() {
                return Err(SandboxError::PathEscape { path });
            }
        }
        if directory.as_os_str().is_empty()
            || !["Cargo.toml", "Cargo.lock"].iter().all(|file| {
                let entry = path.join(file);
                !entry.is_symlink() && entry.is_file()
            })
        {
            return Err(SandboxError::NotCargoDirectory {
                path: directory.into(),
            });
        }
        self.validate_cwd(&path)
    }

    pub fn validate_cwd(&self, path: &Path) -> Result<PathBuf, SandboxError> {
        let resolved = self.validate(path, Root::Worktree)?;
        if !resolved.is_dir() {
            return Err(SandboxError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        Ok(resolved)
    }
}

fn canonical_root(path: PathBuf) -> Result<PathBuf, SandboxError> {
    if !path.is_absolute() {
        return Err(SandboxError::NotAbsolute { path });
    }
    path.canonicalize()
        .map_err(|_| SandboxError::PathEscape { path })
}

#[cfg(test)]
mod tests {
    use super::{Root, Scope};
    use crate::sandbox::{AllowedRoots, SandboxError};
    use std::error::Error;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    struct Fixture {
        _dir: TempDir,
        base: PathBuf,
        worktree: PathBuf,
        temp: PathBuf,
    }

    fn fixture() -> Result<Fixture, Box<dyn Error>> {
        let dir = TempDir::new()?;
        let base = dir.path().canonicalize()?;
        let worktree = base.join("work").join("sub");
        let temp = base.join("temp");
        fs::create_dir_all(&worktree)?;
        fs::create_dir_all(worktree.join("inner"))?;
        fs::create_dir_all(base.join("work").join("sub-other"))?;
        fs::create_dir_all(&temp)?;
        fs::create_dir_all(temp.join("job"))?;
        symlink("/etc", worktree.join("escape"))?;
        Ok(Fixture {
            _dir: dir,
            base,
            worktree,
            temp,
        })
    }

    #[test]
    fn nested_cargo_jobs_need_a_locked_directory_inside_the_checkout() -> Result<(), Box<dyn Error>>
    {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let inner = fixture.worktree.join("inner");
        fs::write(inner.join("Cargo.toml"), "")?;
        let relative = Path::new("inner");
        assert!(scope.cargo_directory(relative).is_err());
        symlink("/etc/passwd", inner.join("Cargo.lock"))?;
        assert!(scope.cargo_directory(relative).is_err());
        fs::remove_file(inner.join("Cargo.lock"))?;
        fs::write(inner.join("Cargo.lock"), "")?;
        assert_eq!(scope.cargo_directory(relative)?, inner);
        symlink(&inner, fixture.worktree.join("alias"))?;
        for path in ["", ".", "alias", ".git", "escape", "../sub/inner", "/tmp"] {
            assert!(scope.cargo_directory(Path::new(path)).is_err(), "{path}");
        }
        Ok(())
    }

    fn scope(fixture: &Fixture) -> Result<Scope, SandboxError> {
        Scope::new(AllowedRoots {
            worktree: fixture.worktree.clone(),
            temp: fixture.temp.clone(),
        })
    }

    #[test]
    fn temporary_root_cannot_contain_the_worktree() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        assert!(matches!(
            Scope::new(AllowedRoots {
                worktree: fixture.worktree.clone(),
                temp: fixture.base.clone(),
            }),
            Err(SandboxError::PathEscape { .. })
        ));
        Ok(())
    }

    #[test]
    fn relative_paths_are_not_absolute() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let relative = PathBuf::from("work/sub");
        assert_eq!(
            scope.validate(&relative, Root::Worktree),
            Err(SandboxError::NotAbsolute {
                path: relative.clone()
            })
        );
        assert_eq!(
            scope.validate_cwd(&relative),
            Err(SandboxError::NotAbsolute { path: relative })
        );
        Ok(())
    }

    #[test]
    fn parent_dir_components_escape() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let escaped = fixture.worktree.join("inner").join("..");
        assert_eq!(
            scope.validate(&escaped, Root::Worktree),
            Err(SandboxError::PathEscape { path: escaped })
        );
        Ok(())
    }

    #[test]
    fn sibling_prefixes_do_not_match() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let sibling = fixture.base.join("work").join("sub-other");
        assert_eq!(
            scope.validate(&sibling, Root::Worktree),
            Err(SandboxError::PathEscape { path: sibling })
        );
        Ok(())
    }

    #[test]
    fn symlinks_resolve_before_the_descendant_check() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let escape = fixture.worktree.join("escape");
        assert_eq!(
            scope.validate(&escape, Root::Worktree),
            Err(SandboxError::PathEscape { path: escape })
        );
        Ok(())
    }

    #[test]
    fn nonexistent_paths_escape() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let missing = fixture.worktree.join("missing");
        assert_eq!(
            scope.validate(&missing, Root::Worktree),
            Err(SandboxError::PathEscape { path: missing })
        );
        Ok(())
    }

    #[test]
    fn paths_inside_the_worktree_are_accepted() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let inner = fixture.worktree.join("inner");
        assert_eq!(scope.validate(&inner, Root::Worktree), Ok(inner.clone()));
        assert_eq!(
            scope.validate(&fixture.worktree, Root::Worktree),
            Ok(fixture.worktree.clone())
        );
        Ok(())
    }

    #[test]
    fn paths_inside_the_temp_root_are_accepted() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let job = fixture.temp.join("job");
        assert_eq!(scope.validate(&job, Root::Temp), Ok(job.clone()));
        assert_eq!(
            scope.validate(&fixture.temp, Root::Temp),
            Ok(fixture.temp.clone())
        );
        assert_eq!(
            scope.validate(&job, Root::Worktree),
            Err(SandboxError::PathEscape { path: job })
        );
        Ok(())
    }

    #[test]
    fn cwd_outside_the_worktree_is_refused() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        assert_eq!(
            scope.validate_cwd(&fixture.temp),
            Err(SandboxError::PathEscape {
                path: fixture.temp.clone()
            })
        );
        let note = fixture.worktree.join("note.txt");
        fs::write(&note, "sentinel")?;
        assert_eq!(
            scope.validate_cwd(&note),
            Err(SandboxError::PathEscape { path: note })
        );
        Ok(())
    }

    #[test]
    fn cwd_inside_the_worktree_is_accepted() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let scope = scope(&fixture)?;
        let inner = fixture.worktree.join("inner");
        assert_eq!(scope.validate_cwd(&inner), Ok(inner.clone()));
        assert_eq!(
            scope.validate_cwd(&fixture.worktree),
            Ok(fixture.worktree.clone())
        );
        Ok(())
    }

    #[test]
    fn roots_are_canonicalized_at_construction() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let worktree_link = fixture.base.join("worktree-link");
        symlink(&fixture.worktree, &worktree_link)?;
        let temp_link = fixture.base.join("temp-link");
        symlink(&fixture.temp, &temp_link)?;
        let scope = Scope::new(AllowedRoots {
            worktree: worktree_link,
            temp: temp_link,
        })?;
        assert_eq!(scope.worktree(), fixture.worktree.as_path());
        assert_eq!(scope.temp(), fixture.temp.as_path());
        Ok(())
    }

    #[test]
    fn relative_roots_are_not_absolute() -> Result<(), Box<dyn Error>> {
        let dir = TempDir::new()?;
        let base = dir.path().canonicalize()?;
        assert_eq!(
            Scope::new(AllowedRoots {
                worktree: PathBuf::from("work"),
                temp: base.join("temp"),
            }),
            Err(SandboxError::NotAbsolute {
                path: PathBuf::from("work")
            })
        );
        Ok(())
    }

    #[test]
    fn missing_roots_escape() -> Result<(), Box<dyn Error>> {
        let dir = TempDir::new()?;
        let base = dir.path().canonicalize()?;
        fs::create_dir_all(base.join("work"))?;
        fs::create_dir_all(base.join("temp"))?;
        let missing_worktree = base.join("nope");
        assert_eq!(
            Scope::new(AllowedRoots {
                worktree: missing_worktree.clone(),
                temp: base.join("temp"),
            }),
            Err(SandboxError::PathEscape {
                path: missing_worktree
            })
        );
        let missing_temp = base.join("nope");
        assert_eq!(
            Scope::new(AllowedRoots {
                worktree: base.join("work"),
                temp: missing_temp,
            }),
            Err(SandboxError::PathEscape {
                path: base.join("nope")
            })
        );
        Ok(())
    }

    #[test]
    fn temp_root_nested_under_the_worktree_is_rejected() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let nested = fixture.worktree.join("nested-temp");
        fs::create_dir_all(&nested)?;
        assert_eq!(
            Scope::new(AllowedRoots {
                worktree: fixture.worktree.clone(),
                temp: nested.clone(),
            }),
            Err(SandboxError::PathEscape {
                path: nested.clone()
            })
        );
        assert_eq!(
            Scope::new(AllowedRoots {
                worktree: fixture.worktree.clone(),
                temp: fixture.worktree.clone(),
            }),
            Err(SandboxError::PathEscape {
                path: fixture.worktree.clone()
            })
        );
        Ok(())
    }
}
