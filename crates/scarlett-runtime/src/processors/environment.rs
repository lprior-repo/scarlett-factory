use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::processors::js::{self, Thrown};
use crate::processors::signal::{StateSnapshot, digest16, escape_text};

pub const STATE_ID: &str = "factory-environment";

#[derive(Debug, Clone, Default)]
pub struct RepositoryPatch {
    pub branch: Option<Value>,
    pub change_request_url: Option<Value>,
}

#[derive(Debug, Clone)]
struct Entry {
    state: Map<String, Value>,
    teardown: Vec<Value>,
}

#[derive(Debug, Default)]
pub struct SessionEnvironments {
    entries: HashMap<String, Entry>,
}

#[derive(Debug, Clone, Copy)]
pub struct EnvironmentSignalInput<'a> {
    pub session_id: Option<&'a str>,
    pub untrusted: bool,
    pub has_base: bool,
    pub previous_cache_key: Option<&'a str>,
}

impl SessionEnvironments {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, session_id: &str, state: Map<String, Value>, teardown: Vec<Value>) {
        self.entries
            .insert(session_id.to_owned(), Entry { state, teardown });
    }

    pub fn update_repository(
        &mut self,
        session_id: &str,
        slug: &str,
        patch: RepositoryPatch,
    ) -> Result<(), Thrown> {
        let Some(entry) = self.entries.get_mut(session_id) else {
            return Ok(());
        };
        let wanted = slug.to_lowercase();
        let mut updated = Vec::new();
        for repo in js::array_arg(entry.state.get("repositories"))? {
            let object = js::object_arg(repo)?;
            let mut next = object.clone();
            if js::string_arg(object.get("slug"))?.to_lowercase() == wanted {
                if let Some(branch) = &patch.branch {
                    next.insert("branch".to_owned(), branch.clone());
                }
                if let Some(url) = &patch.change_request_url {
                    next.insert("changeRequestUrl".to_owned(), url.clone());
                }
            }
            updated.push(Value::Object(next));
        }
        entry
            .state
            .insert("repositories".to_owned(), Value::Array(updated));
        Ok(())
    }

    pub fn set_note(&mut self, session_id: &str, note: Option<Value>) {
        let Some(entry) = self.entries.get_mut(session_id) else {
            return;
        };
        entry.state.shift_remove("note");
        if let Some(note) = note.filter(|value| crate::non_empty_str(value).is_some()) {
            entry.state.insert("note".to_owned(), note);
        }
    }

    pub fn clear(&mut self, session_id: &str) {
        self.entries.remove(session_id);
    }

    pub fn peek(&self, session_id: &str) -> Option<&Map<String, Value>> {
        self.entries.get(session_id).map(|entry| &entry.state)
    }

    pub fn peek_teardown(&self, session_id: &str) -> &[Value] {
        self.entries
            .get(session_id)
            .map_or(&[], |entry| entry.teardown.as_slice())
    }

    pub fn compute_signal(
        &self,
        input: EnvironmentSignalInput<'_>,
    ) -> Result<Option<StateSnapshot>, Thrown> {
        let Some(session_id) = input.session_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let Some(state) = self.peek(session_id) else {
            return Ok(None);
        };
        let cache_key = format!(
            "environment:{}{}",
            digest16(&js::json_stringify_map(state)),
            if input.untrusted { ":untrusted" } else { "" }
        );
        if input.has_base && input.previous_cache_key == Some(cache_key.as_str()) {
            return Ok(None);
        }
        let repositories = repositories_of(state)?;
        let contents = render_contents(state, &repositories, input.untrusted)?;
        let only = match repositories.as_slice() {
            [single] => Some(*single),
            _ => None,
        };
        let working_directory = match only {
            Some(repo) => js::string_arg(repo.get("dir"))?,
            None => js::string_arg(state.get("workingDirectory"))?,
        };
        let mut attributes = Map::new();
        attributes.insert(
            "workingDirectory".to_owned(),
            Value::String(working_directory.to_owned()),
        );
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
    repositories: &[&Map<String, Value>],
    untrusted: bool,
) -> Result<String, Thrown> {
    let lines = repositories
        .iter()
        .enumerate()
        .map(|(index, repo)| render_repository(index, repo))
        .collect::<Result<Vec<_>, _>>()?;
    let only = match repositories {
        [single] => Some(*single),
        _ => None,
    };
    let mut contents = match only {
        Some(repo) => format!(
            "Factory environment: 1 repository, {} at {}, your working directory.\n",
            escape_text(js::string_arg(repo.get("slug"))?),
            escape_text(js::string_arg(repo.get("dir"))?),
        ),
        None => format!(
            "Factory environment: {} repositories under {}, your working directory.\n",
            repositories.len(),
            escape_text(js::string_arg(state.get("workingDirectory"))?),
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
    if state.get("note").and_then(crate::non_empty_str).is_some() {
        contents.push('\n');
        contents.push_str(&escape_text(js::string_arg(state.get("note"))?));
    }
    Ok(contents)
}

fn render_repository(index: usize, repo: &Map<String, Value>) -> Result<String, Thrown> {
    let branch = match repo.get("branch") {
        None | Some(Value::Null) => "(detached)",
        Some(value) => js::string_arg(Some(value))?,
    };
    let mut line = format!(
        "{}. {} at {} on {} (default {}, setup {})",
        index + 1,
        escape_text(js::string_arg(repo.get("slug"))?),
        escape_text(js::string_arg(repo.get("dir"))?),
        escape_text(branch),
        escape_text(js::string_arg(repo.get("defaultBranch"))?),
        js::to_string(repo.get("setupStatus"))?,
    );
    if repo
        .get("changeRequestUrl")
        .and_then(crate::non_empty_str)
        .is_some()
    {
        line.push_str(&format!(
            ", change request {}",
            escape_text(js::string_arg(repo.get("changeRequestUrl"))?)
        ));
    }
    Ok(line)
}

fn repositories_of(state: &Map<String, Value>) -> Result<Vec<&Map<String, Value>>, Thrown> {
    js::array_arg(state.get("repositories"))?
        .iter()
        .map(js::object_arg)
        .collect()
}
