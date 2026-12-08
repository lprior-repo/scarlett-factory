//! Port of `session/environment-state-processor.js`: the per-process record of each session's booted
//! environment, and the `factory-environment` snapshot computed from it.
//!
//! The state is a JSON object, and its digest is `sha256(JSON.stringify(state))`, so the record keeps
//! the JSON value and edits it with JavaScript spread semantics: an existing key keeps its position,
//! a new key is appended.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::signal::{StateSnapshot, digest16, escape_text};

pub const STATE_ID: &str = "factory-environment";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentError {
    /// A field the original reads is missing or has the wrong type. The app builds these states
    /// from typed data, so the original's `undefined` rendering is not reachable here.
    Malformed(&'static str),
}

/// `patch.branch` / `patch.changeRequestUrl`. `None` leaves the field alone; `Some(None)` writes `null`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RepositoryPatch<'a> {
    pub branch: Option<Option<&'a str>>,
    pub change_request_url: Option<Option<&'a str>>,
}

#[derive(Debug, Clone)]
struct Entry {
    state: Map<String, Value>,
    teardown: Vec<Value>,
}

/// The booted environment of each session, held in this process only.
#[derive(Debug, Default)]
pub struct SessionEnvironments {
    entries: HashMap<String, Entry>,
}

/// One `computeStateSignal` call, with the request context and context window already resolved.
#[derive(Debug, Clone, Copy)]
pub struct EnvironmentSignalInput<'a> {
    /// `controller.sessionId`; `None` when absent or empty.
    pub session_id: Option<&'a str>,
    /// `controller.getState().untrustedCheckout === true`.
    pub untrusted: bool,
    /// `Boolean(lastSnapshot) && contextWindow.hasSnapshot`.
    pub has_base: bool,
    /// `tracking?.currentCacheKey ?? lastSnapshot?.metadata?.state?.cacheKey`.
    pub previous_cache_key: Option<&'a str>,
}

impl SessionEnvironments {
    pub fn new() -> Self {
        Self::default()
    }

    /// `recordSessionEnvironment`.
    pub fn record(&mut self, session_id: &str, state: Map<String, Value>, teardown: Vec<Value>) {
        self.entries
            .insert(session_id.to_owned(), Entry { state, teardown });
    }

    /// `updateSessionEnvironmentRepository`: no-op when the session is not recorded; a slug that
    /// matches no repository leaves every repository equal. Slug matching is case-insensitive.
    pub fn update_repository(
        &mut self,
        session_id: &str,
        slug: &str,
        patch: RepositoryPatch<'_>,
    ) -> Result<(), EnvironmentError> {
        let Some(entry) = self.entries.get_mut(session_id) else {
            return Ok(());
        };
        let wanted = slug.to_lowercase();
        let mut updated = Vec::new();
        for repo in repositories_of(&entry.state)? {
            let mut next = repo.clone();
            if str_field(repo, "slug")?.to_lowercase() == wanted {
                if let Some(branch) = patch.branch {
                    next.insert("branch".to_owned(), nullable(branch));
                }
                if let Some(url) = patch.change_request_url {
                    next.insert("changeRequestUrl".to_owned(), nullable(url));
                }
            }
            updated.push(Value::Object(next));
        }
        entry
            .state
            .insert("repositories".to_owned(), Value::Array(updated));
        Ok(())
    }

    /// `setSessionEnvironmentNote`: drops the note, then appends it when non-empty.
    pub fn set_note(&mut self, session_id: &str, note: Option<&str>) {
        let Some(entry) = self.entries.get_mut(session_id) else {
            return;
        };
        entry.state.shift_remove("note");
        if let Some(note) = note.filter(|text| !text.is_empty()) {
            entry
                .state
                .insert("note".to_owned(), Value::String(note.to_owned()));
        }
    }

    /// `clearSessionEnvironment`.
    pub fn clear(&mut self, session_id: &str) {
        self.entries.remove(session_id);
    }

    /// `peekSessionEnvironment`.
    pub fn peek(&self, session_id: &str) -> Option<&Map<String, Value>> {
        self.entries.get(session_id).map(|entry| &entry.state)
    }

    /// `peekSessionEnvironmentTeardown`: empty when nothing is recorded.
    pub fn peek_teardown(&self, session_id: &str) -> &[Value] {
        self.entries
            .get(session_id)
            .map_or(&[], |entry| entry.teardown.as_slice())
    }

