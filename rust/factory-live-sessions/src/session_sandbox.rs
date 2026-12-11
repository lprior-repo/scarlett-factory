use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;

use mastra_workspace::environment::js_trim;
use mastra_workspace::workdir::{
    WorkdirError, derive_local_workdir, derive_remote_repo_dir, repo_dir_under,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    pub id: String,
    pub provider: String,
    pub working_directory: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

pub trait SandboxHandle {
    type Error: std::error::Error;

    fn spec(&self) -> &SandboxSpec;
    fn execute(&self, command: &str) -> Result<CommandOutput, Self::Error>;
}

#[derive(Debug)]
pub enum SandboxError<E> {
    Workdir(WorkdirError),
    ProbeFailed {
        sandbox_id: String,
        exit_code: i32,
        detail: String,
    },
    Runner(E),
}

impl<E: fmt::Display> fmt::Display for SandboxError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workdir(err) => write!(f, "{err}"),
            Self::ProbeFailed {
                sandbox_id,
                exit_code,
                detail,
            } => write!(
                f,
                "Sandbox '{sandbox_id}' default cwd probe failed (exit {exit_code}): {detail}"
            ),
            Self::Runner(err) => write!(f, "{err}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for SandboxError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Workdir(err) => Some(err),
            Self::Runner(err) => Some(err),
            Self::ProbeFailed { .. } => None,
        }
    }
}

