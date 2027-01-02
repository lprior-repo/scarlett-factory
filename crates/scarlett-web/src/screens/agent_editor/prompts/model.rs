use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    rules::{self, Group},
    schema::{self, Variable},
};

pub(super) const PER_PAGE: usize = 50;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct PromptBlock {
    pub(super) id: String,
    #[serde(default)]
    pub(super) active_version_id: Option<String>,
    #[serde(default)]
    pub(super) resolved_version_id: Option<String>,
    #[serde(default)]
    pub(super) has_draft: bool,
    #[serde(default)]
    pub(super) updated_at: String,
    #[serde(flatten)]
    pub(super) source: Source,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Source {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) content: String,
    #[serde(default)]
    pub(super) rules: Option<Group>,
    #[serde(default)]
    pub(super) request_context_schema: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct PromptPage {
    pub(super) prompt_blocks: Vec<PromptBlock>,
    pub(super) total: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Version {
    pub(super) id: String,
    pub(super) version_number: u32,
    #[serde(default)]
    pub(super) created_at: String,
    #[serde(flatten)]
    pub(super) source: Source,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct VersionPage {
    pub(super) versions: Vec<Version>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Agent {
    pub(super) id: String,
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) instructions: Value,
}

impl Agent {
    pub(super) fn label(&self) -> &str {
        match self.name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => name,
            None => &self.id,
        }
    }

    pub(super) fn uses(&self, block_id: &str) -> bool {
        self.instructions.as_array().is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block.get("type").and_then(Value::as_str) == Some("prompt_block_ref")
                    && block.get("id").and_then(Value::as_str) == Some(block_id)
            })
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentPage {
    pub(super) agents: Vec<Agent>,
    #[serde(default)]
    pub(super) has_more: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Params {
    pub(super) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<String>,
    pub(super) content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) rules: Option<Group>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) request_context_schema: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Asc,
    Desc,
}

impl Direction {
    pub(super) fn from_address(sort: Option<&str>, dir: Option<&str>) -> Option<Self> {
        (sort == Some("updatedAt")).then(|| {
            if dir == Some("desc") {
                Self::Desc
            } else {
                Self::Asc
            }
        })
    }

    pub(super) const fn toggled(current: Option<Self>) -> Self {
        match current {
            Some(Self::Asc) => Self::Desc,
            Some(Self::Desc) | None => Self::Asc,
        }
    }

    pub(super) const fn address(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }

    pub(super) const fn order(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Form {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) content: String,
    pub(super) rules: Option<Group>,
    pub(super) variables: Option<Vec<Variable>>,
    pub(super) original_schema: Option<Value>,
    pub(super) original_projection: Option<Value>,
}

impl Form {
    pub(super) fn from_source(source: &Source) -> Self {
        let variables = source
            .request_context_schema
            .as_ref()
            .map(schema::variables)
            .unwrap_or_default();
        let original_projection = source
            .request_context_schema
            .as_ref()
            .map(|_| schema::editable_schema(&variables));
        Self {
            name: source.name.clone(),
            description: match &source.description {
                Some(description) => description.clone(),
                None => String::new(),
            },
            content: source.content.clone(),
            rules: source.rules.clone(),
            variables: Some(variables),
            original_schema: source.request_context_schema.clone(),
            original_projection,
        }
    }

    pub(super) fn schema(&self) -> Option<Value> {
        self.variables.as_deref().map(|variables| {
            match (&self.original_schema, &self.original_projection) {
                (Some(original), Some(before)) => schema::patch_schema(original, before, variables),
                _ => schema::to_schema(variables),
            }
        })
    }

    pub(super) fn params(&self) -> Params {
        Params {
            name: self.name.clone(),
            description: Some(self.description.clone()).filter(|text| !text.is_empty()),
            content: self.content.clone(),
            rules: self.rules.clone(),
            request_context_schema: self.schema(),
        }
    }

    pub(super) fn errors(&self) -> Errors {
        let rules = self.rules.as_ref().and_then(|group| {
            let schema = self.schema()?;
            rules::invalid_rule(group, &schema)
        });
        Errors {
            rules,
            name: if self.name.trim().is_empty() {
                Some("Name is required")
            } else if length(&self.name) > 100 {
                Some("Name must be 100 characters or less")
            } else {
                None
            },
            description: (length(&self.description) > 500)
                .then_some("Description must be 500 characters or less"),
            content: self
                .content
                .trim()
                .is_empty()
                .then_some("Content is required"),
        }
    }

    fn same_variables(&self, other: &Self) -> bool {
        self.variables == other.variables || self.schema() == other.schema()
    }
}

fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Errors {
    pub(super) name: Option<&'static str>,
    pub(super) description: Option<&'static str>,
    pub(super) content: Option<&'static str>,
    pub(super) rules: Option<String>,
}

impl Errors {
    pub(super) fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.content.is_none()
            && self.rules.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Draft {
    pub(super) form: Form,
    saved: Form,
    validated: bool,
}

impl Draft {
    pub(super) fn new(source: &Source) -> Self {
        let form = Form::from_source(source);
        Self {
            saved: form.clone(),
            form,
            validated: false,
        }
    }

    pub(super) fn is_dirty(&self) -> bool {
        let (form, saved) = (&self.form, &self.saved);
        form.name != saved.name
            || form.description != saved.description
            || form.content != saved.content
            || form.rules != saved.rules
            || !form.same_variables(saved)
    }

    pub(super) fn errors(&self) -> Errors {
        if self.validated {
            self.form.errors()
        } else {
            Errors::default()
        }
    }

    pub(super) fn submit(&mut self) -> Option<Form> {
        self.validated = true;
        self.form.errors().is_empty().then(|| self.form.clone())
    }

    pub(super) fn mark_saved(&mut self, submitted: Form) {
        self.saved = submitted;
        self.validated = false;
    }

    pub(super) fn refresh(&mut self, source: &Source) {
        let latest = Form::from_source(source);
        let (form, saved) = (&mut self.form, &self.saved);
        if form.name == saved.name {
            form.name.clone_from(&latest.name);
        }
        if form.description == saved.description {
            form.description.clone_from(&latest.description);
        }
        if form.content == saved.content {
            form.content.clone_from(&latest.content);
        }
        if form.rules == saved.rules {
            form.rules.clone_from(&latest.rules);
        }
        if form.same_variables(saved) && !form.same_variables(&latest) {
            form.variables.clone_from(&latest.variables);
            form.original_schema.clone_from(&latest.original_schema);
            form.original_projection
                .clone_from(&latest.original_projection);
        }
        self.saved = latest;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VersionMark {
    Published,
    Draft,
}

pub(super) fn version_mark(
    versions: &[Version],
    version: &Version,
    active: Option<&str>,
) -> Option<VersionMark> {
    let active = versions
        .iter()
        .find(|candidate| Some(candidate.id.as_str()) == active)?;
    if active.id == version.id {
        Some(VersionMark::Published)
    } else {
        (version.version_number > active.version_number).then_some(VersionMark::Draft)
    }
}