    /// `FactoryEnvironmentStateProcessor.computeStateSignal`. `Ok(None)` is the original's silence.
    pub fn compute_signal(
        &self,
        input: EnvironmentSignalInput<'_>,
    ) -> Result<Option<StateSnapshot>, EnvironmentError> {
        let Some(session_id) = input.session_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let Some(state) = self.peek(session_id) else {
            return Ok(None);
        };
        let serialized = serde_json::to_string(state)
            .map_err(|_| EnvironmentError::Malformed("environment state"))?;
        let cache_key = format!(
            "environment:{}{}",
            digest16(&serialized),
            if input.untrusted { ":untrusted" } else { "" }
        );
        if input.has_base && input.previous_cache_key == Some(cache_key.as_str()) {
            return Ok(None);
        }
        let contents = render_contents(state, input.untrusted)?;
        let repositories = repositories_of(state)?;
        let only = match repositories.as_slice() {
            [single] => Some(*single),
            _ => None,
        };
        let working_directory = match only {
            Some(repo) => Some(str_field(repo, "dir")?),
            None => match state.get("workingDirectory") {
                None | Some(Value::Null) => None,
                Some(_) => Some(str_field(state, "workingDirectory")?),
            },
        };
        let mut attributes = Map::new();
        if let Some(dir) = working_directory {
            attributes.insert("workingDirectory".to_owned(), Value::String(dir.to_owned()));
        }
        attributes.insert("repositories".to_owned(), Value::from(repositories.len()));
        Ok(Some(StateSnapshot {
            id: STATE_ID,
            cache_key,
            tag_name: STATE_ID,
            contents,
            value: serde_json::json!({ "environment": state }),
            attributes: Some(attributes),
        }))
    }
}

fn render_contents(
    state: &Map<String, Value>,
    untrusted: bool,
) -> Result<String, EnvironmentError> {
    let repositories = repositories_of(state)?;
    let only = match repositories.as_slice() {
        [single] => Some(*single),
        _ => None,
    };
    let mut contents = match only {
        Some(repo) => format!(
            "Factory environment: 1 repository, {} at {}, your working directory.\n",
            escape_text(str_field(repo, "slug")?),
            escape_text(str_field(repo, "dir")?),
        ),
        None => format!(
            "Factory environment: {} repositories under {}, your working directory.\n",
            repositories.len(),
            escape_text(str_field(state, "workingDirectory")?),
        ),
    };
    let lines = repositories
        .iter()
        .enumerate()
        .map(|(index, repo)| render_repository(index, repo))
        .collect::<Result<Vec<_>, _>>()?;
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
    if let Some(note) = optional_str(state, "note")? {
        contents.push('\n');
        contents.push_str(&escape_text(note));
    }
    Ok(contents)
}

fn render_repository(index: usize, repo: &Map<String, Value>) -> Result<String, EnvironmentError> {
    let branch = match repo.get("branch") {
        None | Some(Value::Null) => "(detached)",
        Some(Value::String(text)) => text.as_str(),
        Some(_) => return Err(EnvironmentError::Malformed("repositories[].branch")),
    };
    let mut line = format!(
        "{}. {} at {} on {} (default {}, setup {})",
        index + 1,
        escape_text(str_field(repo, "slug")?),
        escape_text(str_field(repo, "dir")?),
        escape_text(branch),
        escape_text(str_field(repo, "defaultBranch")?),
        str_field(repo, "setupStatus")?,
    );
    if let Some(url) = optional_str(repo, "changeRequestUrl")? {
        line.push_str(&format!(", change request {}", escape_text(url)));
    }
    Ok(line)
}

fn nullable(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |text| Value::String(text.to_owned()))
}

fn repositories_of(
    state: &Map<String, Value>,
) -> Result<Vec<&Map<String, Value>>, EnvironmentError> {
    state
        .get("repositories")
        .and_then(Value::as_array)
        .ok_or(EnvironmentError::Malformed("repositories"))?
        .iter()
        .map(|repo| {
            repo.as_object()
                .ok_or(EnvironmentError::Malformed("repositories[]"))
        })
        .collect()
}

fn str_field<'a>(
    object: &'a Map<String, Value>,
    key: &'static str,
) -> Result<&'a str, EnvironmentError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or(EnvironmentError::Malformed(key))
}

/// A JavaScript-truthy string field: absent, `null` and `""` read as `None`.
fn optional_str<'a>(
    object: &'a Map<String, Value>,
    key: &'static str,
) -> Result<Option<&'a str>, EnvironmentError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(EnvironmentError::Malformed(key)),
    }
}