impl<E> From<WorkdirError> for SandboxError<E> {
    fn from(err: WorkdirError) -> Self {
        Self::Workdir(err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    pub spec: SandboxSpec,
    pub own_repo: String,
    pub workdir: Option<String>,
    pub repos: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutRepo {
    pub slug: String,
    pub dir: String,
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLayout {
    pub root: String,
    pub repos: Vec<LayoutRepo>,
}

#[derive(Debug, Default)]
pub struct SessionSandboxes {
    entries: HashMap<String, SessionEntry>,
    failed_setup: HashMap<String, HashSet<String>>,
}

pub fn dirname(path: &str) -> String {
    let stripped = path.trim_end_matches('/');
    if stripped.is_empty() {
        return if path.is_empty() { "." } else { "/" }.to_owned();
    }
    match stripped.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(index) => stripped[..index].to_owned(),
    }
}

pub fn session_layout(entry: &SessionEntry) -> Option<SessionLayout> {
    let workdir = entry.workdir.as_deref()?;
    let slugs: Vec<&str> = match &entry.repos {
        Some(repos) if !repos.is_empty() => repos.iter().map(String::as_str).collect(),
        _ => vec![entry.own_repo.as_str()],
    };
    if slugs.len() == 1 {
        return Some(SessionLayout {
            root: workdir.to_owned(),
            repos: vec![LayoutRepo {
                slug: slugs[0].to_owned(),
                dir: workdir.to_owned(),
                prefix: String::new(),
            }],
        });
    }
    let root = dirname(workdir);
    let repos = slugs
        .into_iter()
        .map(|slug| {
            let dir = if slug.to_lowercase() == entry.own_repo.to_lowercase() {
                workdir.to_owned()
            } else {
                repo_dir_under(&root, slug)
            };
            let prefix = format!("{}/", dirname_basename(&dir));
            LayoutRepo {
                slug: slug.to_owned(),
                dir,
                prefix,
            }
        })
        .collect();
    Some(SessionLayout { root, repos })
}

fn dirname_basename(path: &str) -> &str {
    let stripped = path.trim_end_matches('/');
    stripped.rsplit('/').next().unwrap_or(stripped)
}

impl SessionSandboxes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn peek(&self, session_id: &str) -> Option<&SessionEntry> {
        self.entries.get(session_id)
    }

    pub fn get_or_construct(
        &mut self,
        session_id: &str,
        repo_full_name: &str,
        construct: impl FnOnce() -> SandboxSpec,
        repos: Option<Vec<String>>,
    ) -> Result<&SessionEntry, WorkdirError> {
        let entry = match self.entries.entry(session_id.to_owned()) {
            Entry::Occupied(occupied) => occupied.into_mut(),
            Entry::Vacant(vacant) => {
                let spec = construct();
                let workdir = derive_local_workdir(
                    &spec.provider,
                    spec.working_directory.as_deref(),
                    repo_full_name,
                )?;
                vacant.insert(SessionEntry {
                    spec,
                    own_repo: repo_full_name.to_owned(),
                    workdir,
                    repos: None,
                })
            }
        };
        if repos.is_some() {
            entry.repos = repos;
        }
        Ok(entry)
    }

    pub fn evict(&mut self, session_id: &str) {
        self.entries.remove(session_id);
        self.failed_setup.remove(session_id);
    }

    pub fn record_failed_setup(&mut self, session_id: &str, command: &str) {
        self.failed_setup
            .entry(session_id.to_owned())
            .or_default()
            .insert(command.to_owned());
    }

    pub fn has_failed_setup(&self, session_id: &str, command: &str) -> bool {
        self.failed_setup
            .get(session_id)
            .is_some_and(|failed| failed.contains(command))
    }

    pub fn clear_failed_setup(&mut self, session_id: &str) {
        self.failed_setup.remove(session_id);
    }

    pub fn resolve_session_workdir<H: SandboxHandle>(
        &mut self,
        session_id: &str,
        handle: &H,
        repo_full_name: &str,
    ) -> Result<String, SandboxError<H::Error>> {
        let Some(memo) = self.memo_for(session_id, handle) else {
            return derive_workdir(handle, repo_full_name);
        };
        let own_repo = memo.own_repo.clone();
        if own_repo != repo_full_name {
            let own_dir = self.resolve_session_workdir(session_id, handle, &own_repo)?;
            return Ok(repo_dir_under(&dirname(&own_dir), repo_full_name));
        }
        if let Some(workdir) = &memo.workdir {
            return Ok(workdir.clone());
        }
        let workdir = derive_workdir(handle, repo_full_name)?;
        if let Some(entry) = self.entries.get_mut(session_id) {
            entry.workdir = Some(workdir.clone());
        }
        Ok(workdir)
    }

    fn memo_for<H: SandboxHandle>(&self, session_id: &str, handle: &H) -> Option<&SessionEntry> {
        self.entries
            .get(session_id)
            .filter(|entry| entry.spec.id == handle.spec().id)
    }
}

fn derive_workdir<H: SandboxHandle>(
    handle: &H,
    repo_full_name: &str,
) -> Result<String, SandboxError<H::Error>> {
    let spec = handle.spec();
    if let Some(dir) = derive_local_workdir(
        &spec.provider,
        spec.working_directory.as_deref(),
        repo_full_name,
    )? {
        return Ok(dir);
    }
    if let Some(dir) = derive_remote_repo_dir(
        &spec.provider,
        spec.working_directory.as_deref(),
        repo_full_name,
    ) {
        return Ok(dir);
    }
    let home = probe_home(handle)?;
    Ok(repo_dir_under(&home, repo_full_name))
}

fn probe_home<H: SandboxHandle>(handle: &H) -> Result<String, SandboxError<H::Error>> {
    let probe = handle.execute("pwd").map_err(SandboxError::Runner)?;
    let home = js_trim(&probe.stdout)
        .split('\n')
        .next_back()
        .map(js_trim)
        .unwrap_or_default();
    if probe.exit_code != 0 || !home.starts_with('/') {
        return Err(SandboxError::ProbeFailed {
            sandbox_id: handle.spec().id.clone(),
            exit_code: probe.exit_code,
            detail: probe_detail(&probe),
        });
    }
    Ok(home.to_owned())
}

fn probe_detail(probe: &CommandOutput) -> String {
    [probe.stderr.as_str(), probe.stdout.as_str()]
        .into_iter()
        .map(js_trim)
        .find(|text| !text.is_empty())
        .unwrap_or("empty output")
        .to_owned()
}
