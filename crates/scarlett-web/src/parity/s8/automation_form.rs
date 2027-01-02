use dioxus::prelude::*;

use super::api::{
    self, Automation, AutomationInput, AutomationTrigger, Environment, GitTargetInput,
    TriggerInput, WorkflowSourceInput,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CronPreset {
    EveryHour,
    Daily,
    Weekdays,
    Mondays,
    Custom,
}

impl CronPreset {
    pub const ALL: [Self; 5] = [
        Self::EveryHour,
        Self::Daily,
        Self::Weekdays,
        Self::Mondays,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::EveryHour => "Every hour",
            Self::Daily => "Daily 9:00 UTC",
            Self::Weekdays => "Weekdays 9:00",
            Self::Mondays => "Mondays 8:00",
            Self::Custom => "Custom",
        }
    }

    pub fn expression(self) -> Option<&'static str> {
        match self {
            Self::EveryHour => Some("0 * * * *"),
            Self::Daily => Some("0 9 * * *"),
            Self::Weekdays => Some("0 9 * * 1-5"),
            Self::Mondays => Some("0 8 * * 1"),
            Self::Custom => None,
        }
    }

    pub fn from_expression(expression: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|preset| preset.expression() == Some(expression))
            .unwrap_or(Self::Custom)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AutomationFormValues {
    pub id: String,
    pub id_edited: bool,
    pub revision: Option<String>,
    pub name: String,
    pub description: String,
    pub environment_id: String,
    pub target_repository: String,
    pub target_branch: String,
    pub target_tag: String,
    pub target_sha: String,
    pub workflow: String,
    pub uses_remote_workflow: bool,
    pub workflow_source_repository: String,
    pub workflow_source_branch: String,
    pub workflow_source_tag: String,
    pub workflow_source_sha: String,
    pub manual_enabled: bool,
    pub schedule_enabled: bool,
    pub cron: String,
    triggers: Vec<AutomationTrigger>,
    api_edited: bool,
    schedule_edited: bool,
}

impl Default for AutomationFormValues {
    fn default() -> Self {
        Self {
            id: String::new(),
            id_edited: false,
            revision: None,
            name: String::new(),
            description: String::new(),
            environment_id: String::new(),
            target_repository: String::new(),
            target_branch: "main".to_owned(),
            target_tag: String::new(),
            target_sha: String::new(),
            workflow: String::new(),
            uses_remote_workflow: false,
            workflow_source_repository: String::new(),
            workflow_source_branch: "main".to_owned(),
            workflow_source_tag: String::new(),
            workflow_source_sha: String::new(),
            manual_enabled: true,
            schedule_enabled: false,
            cron: "0 9 * * 1-5".to_owned(),
            triggers: Vec::new(),
            api_edited: false,
            schedule_edited: false,
        }
    }
}

impl AutomationFormValues {
    pub fn from_automation(automation: &Automation) -> Self {
        let target = automation.target.git();
        let source = automation.workflow_source.as_ref();
        let values = Self {
            id: automation.id.clone(),
            id_edited: true,
            revision: Some(automation.revision.clone()),
            name: automation.name.clone(),
            description: automation.description.clone().unwrap_or_default(),
            environment_id: automation.environment_id.clone().unwrap_or_default(),
            target_repository: target
                .as_ref()
                .map(|target| target.repo.clone())
                .unwrap_or_default(),
            target_branch: target
                .as_ref()
                .map(|target| target.branch.clone())
                .unwrap_or_else(|| "main".to_owned()),
            target_tag: target
                .as_ref()
                .and_then(|target| target.tag.clone())
                .unwrap_or_default(),
            target_sha: target.and_then(|target| target.sha).unwrap_or_default(),
            workflow: automation.workflow.clone(),
            uses_remote_workflow: source.is_some(),
            workflow_source_repository: source
                .map(|source| source.repo.clone())
                .unwrap_or_default(),
            workflow_source_branch: source
                .map(|source| source.branch.clone())
                .unwrap_or_else(|| "main".to_owned()),
            workflow_source_tag: source
                .and_then(|source| source.tag.clone())
                .unwrap_or_default(),
            workflow_source_sha: source
                .and_then(|source| source.sha.clone())
                .unwrap_or_default(),
            manual_enabled: automation
                .triggers
                .iter()
                .find(|trigger| matches!(trigger, AutomationTrigger::Api { .. }))
                .is_some_and(AutomationTrigger::enabled),
            schedule_enabled: automation
                .schedules()
                .next()
                .is_some_and(AutomationTrigger::enabled),
            cron: automation
                .schedules()
                .find_map(AutomationTrigger::schedule)
                .map(|(_, _, expression)| expression.to_owned())
                .unwrap_or_else(|| "0 9 * * 1-5".to_owned()),
            triggers: automation.triggers.clone(),
            api_edited: false,
            schedule_edited: false,
        };
        values
    }

