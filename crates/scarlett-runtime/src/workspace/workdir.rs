use std::fmt;

use crate::workspace::path;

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

pub fn repo_dir_under(parent: &str, repo_full_name: &str) -> String {
    let parent = parent.trim_end_matches('/');
    format!("{parent}/{}", repository_directory_name(repo_full_name))
}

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
