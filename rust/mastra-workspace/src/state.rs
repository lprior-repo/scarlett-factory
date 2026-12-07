//! The environment state the agent is shown (`session/environment-state-processor.js`):
//! the booted repositories and their directories, the per-session registry the boot
//! and source-control tools write, and the snapshot signal rendered from them.
//!
//! The registry is owned by its caller (the JS module-level `Map` is a process global;
//! here the owner decides its scope).

use std::collections::HashMap;

use serde::Serialize;
use sha2::{Digest, Sha256};

/// Setup outcome of one repository's setup command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SetupStatus {
    Ok,
    Failed,
    Skipped,
}

impl SetupStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// One repository as the agent is told about it. Field order is the JSON key order
/// the cache key hashes, matching the JS object literal.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryState {
    pub slug: String,
    pub dir: String,
    /// `None` renders as `null` (detached checkout).
    pub branch: Option<String>,
    pub default_branch: String,
    pub setup_status: SetupStatus,
    /// Absent until a change request is opened; `Some(None)` is an explicit `null`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_request_url: Option<Option<String>>,
}

/// The state the booted environment records for one session.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentState {
    pub working_directory: String,
    pub repositories: Vec<RepositoryState>,
    /// Rendered last; an empty note is treated as absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A repository's teardown command and the directory it runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Teardown {
    pub slug: String,
    pub dir: String,
    pub command: String,
}

/// Fields a source-control tool may update on one repository. `None` leaves a field
/// unchanged; `Some(None)` clears it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepositoryPatch {
    pub branch: Option<Option<String>>,
    pub change_request_url: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    state: EnvironmentState,
    teardown: Vec<Teardown>,
}

/// Per-session environment state, keyed by session id.
#[derive(Debug, Default)]
pub struct SessionEnvironments {
    entries: HashMap<String, Entry>,
}

impl SessionEnvironments {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, session_id: &str, state: EnvironmentState, teardown: Vec<Teardown>) {
        self.entries
            .insert(session_id.to_owned(), Entry { state, teardown });
    }

    /// Apply `patch` to the repository whose slug matches `slug` case-insensitively.
    /// A no-op when the session has no recorded environment or the slug is not part of it.
    pub fn update_repository(&mut self, session_id: &str, slug: &str, patch: &RepositoryPatch) {
        let Some(entry) = self.entries.get_mut(session_id) else {
            return;
        };
        let wanted = slug.to_lowercase();
        for repo in &mut entry.state.repositories {
            if repo.slug.to_lowercase() != wanted {
                continue;
            }
            if let Some(branch) = &patch.branch {
                repo.branch = branch.clone();
            }
            if let Some(url) = &patch.change_request_url {
                repo.change_request_url = Some(url.clone());
            }
        }
    }

    /// Set the note, or clear it with `None` or an empty string. A no-op when the session
    /// has no recorded environment.
    pub fn set_note(&mut self, session_id: &str, note: Option<&str>) {
        if let Some(entry) = self.entries.get_mut(session_id) {
            entry.state.note = note.filter(|text| !text.is_empty()).map(str::to_owned);
        }
    }

    pub fn clear(&mut self, session_id: &str) {
        self.entries.remove(session_id);
    }

    pub fn peek(&self, session_id: &str) -> Option<&EnvironmentState> {
        self.entries.get(session_id).map(|entry| &entry.state)
    }

    /// Teardown commands of the booted environment, in position order; empty when unrecorded.
    pub fn peek_teardown(&self, session_id: &str) -> &[Teardown] {
        self.entries
            .get(session_id)
            .map_or(&[], |entry| entry.teardown.as_slice())
    }
}

/// The snapshot the agent receives for one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentSignal {
    pub cache_key: String,
    pub contents: String,
    /// The lone repository's directory, or the workspace root when there are several.
    pub working_directory: String,
    pub repository_count: usize,
}

/// Build the signal for `session_id`, or `None` when the session has no recorded
/// environment. `skip_if_cache_key` is the cache key of the snapshot the agent already
/// holds (the caller passes it only when the context window has that snapshot); an
/// equal key means nothing changed, so no signal is emitted. `untrusted` marks an
/// untrusted checkout, which suppresses the AGENTS.md guidance and tags the cache key.
pub fn compute_signal(
    registry: &SessionEnvironments,
    session_id: &str,
    untrusted: bool,
    skip_if_cache_key: Option<&str>,
) -> Option<EnvironmentSignal> {
    let state = registry.peek(session_id)?;
    let cache_key = environment_cache_key(state, untrusted);
    if skip_if_cache_key == Some(cache_key.as_str()) {
        return None;
    }
    let only = match state.repositories.as_slice() {
        [single] => Some(single),
        _ => None,
    };
    let lines: Vec<String> = state
        .repositories
        .iter()
        .enumerate()
        .map(|(index, repo)| {
            let mut line = format!(
                "{}. {} at {} on {} (default {}, setup {})",
                index + 1,
                escape_text(&repo.slug),
                escape_text(&repo.dir),
                escape_text(repo.branch.as_deref().unwrap_or("(detached)")),
                escape_text(&repo.default_branch),
                repo.setup_status.as_str(),
            );
            if let Some(url) = repo.change_request_url.as_ref().and_then(Option::as_deref)
                && !url.is_empty()
            {
                line.push_str(&format!(", change request {}", escape_text(url)));
            }
            line
        })
        .collect();

    let mut contents = match only {
        Some(repo) => format!(
            "Factory environment: 1 repository, {} at {}, your working directory.\n",
            escape_text(&repo.slug),
            escape_text(&repo.dir),
        ),
        None => format!(
            "Factory environment: {} repositories under {}, your working directory.\n",
            state.repositories.len(),
            escape_text(&state.working_directory),
        ),
    };
    contents.push_str(&lines.join("\n"));
    if only.is_none() {
        contents.push_str(
            "\nRun git and project commands inside the repository directory they belong to.",
        );
    }
    if !untrusted {
        contents.push_str(
            "\nA directory's AGENTS.md loads after you open a file there with view or an edit tool, not through execute_command. Before your first change in a directory, read any AGENTS.md in it or its parent directories you have not seen yet.",
        );
    }
    if let Some(note) = state.note.as_deref().filter(|text| !text.is_empty()) {
        contents.push('\n');
        contents.push_str(&escape_text(note));
    }

    Some(EnvironmentSignal {
        cache_key,
        contents,
        working_directory: only.map_or(state.working_directory.clone(), |repo| repo.dir.clone()),
        repository_count: state.repositories.len(),
    })
}

/// `environment:` plus the first 16 hex digits of the SHA-256 of the state's JSON,
/// with `:untrusted` appended for an untrusted checkout.
pub fn environment_cache_key(state: &EnvironmentState, untrusted: bool) -> String {
    let json = serde_json::to_string(state).unwrap_or_default();
    let digest = Sha256::digest(json.as_bytes());
    let hex: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let suffix = if untrusted { ":untrusted" } else { "" };
    format!("environment:{hex}{suffix}")
}

/// Escape the three characters that could read as markup in the rendered snapshot.
pub fn escape_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