    pub fn rename(&mut self, name: String) {
        self.name = name;
        if !self.id_edited {
            self.id = kebabify(&self.name);
        }
    }

    pub fn input(&self) -> AutomationInput {
        let mut triggers = self.triggers.clone();
        if self.triggers.is_empty() || self.api_edited {
            update_api_trigger(&mut triggers, self.manual_enabled);
        }
        if self.triggers.is_empty() || self.schedule_edited {
            update_schedule_trigger(&mut triggers, self.schedule_enabled, &self.cron);
        }
        AutomationInput {
            id: Some(self.id.trim().to_owned()),
            name: self.name.trim().to_owned(),
            description: (!self.description.trim().is_empty())
                .then(|| self.description.trim().to_owned()),
            environment_id: self.environment_id.clone(),
            target: GitTargetInput {
                kind: "git",
                repo: self.target_repository.trim().to_owned(),
                branch: self.target_branch.trim().to_owned(),
                tag: optional(&self.target_tag),
                sha: optional(&self.target_sha).map(|sha| sha.to_lowercase()),
            },
            workflow: self.workflow.trim().to_owned(),
            workflow_source: self.uses_remote_workflow.then(|| WorkflowSourceInput {
                repo: self.workflow_source_repository.trim().to_owned(),
                branch: self.workflow_source_branch.trim().to_owned(),
                tag: optional(&self.workflow_source_tag),
                sha: optional(&self.workflow_source_sha).map(|sha| sha.to_lowercase()),
            }),
            triggers: triggers.iter().map(TriggerInput::from).collect(),
        }
    }
}

fn update_api_trigger(triggers: &mut Vec<AutomationTrigger>, enabled: bool) {
    if let Some(trigger) = triggers
        .iter_mut()
        .find(|trigger| matches!(trigger, AutomationTrigger::Api { .. }))
    {
        trigger.set_enabled(enabled);
    } else if enabled {
        triggers.push(AutomationTrigger::Api {
            id: "manual".to_owned(),
            enabled: true,
        });
    }
}

fn update_schedule_trigger(triggers: &mut Vec<AutomationTrigger>, enabled: bool, cron: &str) {
    if let Some(AutomationTrigger::Schedule {
        enabled: current,
        expression,
        ..
    }) = triggers
        .iter_mut()
        .find(|trigger| matches!(trigger, AutomationTrigger::Schedule { .. }))
    {
        *current = enabled;
        *expression = cron.trim().to_owned();
    } else if enabled {
        triggers.push(AutomationTrigger::Schedule {
            id: "schedule".to_owned(),
            enabled: true,
            expression: cron.trim().to_owned(),
        });
    }
}

fn optional(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.trim().to_owned())
}

pub fn kebabify(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut dash = false;
    for character in value.to_lowercase().chars() {
        if character.is_ascii_alphanumeric() || character == '-' {
            if character == '-' {
                if !result.is_empty() && !dash {
                    result.push('-');
                }
                dash = true;
            } else {
                result.push(character);
                dash = false;
            }
        } else if !result.is_empty() && !dash {
            result.push('-');
            dash = true;
        }
    }
    while result.ends_with('-') {
        result.pop();
    }
    result
}

