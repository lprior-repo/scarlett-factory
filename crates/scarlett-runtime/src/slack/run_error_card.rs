use crate::slack::links::{memory_settings_link, model_settings_link};
use crate::slack::voice_clips::LinkButton;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunErrorRecovery {
    Credentials,
    Model,
    MemoryModel,
    Credits,
    Continue,
    NewSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunErrorCredential<'a> {
    pub label: &'a str,
    pub owner_id: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunErrorTarget<'a> {
    pub factory_project_id: Option<&'a str>,
    pub session_url: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunErrorCardInput<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub recoveries: &'a [RunErrorRecovery],
    pub model: Option<&'a str>,
    pub request_id: Option<&'a str>,
    pub factory_ui_origin: Option<&'a str>,
    pub session_model_id: Option<&'a str>,
    pub credential: Option<&'a RunErrorCredential<'a>>,
    pub target: Option<&'a RunErrorTarget<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunErrorCard {
    pub title: String,
    pub children: Vec<RunErrorCardChild>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunErrorCardChild {
    Text {
        content: String,
        style: Option<RunErrorTextStyle>,
    },
    Actions(Vec<RunErrorButton>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunErrorTextStyle {
    Muted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunErrorButton {
    Button {
        id: String,
        label: String,
        style: RunErrorButtonStyle,
    },
    LinkButton(LinkButton),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunErrorButtonStyle {
    Primary,
}

pub fn run_error_card(input: &RunErrorCardInput<'_>) -> RunErrorCard {
    let children = std::iter::once(RunErrorCardChild::Text {
        content: input.message.to_owned(),
        style: None,
    })
    .chain(
        credential_line(input).map(|content| RunErrorCardChild::Text {
            content,
            style: Some(RunErrorTextStyle::Muted),
        }),
    )
    .chain(
        run_error_facts(input.model, input.request_id).map(|content| RunErrorCardChild::Text {
            content,
            style: Some(RunErrorTextStyle::Muted),
        }),
    )
    .chain(action_row(input).map(RunErrorCardChild::Actions))
    .collect();
    RunErrorCard {
        title: format!("❌ {}", input.title),
        children,
    }
}

fn credential_line(input: &RunErrorCardInput<'_>) -> Option<String> {
    if !input.recoveries.contains(&RunErrorRecovery::Credentials) {
        return None;
    }
    let model = non_empty(input.model)?;
    let session_model_id = non_empty(input.session_model_id)?;
    let (provider, session_model) = session_model_id.split_once('/')?;
    if provider.is_empty() || (session_model_id != model && session_model != model) {
        return None;
    }
    let credential = input.credential?;
    let label = non_empty(Some(credential.label))?;
    let scope = match credential.owner_id.filter(|owner_id| !owner_id.is_empty()) {
        Some(_) => "Personal credential",
        None => "Shared by the organization",
    };
    Some(format!("Runs on {label} · {scope}"))
}

fn run_error_facts(model: Option<&str>, request_id: Option<&str>) -> Option<String> {
    match (non_empty(model), non_empty(request_id)) {
        (Some(model), Some(request_id)) => {
            Some(format!("Model: {model} · Request id: {request_id}"))
        }
        (Some(model), None) => Some(format!("Model: {model}")),
        (None, Some(request_id)) => Some(format!("Request id: {request_id}")),
        (None, None) => None,
    }
}

fn action_row(input: &RunErrorCardInput<'_>) -> Option<Vec<RunErrorButton>> {
    let mut buttons = Vec::new();
    if input.recoveries.contains(&RunErrorRecovery::Continue) {
        buttons.push(RunErrorButton::Button {
            id: "run_continue".to_owned(),
            label: "Continue".to_owned(),
            style: RunErrorButtonStyle::Primary,
        });
    }
    let links_start = buttons.len();
    buttons.extend(
        input
            .recoveries
            .iter()
            .filter_map(|recovery| link_for_recovery(input, *recovery)),
    );
    if buttons.len() == links_start {
        buttons.extend(session_link(input, "Open session"));
    }
    (!buttons.is_empty()).then_some(buttons)
}

fn link_for_recovery(
    input: &RunErrorCardInput<'_>,
    recovery: RunErrorRecovery,
) -> Option<RunErrorButton> {
    match recovery {
        RunErrorRecovery::Credentials => settings_link(input, false),
        RunErrorRecovery::Model => session_link(input, "Change model"),
        RunErrorRecovery::MemoryModel => settings_link(input, true),
        RunErrorRecovery::Credits | RunErrorRecovery::Continue | RunErrorRecovery::NewSession => {
            None
        }
    }
}

fn settings_link(input: &RunErrorCardInput<'_>, memory: bool) -> Option<RunErrorButton> {
    let factory_project_id = non_empty(input.target?.factory_project_id)?;
    let (url, label) = if memory {
        (
            memory_settings_link(input.factory_ui_origin, factory_project_id)?,
            "Change memory model",
        )
    } else {
        (
            model_settings_link(input.factory_ui_origin, factory_project_id)?,
            "Review credentials",
        )
    };
    Some(RunErrorButton::LinkButton(LinkButton {
        url,
        label: label.to_owned(),
    }))
}

fn session_link(input: &RunErrorCardInput<'_>, label: &str) -> Option<RunErrorButton> {
    non_empty(input.target?.session_url).map(|url| {
        RunErrorButton::LinkButton(LinkButton {
            url: url.to_owned(),
            label: label.to_owned(),
        })
    })
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}
