#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub title: &'static str,
    pub help: &'static str,
    pub value: RowValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowValue {
    Text(String),
    OptionalText(Option<String>),
    Count(usize, &'static str, &'static str),
    Toggle(bool),
    Goal(Option<Goal>),
    Author(Option<Author>),
    Scm(Option<Scm>),
    PullRequest(Option<PullRequest>),
    Globs(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Goal {
    pub kind: Option<String>,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub name: Option<String>,
    pub email: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scm {
    pub provider: String,
    pub repository: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PullRequest {
    pub enabled: bool,
    pub draft: bool,
    pub auto_merge: bool,
    pub merge_strategy: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsModel {
    pub workflow: Vec<Row>,
    pub environment: Vec<Row>,
    pub git: Vec<Row>,
    pub artifacts: Vec<Row>,
}

impl SettingsModel {
    pub fn from_json(snapshot: &serde_json::Value) -> Self {
        let workflow = object(snapshot, "workflow");
        let project = object(snapshot, "project");
        let run = object(snapshot, "run");
        let environment = object(run, "environment");
        let image = object(environment, "image");
        let lifecycle = object(environment, "lifecycle");
        let git = object(run, "git");
        let author = object(git, "author");
        let scm = object(run, "scm");
        let artifacts = object(run, "artifacts");
        let metadata = key_count(run, "metadata")
            + key_count(workflow, "metadata")
            + key_count(project, "metadata");
        let author_name = string(author, "name");
        let author_email = string(author, "email");
        let author = (author_name.is_some() || author_email.is_some()).then_some(Author {
            name: author_name,
            email: author_email,
        });
        let provider = string(scm, "provider");
        let owner = string(scm, "owner");
        let repository = string(scm, "repository");
        let repository = match (owner, repository) {
            (Some(owner), Some(repository)) => Some(format!("{owner}/{repository}")),
            (Some(owner), None) => Some(owner),
            (None, repository) => repository,
        };
        let pull_request = run
            .get("pull_request")
            .filter(|value| value.is_object())
            .map(|pr| PullRequest {
                enabled: boolean(pr, "enabled").unwrap_or(false),
                draft: boolean(pr, "draft").unwrap_or(false),
                auto_merge: boolean(pr, "auto_merge").unwrap_or(false),
                merge_strategy: string(pr, "merge_strategy"),
            });
        let goal = object(run, "goal");
        Self {
            workflow: vec![
                row(
                    "workflow-name",
                    "Name",
                    "Workflow identifier used by this run.",
                    RowValue::Text(
                        string(workflow, "name").unwrap_or_else(|| "Unnamed".to_owned()),
                    ),
                ),
                row(
                    "workflow-description",
                    "Description",
                    "Workflow description.",
                    RowValue::OptionalText(string(workflow, "description")),
                ),
                row(
                    "goal",
                    "Goal",
                    "Goal text or file used for this run.",
                    RowValue::Goal(string(goal, "value").map(|value| Goal {
                        kind: string(goal, "type"),
                        value,
                    })),
                ),
                row(
                    "inputs",
                    "Inputs",
                    "Run input variables.",
                    RowValue::Count(key_count(run, "inputs"), "value", "values"),
                ),
                row(
                    "metadata",
                    "Metadata",
                    "Combined run / workflow / project labels.",
                    RowValue::Count(metadata, "label", "labels"),
                ),
            ],
            environment: vec![
                row(
                    "environment-name",
                    "Name",
                    "Named environment selected for this run.",
                    RowValue::Text(
                        string(environment, "id").unwrap_or_else(|| "Default".to_owned()),
                    ),
                ),
                row(
                    "provider",
                    "Provider",
                    "Sandbox provider for this environment.",
                    RowValue::Text(
                        string(environment, "provider").unwrap_or_else(|| "Unknown".to_owned()),
                    ),
                ),
                row(
                    "image",
                    "Image",
                    "Image or snapshot used for this environment.",
                    RowValue::OptionalText(string(image, "ref")),
                ),
                row(
                    "preserve",
                    "Preserve",
                    "Keep the sandbox after the run completes.",
                    RowValue::Toggle(boolean(lifecycle, "preserve").unwrap_or(false)),
                ),
                row(
                    "stop-on-terminal",
                    "Stop on terminal",
                    "Stop the sandbox when the run reaches a terminal state.",
                    RowValue::Toggle(boolean(lifecycle, "stop_on_terminal").unwrap_or(false)),
                ),
                row(
                    "env",
                    "Env",
                    "Environment variables injected into the sandbox.",
                    RowValue::Count(key_count(environment, "env"), "var", "vars"),
                ),
            ],
            git: vec![
                row(
                    "author",
                    "Author",
                    "Identity used for commits made during the run.",
                    RowValue::Author(author),
                ),
                row(
                    "scm",
                    "SCM",
                    "Source-control provider and repository.",
                    RowValue::Scm(provider.map(|provider| Scm {
                        provider,
                        repository,
                    })),
                ),
                row(
                    "pull-request",
                    "Pull request",
                    "Whether this run opens a PR on completion.",
                    RowValue::PullRequest(pull_request),
                ),
            ],
            artifacts: vec![row(
                "artifacts-include",
                "Include",
                "Workspace-relative globs collected after each stage.",
                RowValue::Globs(strings(artifacts, "include")),
            )],
        }
    }
}

fn row(id: &str, title: &'static str, help: &'static str, value: RowValue) -> Row {
    Row {
        id: id.to_owned(),
        title,
        help,
        value,
    }
}

fn object<'a>(value: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    value
        .get(key)
        .filter(|value| value.is_object())
        .unwrap_or(&serde_json::Value::Null)
}

fn string(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn boolean(value: &serde_json::Value, key: &str) -> Option<bool> {
    value.get(key).and_then(serde_json::Value::as_bool)
}

fn key_count(value: &serde_json::Value, key: &str) -> usize {
    value
        .get(key)
        .and_then(serde_json::Value::as_object)
        .map(|value| value.len())
        .unwrap_or(0)
}

fn strings(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn count_text(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

pub fn author_text(author: Option<&Author>) -> String {
    match author {
        None => "Default".to_owned(),
        Some(Author {
            name: Some(name),
            email: Some(email),
        }) => format!("{name} <{email}>"),
        Some(Author {
            name: Some(name),
            email: None,
        }) => name.clone(),
        Some(Author {
            name: None,
            email: Some(email),
        }) => email.clone(),
        Some(Author {
            name: None,
            email: None,
        }) => "Default".to_owned(),
    }
}

pub fn json_text(snapshot: &serde_json::Value) -> String {
    serde_json::to_string_pretty(snapshot).unwrap_or_default()
}

pub fn error_copy(status: Option<u16>) -> (&'static str, String) {
    let description = match status {
        Some(401 | 403) => "You don't have access to this run's settings.".to_owned(),
        Some(404) => "Run settings are unavailable.".to_owned(),
        Some(status) => format!("Factory returned HTTP {status}."),
        None => "The settings service could not be reached.".to_owned(),
    };
    ("Couldn't load run settings", description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_model_reads_the_frozen_workflow_settings_snapshot() {
        let snapshot = serde_json::json!({
            "project":{"metadata":{"p":"1"}},
            "workflow":{"name":"demo","description":"Demo","metadata":{"w":"1"}},
            "run":{
                "goal":{"type":"prompt","value":"fix bug"},"inputs":{"a":1,"b":2},"metadata":{"r":"1"},
                "environment":{"id":"dev","provider":"daytona","image":{"ref":"img"},"lifecycle":{"preserve":true,"stop_on_terminal":true},"env":{"A":"1"}},
                "git":{"author":{"name":"Ada","email":"ada@example.com"}},
                "scm":{"provider":"github","owner":"acme","repository":"repo"},
                "pull_request":{"enabled":true,"draft":true,"auto_merge":false,"merge_strategy":"squash"},
                "artifacts":{"include":["dist/*"]}
            }
        });
        let model = SettingsModel::from_json(&snapshot);
        assert_eq!(model.workflow[0].value, RowValue::Text("demo".into()));
        assert_eq!(
            model.workflow[2].value,
            RowValue::Goal(Some(Goal {
                kind: Some("prompt".into()),
                value: "fix bug".into()
            }))
        );
        assert_eq!(
            model.workflow[3].value,
            RowValue::Count(2, "value", "values")
        );
        assert_eq!(
            model.workflow[4].value,
            RowValue::Count(3, "label", "labels")
        );
        assert_eq!(model.environment[0].value, RowValue::Text("dev".into()));
        assert_eq!(model.environment[3].value, RowValue::Toggle(true));
        assert_eq!(
            author_text(match &model.git[0].value {
                RowValue::Author(author) => author.as_ref(),
                _ => None,
            }),
            "Ada <ada@example.com>"
        );
        assert_eq!(
            model.git[1].value,
            RowValue::Scm(Some(Scm {
                provider: "github".into(),
                repository: Some("acme/repo".into())
            }))
        );
        assert_eq!(
            model.git[2].value,
            RowValue::PullRequest(Some(PullRequest {
                enabled: true,
                draft: true,
                auto_merge: false,
                merge_strategy: Some("squash".into())
            }))
        );
        assert_eq!(
            model.artifacts[0].value,
            RowValue::Globs(vec!["dist/*".into()])
        );
        assert_eq!(count_text(1, "value", "values"), "1 value");
        assert_eq!(count_text(2, "value", "values"), "2 values");
    }

    #[test]
    fn missing_snapshot_values_use_the_upstream_placeholders() {
        let model =
            SettingsModel::from_json(&serde_json::json!({"project":{},"workflow":{},"run":{}}));
        assert_eq!(model.workflow[0].value, RowValue::Text("Unnamed".into()));
        assert_eq!(model.workflow[2].value, RowValue::Goal(None));
        assert_eq!(model.environment[0].value, RowValue::Text("Default".into()));
        assert_eq!(model.environment[1].value, RowValue::Text("Unknown".into()));
        assert_eq!(model.git[0].value, RowValue::Author(None));
        assert_eq!(model.git[1].value, RowValue::Scm(None));
        assert_eq!(model.git[2].value, RowValue::PullRequest(None));
        assert_eq!(model.artifacts[0].value, RowValue::Globs(vec![]));
        assert_eq!(author_text(None), "Default");
        assert_eq!(error_copy(Some(404)).1, "Run settings are unavailable.");
        assert!(error_copy(Some(403)).1.contains("access"));
    }
}
