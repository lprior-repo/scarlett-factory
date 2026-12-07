//! Port of the setup hooks of `sandbox/session-sandbox.js`: the marker probes that decide
//! whether a session's setup command runs, and the commands that record it done.
//!
//! The JS hooks run the setup inside the sandbox lifecycle. Here the hooks compute the
//! gates and the shell commands; the host runs the setup and calls [`best_effort_mark`]
//! afterwards. Every shell command below is byte-identical to the JS string.

use mastra_contracts::workspace::{repo_setup_marker_path, setup_marker_content};
use mastra_workspace::environment::js_trim;
use mastra_workspace::workdir::repository_directory_name;

use crate::session_sandbox::{SandboxError, SandboxHandle, SessionSandboxes, dirname};

const SETUP_MARKER_PATH: &str = ".mastra-sandbox/setup";
const WORKSPACE_SETUP_MARKER_PATH: &str = ".mastra-sandbox/workspace-setup";
const SETUP_FAILED_MARKER_PATH: &str = ".mastra-sandbox/setup-failed";
/// The probe's exit code for a setup command the environment build ran and saw fail.
const SETUP_FAILED_IN_BUILD_EXIT_CODE: i32 = 3;

/// The gate of a single-repository session: whether its setup command may be skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupGate {
    pub workdir: String,
    pub setup_done: bool,
    /// Shell command that records the setup done, or `None` without a setup command.
    pub mark_command: Option<String>,
}

/// One repository of a multi-repository environment, in position order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentRepo {
    pub slug: String,
    pub setup_command: Option<String>,
}

/// The environment a multi-repository session is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentSpec {
    pub workspace_setup_command: Option<String>,
    pub repos: Vec<EnvironmentRepo>,
}

/// Outcome of probing one repository's setup marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoSetup {
    Done,
    FailedInBuild,
    Missing,
}

/// The gate of one repository of a multi-repository session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoGate {
    pub slug: String,
    pub dir: String,
    pub setup_done: bool,
    pub failed_in_build: bool,
    pub mark_command: Option<String>,
}

/// The gate of a multi-repository session's workspace setup command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceGate {
    pub setup_done: bool,
    pub mark_command: Option<String>,
}

/// The gates of a multi-repository session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentGates {
    pub root: String,
    pub repos: Vec<RepoGate>,
    pub workspace: WorkspaceGate,
}

/// Run a mark command. The JS writes are best-effort: a failure never fails the start.
pub fn best_effort_mark<H: SandboxHandle>(handle: &H, mark_command: Option<&str>) {
    if let Some(command) = mark_command {
        let _ = handle.execute(command);
    }
}

/// POSIX single-quote a value, escaping embedded single quotes.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn marker_shell_path(workdir: &str) -> String {
    format!("{}/{SETUP_MARKER_PATH}", dirname(workdir))
}

fn marker_matches_command(workdir: &str, content: &str) -> String {
    let marker = marker_shell_path(workdir);
    format!(
        "test -d \"{workdir}/.git\" && test -f \"{marker}\" && [ \"$(cat \"{marker}\")\" = \"{content}\" ]"
    )
}

fn write_marker_command(workdir: &str, content: &str) -> String {
    let marker = marker_shell_path(workdir);
    format!("mkdir -p \"$(dirname \"{marker}\")\" && printf '%s' '{content}' > \"{marker}\"")
}

/// Probe a single-repository session's setup gate: the checkout must hold `.git` and the
/// marker must name `setup_command`. Without a setup command the gate is open.
pub fn session_setup_gate<H: SandboxHandle>(
    sandboxes: &mut SessionSandboxes,
    session_id: &str,
    handle: &H,
    repo_full_name: &str,
    setup_command: Option<&str>,
) -> Result<SetupGate, SandboxError<H::Error>> {
    let workdir = sandboxes.resolve_session_workdir(session_id, handle, repo_full_name)?;
    let content = nonblank(setup_command).map(|command| setup_marker_content([command]));
    let setup_done = match &content {
        Some(content) => {
            let probe = marker_matches_command(&workdir, content);
            handle
                .execute(&probe)
                .map_err(SandboxError::Runner)?
                .exit_code
                == 0
        }
        None => true,
    };
    let mark_command = content.map(|content| write_marker_command(&workdir, &content));
    Ok(SetupGate {
        workdir,
        setup_done,
        mark_command,
    })
}

fn nonblank(command: Option<&str>) -> Option<&str> {
    command.filter(|command| !js_trim(command).is_empty())
}

/// The marker file for one repository, under the workspace root.
fn repo_marker_path(root: &str, repo_dir: &str) -> String {
    format!("{root}/{}", repo_setup_marker_path(repo_dir))
}

fn failed_marker_path(root: &str) -> String {
    format!("{root}/{SETUP_FAILED_MARKER_PATH}")
}