pub fn valid_sha(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || (value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub fn valid_cron(value: &str) -> bool {
    let fields: Vec<_> = value.split_whitespace().collect();
    let ranges = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
    fields.len() == ranges.len()
        && fields
            .iter()
            .zip(ranges)
            .all(|(field, (minimum, maximum))| valid_cron_field(field, minimum, maximum))
}

fn valid_cron_field(field: &str, minimum: u32, maximum: u32) -> bool {
    !field.is_empty()
        && field.split(',').all(|item| {
            let mut parts = item.split('/');
            let base = parts.next().unwrap_or_default();
            let step = parts.next();
            let valid_step = step.is_none_or(|step| {
                !step.is_empty()
                    && step.bytes().all(|byte| byte.is_ascii_digit())
                    && step.parse::<u32>().ok().is_some_and(|step| step > 0)
            });
            if parts.next().is_some() || !valid_step {
                return false;
            }
            if base == "*" {
                return true;
            }
            let mut bounds = base.split('-');
            let number = |value: &str| {
                (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
                    .then(|| value.parse::<u32>().ok())
                    .flatten()
            };
            let first = bounds.next().and_then(number);
            let second = bounds.next().map(number);
            if bounds.next().is_some() {
                return false;
            }
            match (first, second) {
                (Some(first), None) => (minimum..=maximum).contains(&first),
                (Some(first), Some(Some(last))) => {
                    (minimum..=maximum).contains(&first)
                        && (minimum..=maximum).contains(&last)
                        && first <= last
                }
                _ => false,
            }
        })
}

pub fn describe_cron(expression: &str) -> String {
    let expression = expression.trim();
    let preset = CronPreset::from_expression(expression);
    if preset != CronPreset::Custom {
        return preset.label().to_owned();
    }
    if !valid_cron(expression) {
        return "Waiting for a valid expression…".to_owned();
    }
    "Computed when saved".to_owned()
}

pub fn is_form_valid(values: &AutomationFormValues) -> bool {
    !values.id.trim().is_empty()
        && !values.name.trim().is_empty()
        && !values.environment_id.trim().is_empty()
        && !values.target_repository.trim().is_empty()
        && !values.target_branch.trim().is_empty()
        && valid_sha(&values.target_sha)
        && !values.workflow.trim().is_empty()
        && (!values.uses_remote_workflow
            || (!values.workflow_source_repository.trim().is_empty()
                && !values.workflow_source_branch.trim().is_empty()
                && valid_sha(&values.workflow_source_sha)))
        && (!values.schedule_enabled || valid_cron(&values.cron))
}

pub fn values_from_run(
    run: &api::AutomationRun,
    state: Option<&serde_json::Value>,
    settings: Option<&serde_json::Value>,
    environments: &[Environment],
) -> AutomationFormValues {
    let name = run
        .title
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or(run.workflow.name.as_deref())
        .or(run.workflow.graph_name.as_deref())
        .or(run.workflow.slug.as_deref())
        .unwrap_or("New automation");
    let target = state
        .and_then(|state| state.get("spec"))
        .and_then(|spec| spec.get("target"))
        .and_then(|target| {
            (target.get("kind").and_then(serde_json::Value::as_str) == Some("git")).then(|| target)
        });
    let repository = target
        .and_then(|target| target.get("repo"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .or_else(|| settings_repository(settings))
        .or_else(|| {
            run.repository
                .as_ref()
                .and_then(|repository| repository.name.as_deref())
                .and_then(github_repository)
        })
        .or_else(|| {
            run.repository
                .as_ref()
                .and_then(|repository| repository.origin_url.as_deref())
                .and_then(github_repository)
        })
        .unwrap_or_default();
    let branch = target
        .and_then(|target| target.get("branch"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            run.sandbox
                .as_ref()
                .and_then(|sandbox| sandbox.get("clone_branch"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "main".to_owned());
    let environment_id = settings
        .and_then(|settings| settings.pointer("/run/environment/id"))
        .and_then(serde_json::Value::as_str)
        .filter(|id| {
            environments
                .iter()
                .any(|environment| environment.id == *id && environment.compatible())
        })
        .unwrap_or_default()
        .to_owned();
    let workflow = run
        .workflow
        .slug
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| run.workflow.name.as_deref().map(kebabify))
        .or_else(|| run.workflow.graph_name.as_deref().map(kebabify))
        .unwrap_or_else(|| kebabify(name));
    AutomationFormValues {
        id: kebabify(name),
        name: name.to_owned(),
        environment_id,
        target_repository: repository,
        target_branch: branch,
        target_tag: target
            .and_then(|target| target.get("tag"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        target_sha: target
            .and_then(|target| target.get("sha"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        workflow,
        ..AutomationFormValues::default()
    }
}

fn settings_repository(settings: Option<&serde_json::Value>) -> Option<String> {
    let settings = settings?;
    for pointer in ["/run/repository", "/repository", "/run/repo", "/repo"] {
        if let Some(repository) = settings
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .and_then(github_repository)
        {
            return Some(repository);
        }
    }
    None
}

fn github_repository(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(path) = value.strip_prefix("git@github.com:") {
        return repository_path(path);
    }
    if let Some(path) = value
        .strip_prefix("https://github.com/")
        .or_else(|| value.strip_prefix("http://github.com/"))
    {
        return repository_path(path);
    }
    repository_path(value)
}

fn repository_path(value: &str) -> Option<String> {
    let path = value.trim_end_matches('/').trim_end_matches(".git");
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    (parts.len() == 2 && parts.iter().all(|part| !part.is_empty())).then(|| parts.join("/"))
}

#[derive(Props, Clone, PartialEq)]
pub struct AutomationFormProps {
    pub project_id: String,
    pub values: AutomationFormValues,
    pub reset_key: String,
    pub environments: Vec<Environment>,
    pub environments_loading: bool,
    pub environments_error: Option<String>,
    pub submit_label: String,
    pub busy: bool,
    pub error: Option<String>,
    pub lock_id_and_target: bool,
    pub on_change: EventHandler<AutomationFormValues>,
    pub on_submit: EventHandler<AutomationFormValues>,
    pub on_cancel: EventHandler<()>,
}

#[component]
pub fn AutomationForm(props: AutomationFormProps) -> Element {
    let initial = props.values.clone();
    let mut values = use_signal(|| initial);
    let mut applied_key = use_signal(|| props.reset_key.clone());
    let received_key = props.reset_key.clone();
    let received = props.values.clone();
    use_effect(use_reactive!(|(received_key, received)| {
        let replacement = {
            let applied = applied_key.peek();
            reset_values(applied.as_str(), &received_key, &received)
        };
        if let Some(replacement) = replacement {
            applied_key.set(received_key);
            values.set(replacement);
        }
    }));
    let snapshot = values();
    let project_id = props.project_id.clone();
    let environments_ready = !props.environments_loading && props.environments_error.is_none();
    let selected_available = props
        .environments
        .iter()
        .any(|environment| environment.id == snapshot.environment_id && environment.compatible());
    let disabled =
        props.busy || !environments_ready || !selected_available || !is_form_valid(&snapshot);
    let on_change = props.on_change;
    let submit = props.on_submit;
    let mut change = move |next: AutomationFormValues| {
        values.set(next.clone());
        on_change.call(next);
    };

    rsx! {
        form {
            class: "automation-form",
            "data-testid": "automation-form",
            onsubmit: move |event| {
                event.prevent_default();
                if !disabled {
                    submit.call(values());
                }
            },
            if let Some(error) = &props.error {
                div { role: "alert", "data-testid": "automation-form-error", "{error}" }
            }
            section { class: "form-panel", h2 { "Basics" }
                label { r#for: "automation-name", "Automation name " span { aria_label: "required", "*" } }
                input {
                    id: "automation-name",
                    value: "{snapshot.name}",
                    placeholder: "Fix Build",
                    required: true,
                    oninput: move |event| {
                        let mut next = values();
                        next.rename(event.value());
                        change(next);
                    },
                }
                p { "Shown wherever this automation is listed." }
                if !props.lock_id_and_target {
                    label { r#for: "automation-id", "Automation slug " span { aria_label: "required", "*" } }
                    input {
                        id: "automation-id",
                        value: "{snapshot.id}",
                        placeholder: "fix-build",
                        required: true,
                        oninput: move |event| {
                            let mut next = values();
                            next.id = kebabify(&event.value());
                            next.id_edited = true;
                            change(next);
                        },
                    }
                    p { "Identifier used in the URL: /automations/{{slug}}" }
                }
                label { r#for: "automation-description", "Automation description " span { "Optional" } }
                textarea {
                    id: "automation-description",
                    value: "{snapshot.description}",
                    placeholder: "Diagnose and fix CI build failures by analyzing logs and applying targeted patches.",
                    oninput: move |event| {
                        let mut next = values();
                        next.description = event.value();
                        change(next);
                    },
                }
                p { "A short summary teammates will see when browsing automations." }
            }
            section { class: "form-panel", h2 { "Runtime" }
                label { r#for: "automation-environment", "Automation environment " span { aria_label: "required", "*" } }
                select {
                    id: "automation-environment",
                    value: "{snapshot.environment_id}",
                    disabled: props.environments_loading,
                    onchange: move |event| {
                        let mut next = values();
                        next.environment_id = event.value();
                        change(next);
                    },
                    if props.environments_loading {
                        option { value: "", selected: snapshot.environment_id.is_empty(), "Loading environments…" }
                    } else {
                        option { value: "", selected: snapshot.environment_id.is_empty(), "Select an environment…" }
                    }
                    for environment in compatible_environments(&props.environments) {
                        option { key: "{environment.id}", value: "{environment.id}", selected: environment.id == snapshot.environment_id, "{environment.id} · {environment.provider}" }
                    }
                    if !snapshot.environment_id.is_empty() && !selected_available {
                        option { value: "{snapshot.environment_id}", selected: true, "{snapshot.environment_id} (unavailable)" }
                    }
                }
                p { "Server-managed Docker or Daytona environment used whenever this automation runs." }
                if let Some(error) = &props.environments_error {
                    p { role: "alert", "{error}" }
                } else if !props.environments_loading && props.environments.iter().all(|environment| !environment.compatible()) {
                    p { "No Docker or Daytona environments are available. Create an environment before saving this automation." }
                    Link { to: crate::routes::Route::SettingsEnvironmentsNew { project_id: project_id.clone(), provider: None }, "Create an environment" }
                } else if !snapshot.environment_id.is_empty() && !selected_available {
                    p { role: "alert", "This environment is no longer available. Choose another environment before saving." }
                }
            }
            if !props.lock_id_and_target {
                section { class: "form-panel", h2 { "Run target" }
                    label { r#for: "automation-repository", "Run target repository " span { aria_label: "required", "*" } }
                    input { id: "automation-repository", value: "{snapshot.target_repository}", placeholder: "acme/orders-api", required: true,
                        oninput: move |event| { let mut next = values(); next.target_repository = event.value(); change(next); } }
                    label { r#for: "automation-branch", "Working branch " span { aria_label: "required", "*" } }
                    input { id: "automation-branch", value: "{snapshot.target_branch}", required: true,
                        oninput: move |event| { let mut next = values(); next.target_branch = event.value(); change(next); } }
                    label { r#for: "automation-tag", "Tag " span { "Optional" } }
                    input { id: "automation-tag", value: "{snapshot.target_tag}", placeholder: "v1.2.3",
                        oninput: move |event| { let mut next = values(); next.target_tag = event.value(); change(next); } }
                    label { r#for: "automation-sha", "Exact commit SHA " span { "Optional" } }
                    input { id: "automation-sha", value: "{snapshot.target_sha}", aria_invalid: if valid_sha(&snapshot.target_sha) { "false" } else { "true" },
                        oninput: move |event| { let mut next = values(); next.target_sha = event.value(); change(next); } }
                    if !valid_sha(&snapshot.target_sha) {
                        p { role: "alert", "Enter exactly 40 hexadecimal characters." }
                    }
                }
            }
            section { class: "form-panel", h2 { "Workflow" }
                label { r#for: "automation-workflow", "Workflow slug " span { aria_label: "required", "*" } }
                input { id: "automation-workflow", value: "{snapshot.workflow}", placeholder: "patch-cves", required: true,
                    oninput: move |event| { let mut next = values(); next.workflow = kebabify(&event.value()); change(next); } }
                label {
                    input { r#type: "checkbox", checked: snapshot.uses_remote_workflow,
                        onchange: move |event| { let mut next = values(); next.uses_remote_workflow = event.checked(); change(next); } }
                    " Use a remote workflow"
                }
                p { "Load workflow files from a GitHub repository and revision instead of the run target checkout. The repository may match the run target." }
                if snapshot.uses_remote_workflow {
                    label { r#for: "workflow-source-repository", "Remote workflow repository " span { aria_label: "required", "*" } }
                    input { id: "workflow-source-repository", value: "{snapshot.workflow_source_repository}", placeholder: "acme/automation-workflows",
                        oninput: move |event| { let mut next = values(); next.workflow_source_repository = event.value(); change(next); } }
                    label { r#for: "workflow-source-branch", "Branch " span { aria_label: "required", "*" } }
                    input { id: "workflow-source-branch", value: "{snapshot.workflow_source_branch}",
                        oninput: move |event| { let mut next = values(); next.workflow_source_branch = event.value(); change(next); } }
                    label { r#for: "workflow-source-tag", "Tag " span { "Optional" } }
                    input { id: "workflow-source-tag", value: "{snapshot.workflow_source_tag}", placeholder: "v1.2.3",
                        oninput: move |event| { let mut next = values(); next.workflow_source_tag = event.value(); change(next); } }
                    label { r#for: "workflow-source-sha", "Remote workflow exact commit SHA " span { "Optional" } }
                    input { id: "workflow-source-sha", value: "{snapshot.workflow_source_sha}", aria_invalid: if valid_sha(&snapshot.workflow_source_sha) { "false" } else { "true" },
                        oninput: move |event| { let mut next = values(); next.workflow_source_sha = event.value(); change(next); } }
                    if !valid_sha(&snapshot.workflow_source_sha) {
                        p { role: "alert", "Enter exactly 40 hexadecimal characters." }
                    }
                }
            }
            section { class: "form-panel", h2 { "Triggers" }
                label {
                    input { r#type: "checkbox", checked: snapshot.manual_enabled,
                        onchange: move |event| { let mut next = values(); next.manual_enabled = event.checked(); next.api_edited = true; change(next); } }
                    " Enable manual and API triggers"
                }
                p { "Start a run by clicking Run in the UI or calling the API." }
                label {
                    input { r#type: "checkbox", checked: snapshot.schedule_enabled,
                        onchange: move |event| { let mut next = values(); next.schedule_enabled = event.checked(); next.schedule_edited = true; change(next); } }
                    " Enable scheduled triggers"
                }
                p { "Start runs automatically on a recurring cron schedule." }
                if snapshot.schedule_enabled {
                    label { r#for: "automation-cron", "Cron expression" }
                    input { id: "automation-cron", value: "{snapshot.cron}", aria_invalid: if valid_cron(&snapshot.cron) { "false" } else { "true" },
                        oninput: move |event| { let mut next = values(); next.cron = event.value(); next.schedule_edited = true; change(next); } }
                    p { "Five-field POSIX cron in UTC" }
                    p { "Next run: {describe_cron(&snapshot.cron)}" }
                    div { class: "cron-presets",
                        for preset in CronPreset::ALL.into_iter().filter(|preset| *preset != CronPreset::Custom) {
                            button {
                                key: "{preset.label()}",
                                r#type: "button",
                                aria_pressed: if snapshot.cron == preset.expression().unwrap_or_default() { "true" } else { "false" },
                                onclick: move |_| { let mut next = values(); next.cron = preset.expression().unwrap_or_default().to_owned(); next.schedule_edited = true; change(next); },
                                "{preset.label()}"
                            }
                        }
                    }
                }
            }
            div { class: "form-actions",
                button { r#type: "button", disabled: props.busy, onclick: move |_| props.on_cancel.call(()), "Cancel" }
                button { r#type: "submit", disabled: disabled, "data-testid": "automation-submit",
                    if props.busy { "Saving…" } else { "{props.submit_label}" }
                }
            }
        }
    }
}

pub fn reset_values(
    applied_key: &str,
    received_key: &str,
    received: &AutomationFormValues,
) -> Option<AutomationFormValues> {
    (applied_key != received_key).then(|| received.clone())
}

pub fn compatible_environments(environments: &[Environment]) -> Vec<Environment> {
    let mut environments: Vec<_> = environments
        .iter()
        .filter(|environment| environment.compatible())
        .cloned()
        .collect();
    environments.sort_by(|left, right| left.id.cmp(&right.id));
    environments
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upstream_presets_validation_and_slug_match() {
        assert_eq!(kebabify(" Fix   Build--v2! "), "fix-build-v2");
        assert!(valid_sha(""));
        assert!(valid_sha(&"a".repeat(40)));
        assert!(!valid_sha("abc"));
        assert_eq!(CronPreset::Weekdays.expression(), Some("0 9 * * 1-5"));
        assert_eq!(describe_cron("bad"), "Waiting for a valid expression…");
        assert_eq!(describe_cron("0 9 * * 1-5"), "Weekdays 9:00");
        assert_eq!(describe_cron("15 2 * * *"), "Computed when saved");
        assert!(valid_cron("*/15 0-23/2 1,15 * 1-5"));
        assert!(valid_cron("0 9 * * 7"));
        assert!(!valid_cron("999 999 999 999 999"));
        assert!(!valid_cron("0 24 * * *"));
        assert!(!valid_cron("0 9 * * 1-"));
        assert!(!valid_cron("0 9 * * 5-1"));
        assert!(!valid_cron("0 9 * * */0"));
        assert!(!valid_cron("0 9 * * 1,,2"));
        assert!(!valid_cron("+1 9 * * *"));
        assert!(!valid_cron("0 9 * * * /2"));
        assert_eq!(
            describe_cron("999 999 999 999 999"),
            "Waiting for a valid expression…"
        );
        let mut values = AutomationFormValues::default();
        assert!(!is_form_valid(&values));
        values.rename("Fix Build".into());
        values.target_repository = "fabro-sh/fabro".into();
        values.workflow = "patch-cves".into();
        values.environment_id = "daytona-smoke".into();
        assert!(is_form_valid(&values));
        assert_eq!(values.id, "fix-build");
    }

    #[test]
    fn request_body_has_create_id_but_replace_omits_it() {
        let mut values = AutomationFormValues::default();
        values.id = "fix-build".into();
        values.name = "Fix Build".into();
        values.environment_id = "docker".into();
        values.target_repository = "acme/orders".into();
        values.workflow = "patch-cves".into();
        values.target_sha = "ABCDEF".repeat(6).chars().take(40).collect();
        values.schedule_enabled = true;
        values.cron = "0 9 * * 1-5".into();
        let body = serde_json::to_value(values.input()).unwrap();
        assert_eq!(body["id"], "fix-build");
        assert_eq!(body["target"]["sha"], values.target_sha.to_lowercase());
        assert_eq!(body["triggers"][0]["type"], "api");
        assert_eq!(body["triggers"][1]["id"], "schedule");
        let mut replacement = values.input();
        replacement.id = None;
        assert!(
            serde_json::to_value(replacement)
                .unwrap()
                .get("id")
                .is_none()
        );
    }

    #[test]
    fn edit_values_preserve_all_triggers_and_only_change_visible_controls() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ]
        }))
        .unwrap();
        let mut values = AutomationFormValues::from_automation(&automation);
        values.rename("Renamed".into());
        values.manual_enabled = true;
        values.schedule_enabled = true;
        values.cron = "0 10 * * *".into();
        let untouched = serde_json::to_value(values.input()).unwrap();
        assert_eq!(
            untouched["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ])
        );
        values.api_edited = true;
        values.schedule_edited = true;
        let body = serde_json::to_value(values.input()).unwrap();
        assert_eq!(
            body["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": true},
                {"id": "nightly", "type": "schedule", "enabled": true, "expression": "0 10 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ])
        );
    }

    #[test]
    fn editing_one_trigger_type_leaves_the_other_untouched() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"}
            ]
        }))
        .unwrap();
        let mut values = AutomationFormValues::from_automation(&automation);
        assert!(!values.manual_enabled);
        assert!(!values.schedule_enabled);
        values.cron = "0 10 * * *".into();
        values.schedule_edited = true;
        assert_eq!(
            serde_json::to_value(values.input()).unwrap()["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 10 * * *"}
            ])
        );
    }

    #[test]
    fn disabled_triggers_survive_a_name_only_edit() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ]
        }))
        .unwrap();
        let mut values = AutomationFormValues::from_automation(&automation);
        values.rename("Renamed".into());
        assert_eq!(
            serde_json::to_value(values.input()).unwrap()["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ])
        );
    }

    #[test]
    fn edit_values_preserve_locked_target_and_remote_source() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main", "tag": "v1"},
            "workflow": "patch-cves", "workflow_source": {"repo": "acme/workflows", "branch": "main"},
            "triggers": [{"id": "manual", "type": "api", "enabled": false}]
        })).unwrap();
        let values = AutomationFormValues::from_automation(&automation);
        assert_eq!(values.revision.as_deref(), Some("r1"));
        assert!(values.uses_remote_workflow);
        assert!(!values.manual_enabled);
        assert_eq!(values.input().target.tag.as_deref(), Some("v1"));
    }

    #[test]
    fn run_prefill_uses_git_target() {
        let _automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [{"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"}]
        })).unwrap();
        let run: api::AutomationRun = serde_json::from_value(json!({
            "id": "run-1", "title": "Fix Build", "lifecycle": {"status": {"kind": "succeeded"}},
            "timestamps": {"created_at": "2027-01-01T00:00:00Z"}, "workflow": {"slug": "patch-cves"}
        }))
        .unwrap();
        let state = json!({"spec": {"target": {"kind": "git", "repo": "acme/orders", "branch": "release"}}});
        let prefilled = values_from_run(&run, Some(&state), None, &[]);
        assert_eq!(prefilled.id, "fix-build");
        assert_eq!(prefilled.target_branch, "release");
        assert_eq!(prefilled.workflow, "patch-cves");
    }

    #[test]
    fn unrelated_refresh_preserves_same_source_edits() {
        let mut draft = AutomationFormValues { name: "User edit".into(), ..Default::default() };
        let refreshed = AutomationFormValues { name: "Server refresh".into(), ..Default::default() };
        if let Some(replacement) = reset_values("run-a", "run-a", &refreshed) {
            draft = replacement;
        }
        assert_eq!(draft.name, "User edit");
    }

    #[test]
    fn changed_source_replaces_edits_with_only_that_source() {
        let mut draft = AutomationFormValues { name: "User edit".into(), ..Default::default() };
        let source_b = AutomationFormValues { name: "Source B".into(), target_branch: "release".into(), ..Default::default() };
        if let Some(replacement) = reset_values("run-a", "run-b", &source_b) {
            draft = replacement;
        }
        assert_eq!(draft, source_b);
    }

    #[test]
    fn removing_source_clears_the_previous_prefill() {
        let mut draft = AutomationFormValues { name: "Source A".into(), ..Default::default() };
        if let Some(replacement) = reset_values("run-a", "", &AutomationFormValues::default()) {
            draft = replacement;
        }
        assert_eq!(draft, AutomationFormValues::default());
    }

    #[test]
    fn environment_options_keep_only_compatible_and_sorted() {
        let environments = vec![
            Environment { id: "zeta".into(), provider: "docker".into() },
            Environment { id: "local".into(), provider: "local".into() },
            Environment { id: "alpha".into(), provider: "daytona".into() },
        ];
        let options = compatible_environments(&environments);
        assert_eq!(
            options.iter().map(|environment| environment.id.as_str()).collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
        assert!(environments.iter().any(|environment| !environment.compatible()));
    }

    #[test]
    fn prefill_environment_is_selected_only_when_available() {
        let run: api::AutomationRun = serde_json::from_value(json!({
            "id": "run-2", "title": "Fix Build", "lifecycle": {"status": {"kind": "succeeded"}},
            "timestamps": {"created_at": "2027-01-01T00:00:00Z"}, "workflow": {"slug": "patch-cves"}
        }))
        .unwrap();
        let settings = json!({"run": {"environment": {"id": "docker"}}});
        let available = Environment { id: "docker".into(), provider: "docker".into() };
        let local = Environment { id: "local".into(), provider: "local".into() };
        let with_available = values_from_run(&run, Some(&settings), None, std::slice::from_ref(&available));
        assert_eq!(with_available.environment_id, "docker");
        let without_available = values_from_run(&run, Some(&settings), None, std::slice::from_ref(&local));
        assert_eq!(without_available.environment_id, "");
    }
}
