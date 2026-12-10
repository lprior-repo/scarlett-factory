//! The AGENTS.md injector: after a completed tool call touches a path governed by an
//! instruction file, emits one `system-reminder` signal carrying that file's contents.
//! Mirrors the dist's `AgentsMDInjector.processInputStep`.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

use super::fs::{InstructionFs, identity_of};
use super::lookup::find_instruction_file_for_path;
use super::messages::{
    completed_tool_args, extract_reminder_path, message_text, metadata_reminder_path,
    parse_invocation_args, path_field_values,
};
use super::paths::{is_within_root, to_absolute};
use super::truncate::truncate_to_token_limit;
use super::xml::render;
use crate::js_string::js_trim;

const REMINDER_TYPE: &str = "dynamic-agents-md";
const DEFAULT_MAX_TOKENS: usize = 1000;

pub struct AgentsMdInjector<'a> {
    pub fs: &'a dyn InstructionFs,
    pub cwd: String,
    /// Fallback contents used when an instruction file is missing or blank.
    pub reminder_text: Option<String>,
    pub max_tokens: usize,
}

impl<'a> AgentsMdInjector<'a> {
    pub fn new(fs: &'a dyn InstructionFs, cwd: String) -> Self {
        Self {
            fs,
            cwd,
            reminder_text: None,
            max_tokens: DEFAULT_MAX_TOKENS,
        }
    }

    fn identity(&self, path: &str) -> String {
        identity_of(self.fs, path, &self.cwd)
    }

    /// Returns the reminder signal to emit, or `None` when there is nothing new to inject.
    /// `messages` are the thread's messages as JSON objects with `role` and `content`;
    /// `ignored` lists instruction paths to skip; `base` bounds the search to a root directory.
    pub fn process(
        &self,
        messages: &[Value],
        ignored: &[String],
        base: Option<&str>,
    ) -> Result<Option<Value>, String> {
        let base = base.filter(|b| !b.is_empty());
        let root_identity = base.map(|b| self.identity(&to_absolute(b, None, &self.cwd)));
        let mut checked: HashSet<String> = HashSet::new();
        let mut ignored_identities: Option<HashSet<String>> = None;

        for invocation in completed_tool_args(messages) {
            let Some(args) = parse_invocation_args(&invocation) else {
                continue;
            };
            for value in path_field_values(&args) {
                let Some(instruction_path) =
                    find_instruction_file_for_path(self.fs, value, base, &self.cwd)
                else {
                    continue;
                };
                let identity = self.identity(&instruction_path);
                if !checked.insert(identity.clone()) {
                    continue;
                }
                if let Some(root) = &root_identity
                    && !is_within_root(&identity, root)
                {
                    continue;
                }
                let ignored_set = ignored_identities.get_or_insert_with(|| {
                    ignored.iter().map(|path| self.identity(path)).collect()
                });
                if ignored_set.contains(&identity) {
                    continue;
                }
                let Some(text) = self.reminder_text_for(&instruction_path) else {
                    continue;
                };
                let markup = reminder_markup(&text, &instruction_path)?;
                if self.has_reminder_already(messages, &markup)? {
                    continue;
                }
                return Ok(Some(reminder_signal(text, &instruction_path)));
            }
        }
        Ok(None)
    }

    fn reminder_text_for(&self, instruction_path: &str) -> Option<String> {
        if let Ok(content) = self.fs.read_file(instruction_path) {
            let trimmed = js_trim(&content);
            if !trimmed.is_empty() {
                return Some(truncate_to_token_limit(trimmed, self.max_tokens));
            }
        }
        self.reminder_text
            .as_deref()
            .map(js_trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    }

    fn has_reminder_already(&self, messages: &[Value], markup: &str) -> Result<bool, String> {
        let reminder_identity = extract_reminder_path(markup).map(|path| self.identity(&path));
        for message in messages {
            let role = message.get("role").and_then(Value::as_str);
            if role != Some("user") && role != Some("signal") {
                continue;
            }
            if let Some(metadata_path) = metadata_reminder_path(message)?
                && !metadata_path.is_empty()
                && Some(self.identity(&metadata_path)) == reminder_identity
            {
                return Ok(true);
            }
            let text = message_text(message);
            if text.contains(markup) {
                return Ok(true);
            }
            if reminder_identity.is_none() {
                continue;
            }
            if let Some(markup_path) = extract_reminder_path(&text)
                && Some(self.identity(&markup_path)) == reminder_identity
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn reminder_markup(text: &str, instruction_path: &str) -> Result<String, String> {
    let attributes = BTreeMap::from([
        ("type".to_owned(), Some(REMINDER_TYPE.to_owned())),
        ("path".to_owned(), Some(instruction_path.to_owned())),
    ]);
    render("system-reminder", &attributes, text)
}

fn reminder_signal(text: String, instruction_path: &str) -> Value {
    json!({
        "type": "reactive",
        "tagName": "system-reminder",
        "contents": text,
        "attributes": { "type": REMINDER_TYPE, "path": instruction_path },
        "metadata": { "path": instruction_path, "type": REMINDER_TYPE },
    })
}