fn probe_repo_command(root: &str, repo_dir: &str, content: &str) -> String {
    let marker = repo_marker_path(root, repo_dir);
    let failed = failed_marker_path(root);
    let quoted_dir = shell_quote(repo_dir);
    format!(
        "test -d \"{root}/{repo_dir}/.git\" && test -f \"{marker}\" && [ \"$(cat \"{marker}\")\" = {} ] || exit 1; if grep -qxF -- {quoted_dir} \"{failed}\" 2>/dev/null; then exit {SETUP_FAILED_IN_BUILD_EXIT_CODE}; fi",
        shell_quote(content)
    )
}

fn write_repo_marker_command(root: &str, repo_dir: &str, content: &str) -> String {
    let marker = repo_marker_path(root, repo_dir);
    let failed = failed_marker_path(root);
    let quoted_dir = shell_quote(repo_dir);
    format!(
        "mkdir -p \"$(dirname \"{marker}\")\" && printf '%s' {} > \"{marker}\" && {{ test -f \"{failed}\" && {{ grep -vxF -- {quoted_dir} \"{failed}\" > \"{failed}.tmp\" || true; }} && mv \"{failed}.tmp\" \"{failed}\" || true; }}",
        shell_quote(content)
    )
}

/// Probe one repository's marker; exit code 3 means its setup failed inside the build.
fn probe_repo_setup<H: SandboxHandle>(
    handle: &H,
    root: &str,
    repo_dir: &str,
    content: &str,
) -> Result<RepoSetup, SandboxError<H::Error>> {
    let probe = handle
        .execute(&probe_repo_command(root, repo_dir, content))
        .map_err(SandboxError::Runner)?;
    Ok(match probe.exit_code {
        0 => RepoSetup::Done,
        SETUP_FAILED_IN_BUILD_EXIT_CODE => RepoSetup::FailedInBuild,
        _ => RepoSetup::Missing,
    })
}

/// Probe a multi-repository session's gates. `primary_repo` is the session's own
/// repository; its workdir is the workspace root's child, and the root is derived from it.
pub fn environment_setup_gates<H: SandboxHandle>(
    sandboxes: &mut SessionSandboxes,
    session_id: &str,
    handle: &H,
    primary_repo: &str,
    environment: &EnvironmentSpec,
) -> Result<EnvironmentGates, SandboxError<H::Error>> {
    let workdir = sandboxes.resolve_session_workdir(session_id, handle, primary_repo)?;
    let root = dirname(&workdir);
    let mut repos = Vec::with_capacity(environment.repos.len());
    for repo in &environment.repos {
        repos.push(repo_gate(handle, &root, repo)?);
    }
    let workspace = workspace_gate(
        handle,
        &root,
        environment.workspace_setup_command.as_deref(),
    )?;
    Ok(EnvironmentGates {
        root,
        repos,
        workspace,
    })
}

fn repo_gate<H: SandboxHandle>(
    handle: &H,
    root: &str,
    repo: &EnvironmentRepo,
) -> Result<RepoGate, SandboxError<H::Error>> {
    let repo_dir = repository_directory_name(&repo.slug);
    let content =
        nonblank(repo.setup_command.as_deref()).map(|command| setup_marker_content([command]));
    let setup = match &content {
        Some(content) => probe_repo_setup(handle, root, &repo_dir, content)?,
        None => RepoSetup::Done,
    };
    let mark_command = content.map(|content| write_repo_marker_command(root, &repo_dir, &content));
    Ok(RepoGate {
        slug: repo.slug.clone(),
        dir: format!("{root}/{repo_dir}"),
        setup_done: setup == RepoSetup::Done,
        failed_in_build: setup == RepoSetup::FailedInBuild,
        mark_command,
    })
}

fn workspace_gate<H: SandboxHandle>(
    handle: &H,
    root: &str,
    command: Option<&str>,
) -> Result<WorkspaceGate, SandboxError<H::Error>> {
    let content = nonblank(command).map(|command| setup_marker_content([command]));
    let setup_done = match &content {
        Some(content) => {
            let marker = format!("{root}/{WORKSPACE_SETUP_MARKER_PATH}");
            let probe = format!(
                "test -f \"{marker}\" && [ \"$(cat \"{marker}\")\" = {} ]",
                shell_quote(content)
            );
            handle
                .execute(&probe)
                .map_err(SandboxError::Runner)?
                .exit_code
                == 0
        }
        None => true,
    };
    let mark_command = content.map(|content| {
        let marker = format!("{root}/{WORKSPACE_SETUP_MARKER_PATH}");
        format!(
            "mkdir -p \"$(dirname \"{marker}\")\" && printf '%s' {} > \"{marker}\"",
            shell_quote(&content)
        )
    });
    Ok(WorkspaceGate {
        setup_done,
        mark_command,
    })
}
