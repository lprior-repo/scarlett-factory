//! Session workdir derivation (`sandbox/workdir.js`). Workdirs are never persisted
//! or trusted from storage: local sandboxes derive theirs from the host
//! `workingDirectory`; remote providers derive `<workingDirectory>/<repo>` only when
//! the declared root is absolute.

use std::fmt;

use crate::path;

/// A local workdir that would land outside the configured root, or a root whose
/// relative form could not be anchored to the process cwd.
#[derive(Debug)]
pub enum WorkdirError {
    OutsideRoot { resolved: String },
    Cwd(std::io::Error),
}

impl fmt::Display for WorkdirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutsideRoot { resolved } => write!(
                f,
                "Refusing to use local sandbox path outside configured root: {resolved}"
            ),
            Self::Cwd(err) => write!(f, "Cannot resolve sandbox root against cwd: {err}"),
        }
    }
}

impl std::error::Error for WorkdirError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::OutsideRoot { .. } => None,
            Self::Cwd(err) => Some(err),
        }
    }
}

/// Keep one path piece a single safe segment: each character outside `[A-Za-z0-9._-]`
/// becomes `-` once per UTF-16 code unit (so an astral character gives `--`), leading
/// dots are dropped, and an empty result becomes `repo`.
pub fn sanitize_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for ch in segment.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            for _ in 0..ch.len_utf16() {
                out.push('-');
            }
        }
    }
    let trimmed = out.trim_start_matches('.');
    if trimmed.is_empty() {
        "repo".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The directory a repository checks out into: the last segment of its slug, sanitized.
/// A slug without a `/` (or an empty last segment) is `repo`.
pub fn repository_directory_name(repo_full_name: &str) -> String {
    let segments: Vec<&str> = repo_full_name.split('/').collect();
    let last = if segments.len() > 1 {
        segments[segments.len() - 1]
    } else {
        ""
    };
    let name = if last.is_empty() { "repo" } else { last };
    sanitize_segment(name)
}

/// Join a parent directory and the sanitized repository name, stripping trailing
/// slashes from the parent first.
pub fn repo_dir_under(parent: &str, repo_full_name: &str) -> String {
    let parent = parent.trim_end_matches('/');
    format!("{parent}/{}", repository_directory_name(repo_full_name))
}

/// Resolve `segments` under `root`, refusing any result that is not strictly inside it.
/// A relative root is anchored to the process cwd, as Node's `path.resolve` does.
pub fn resolve_contained_local_workdir(
    root: &str,
    segments: &[&str],
) -> Result<String, WorkdirError> {
    let resolved_root = if root.starts_with('/') {
        path::resolve(&[root])
    } else {
        let cwd = std::env::current_dir().map_err(WorkdirError::Cwd)?;
        let cwd = cwd.to_string_lossy();
        path::resolve(&[cwd.as_ref(), root])
    };
    let mut all = Vec::with_capacity(segments.len() + 1);
    all.push(resolved_root.as_str());
    all.extend_from_slice(segments);
    let resolved = path::resolve(&all);
    let prefix = format!("{resolved_root}/");
    if resolved != resolved_root && resolved.starts_with(&prefix) {
        Ok(resolved)
    } else {
        Err(WorkdirError::OutsideRoot { resolved })
    }
}

/// Derive the checkout directory for a local sandbox: `<workingDirectory>/<repo>`.
/// `Ok(None)` for non-local providers or an absent/empty `workingDirectory`.
pub fn derive_local_workdir(
    provider: &str,
    working_directory: Option<&str>,
    repo_full_name: &str,
) -> Result<Option<String>, WorkdirError> {
    match working_directory {
        Some(wd) if provider == "local" && !wd.is_empty() => {
            let name = repository_directory_name(repo_full_name);
            resolve_contained_local_workdir(wd, &[name.as_str()]).map(Some)
        }
        _ => Ok(None),
    }
}

/// Derive `<workingDirectory>/<repo>` for a remote sandbox whose declared root is absolute.
pub fn derive_remote_repo_dir(
    provider: &str,
    working_directory: Option<&str>,
    repo_full_name: &str,
) -> Option<String> {
    match working_directory {
        Some(wd) if provider != "local" && wd.starts_with('/') => {
            Some(repo_dir_under(wd, repo_full_name))
        }
        _ => None,
    }
}
