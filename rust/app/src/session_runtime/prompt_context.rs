//! The base system prompt a live session sends, assembled from the same inputs the original's
//! `getDynamicInstructions` reads.
//!
//! Server-only settings come from [`StartupPrompt`], set at startup and never from a request
//! body. Runtime values come from the live session's state, as `getDynamicInstructionSections`
//! reads them: the working directory, project name, and git branch, plus the host platform,
//! the common binaries on `PATH`, and the UTC date.

use std::path::Path;

use mastra_harness::prompt::{BasePrompt, Binary, CoAuthor, render_base};
use serde_json::Value;
use tokio::sync::OnceCell;

use super::live::LiveSession;

/// The product name the original's base prompt opens with.
const PRODUCT_NAME: &str = "Mastra Code";

/// The original's `COMMON_BINARIES`, in its order.
const COMMON_BINARIES: [&str; 20] = [
    "python", "python3", "node", "npm", "pnpm", "yarn", "bun", "git", "rg", "fd", "fdfind", "curl",
    "wget", "docker", "make", "gcc", "g++", "go", "rustc", "cargo",
];

/// Server-only prompt settings, from startup configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupPrompt {
    /// `None` omits the `Co-Authored-By` line. Scarlett's factory config sets `coAuthor: false`.
    pub co_author: Option<OwnedCoAuthor>,
    /// Whether a `subagent` tool is offered. Scarlett's factory config has no subagents.
    pub has_subagents: bool,
    /// `false` switches goal guidance to the Build-mode wording. Scarlett's factory config sets it `false`.
    pub plan_approval_starts_goal: bool,
    /// The permission-gated tool guidance block for this mode and session. No Rust producer yet,
    /// so this stays empty until one exists.
    pub tool_guidance: String,
}

/// The owned form of [`CoAuthor`], for configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedCoAuthor {
    pub name: String,
    pub email: String,
}

/// Cached for the process lifetime, as the original's `cachedBinaries`.
static BINARIES: OnceCell<Vec<(&'static str, Option<String>)>> = OnceCell::const_new();

/// The system prompt for `session`: the base prompt with `startup`'s settings and the session's
/// state.
pub async fn system_prompt(session: &LiveSession, startup: &StartupPrompt) -> String {
    let state = session.state();
    let project_path = text(state.value("projectPath")).unwrap_or_default();
    let project_name = text(state.value("projectName")).unwrap_or_default();
    let mode = text(state.value("modeId")).unwrap_or_else(|| "build".to_owned());
    let git_branch = if project_path.is_empty() {
        None
    } else {
        match git_branch(&project_path).await {
            Some(branch) => Some(branch),
            None => text(state.value("gitBranch")),
        }
    };
    let binaries = BINARIES.get_or_init(detect_binaries).await;
    let common_binaries: Vec<Binary<'_>> = binaries
        .iter()
        .map(|(name, path)| Binary {
            name,
            path: path.as_deref(),
        })
        .collect();
    let co_author = startup.co_author.as_ref().map(|author| CoAuthor {
        name: &author.name,
        email: &author.email,
    });
    let project_path_line = if project_path.is_empty() {
        "(no workspace attached)".to_owned()
    } else {
        project_path.clone()
    };
    let project_name_line = if project_name.is_empty() {
        "unknown".to_owned()
    } else {
        project_name
    };
    render_base(&BasePrompt {
        product_name: PRODUCT_NAME,
        project_path: &project_path_line,
        project_name: &project_name_line,
        git_branch: git_branch.as_deref(),
        platform: node_platform(),
        common_binaries: &common_binaries,
        date: &chrono::Utc::now().format("%Y-%m-%d").to_string(),
        mode: &mode,
        tool_guidance: &startup.tool_guidance,
        has_subagents: startup.has_subagents,
        plan_approval_starts_goal: startup.plan_approval_starts_goal,
        co_author,
    })
}

/// A string state value, or `None` when absent or not a string.
fn text(value: Option<Value>) -> Option<String> {
    value.and_then(|value| value.as_str().map(str::to_owned))
}

/// `git rev-parse --abbrev-ref HEAD` in `project_path`, or `None` when git fails or prints
/// nothing.
async fn git_branch(project_path: &str) -> Option<String> {
    let path = project_path.to_owned();
    tokio::task::spawn_blocking(move || {
        let out = std::process::Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!branch.is_empty()).then_some(branch)
    })
    .await
    .ok()
    .flatten()
}

/// Every common binary with its stable path, or `None` when it is not on `PATH`.
async fn detect_binaries() -> Vec<(&'static str, Option<String>)> {
    let mut found = Vec::with_capacity(COMMON_BINARIES.len());
    for name in COMMON_BINARIES {
        let path = reported_binary(name).await.map(|path| stable_path(&path));
        found.push((name, path));
    }
    found
}

/// The first line `which` (or `where` on Windows) prints for `name`.
async fn reported_binary(name: &'static str) -> Option<String> {
    let tool = if cfg!(windows) { "where" } else { "which" };
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(tool).arg(name).output().ok()
    })
    .await
    .ok()
    .flatten()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .lines()
        .next()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
}

/// The binary's directory resolved through symlinks, with its own name kept, as the original's
/// `stablePath` does: a version manager's per-shell directory does not change the prompt.
fn stable_path(path: &str) -> String {
    let file = Path::new(path);
    match (file.parent(), file.file_name()) {
        (Some(dir), Some(name)) => match std::fs::canonicalize(dir) {
            Ok(real) => real.join(name).to_string_lossy().into_owned(),
            Err(_) => path.to_owned(),
        },
        _ => path.to_owned(),
    }
}

/// `process.platform`'s name for the host.
fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}
