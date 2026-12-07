use dioxus::prelude::*;
use gloo_net::http::Request;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use crate::{
    ErrorNotice, Route,
    api::{self, ApiError},
};

mod connections;
mod environment_build_history;
mod factory_details;
mod repository_inventory;
mod sandbox_envs;
mod skills;
use environment_build_history::EnvironmentBuildHistory;
use factory_details::FactoryDetails;
use repository_inventory::{EnvironmentRepository, RepositoryInventory};
use sandbox_envs::SandboxEnvsBlock;

const AUTH_ME: &str = "/auth/me";
const THEME_KEY: &str = "mastracode.theme";
const SYSTEM_DARK_QUERY: &str = "(prefers-color-scheme: dark)";
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Account,
    Preferences,
    Repositories,
    Models,
    Connections,
    Skills,
    NewSkill,
    FactoryDetails,
}

const SECTIONS: [Section; 7] = [
    Section::Account,
    Section::Preferences,
    Section::Repositories,
    Section::Models,
    Section::Connections,
    Section::Skills,
    Section::FactoryDetails,
];

impl Section {
    fn parse(value: &str) -> Option<Self> {
        SECTIONS
            .into_iter()
            .chain([Self::NewSkill])
            .find(|section| section.key() == value)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Preferences => "preferences",
            Self::Repositories => "repositories",
            Self::Models => "models",
            Self::Connections => "connections",
            Self::Skills => "skills",
            Self::NewSkill => "new-skill",
            Self::FactoryDetails => "factory-details",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Preferences => "Preferences",
            Self::Repositories => "Repositories",
            Self::Models => "Models",
            Self::Connections => "Connections",
            Self::Skills => "Skills",
            Self::NewSkill => "New skill",
            Self::FactoryDetails => "Factory details",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Theme {
    System,
    Light,
    Dark,
}

const THEMES: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

impl Theme {
    fn parse(value: &str) -> Option<Self> {
        THEMES.into_iter().find(|theme| theme.value() == value)
    }

    fn value(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    fn resolve(self) -> Self {
        match self {
            Self::System if system_prefers_dark() => Self::Dark,
            Self::System => Self::Light,
            explicit => explicit,
        }
    }
}

fn stored_theme() -> Theme {
    web_sys::window()
        .and_then(|window| window.local_storage().ok().flatten())
        .and_then(|storage| storage.get_item(THEME_KEY).ok().flatten())
        .and_then(|value| Theme::parse(&value))
        .unwrap_or(Theme::System)
}

fn store_theme(theme: Theme) {
    let Some(storage) = web_sys::window().and_then(|window| window.local_storage().ok().flatten())
    else {
        return;
    };
    if let Err(error) = storage.set_item(THEME_KEY, theme.value()) {
        tracing::warn!("could not persist theme: {error:?}");
    }
}

fn system_prefers_dark() -> bool {
    web_sys::window()
        .and_then(|window| window.match_media(SYSTEM_DARK_QUERY).ok().flatten())
        .is_some_and(|query| query.matches())
}

/// Applies the stored theme to the document root. Call once at app start so the
/// chosen scheme holds on every page, not only inside Preferences.
pub(super) fn apply_stored_theme() {
    apply_resolved(stored_theme().resolve());
}

fn apply_resolved(theme: Theme) {
    let Some(root) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.document_element())
    else {
        return;
    };
    let classes = root.class_list();
    if let Err(error) = classes.remove_2("light", "dark") {
        tracing::warn!("could not clear theme class: {error:?}");
    }
    if let Err(error) = classes.add_1(theme.value_class()) {
        tracing::warn!("could not apply theme class: {error:?}");
    }
}

impl Theme {
    fn value_class(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            _ => "light",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Session {
    #[serde(default)]
    authenticated: bool,
    provider: Option<String>,
    user: Option<User>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct User {
    name: Option<String>,
    email: Option<String>,
    user_id: Option<String>,
    organization_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum AccountState {
    AuthDisabled,
    SignedOut,
    SignedIn(Session),
}

async fn load_account() -> Result<AccountState, ApiError> {
    match api::get::<Session>(AUTH_ME).await {
        Ok(session) if session.authenticated => Ok(AccountState::SignedIn(session)),
        Ok(_) => Ok(AccountState::SignedOut),
        Err(ApiError::Http { status: 404, .. }) => Ok(AccountState::AuthDisabled),
        Err(ApiError::Http {
            status: 401 | 403, ..
        }) => Ok(AccountState::SignedOut),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Environment {
    sandbox_working_directory: Option<String>,
    workspace_setup_command: Option<String>,
    sandbox: Sandbox,
    repositories: Vec<EnvironmentRepository>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Sandbox {
    provider: String,
}

#[derive(Deserialize)]
struct EnvironmentResponse {
    environment: Environment,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvironmentPatch<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    sandbox_working_directory: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_setup_command: Option<&'a str>,
}

fn environment_path(project_id: &str) -> String {
    format!(
        "/web/factory/projects/{}/environment",
        utf8_percent_encode(project_id, URI_COMPONENT)
    )
}

async fn load_environment(project_id: &str) -> Result<Environment, ApiError> {
    Ok(
        api::get::<EnvironmentResponse>(&environment_path(project_id))
            .await?
            .environment,
    )
}

async fn save_environment(project_id: &str, patch: &EnvironmentPatch<'_>) -> Result<(), ApiError> {
    let response = Request::patch(&environment_path(project_id))
        .header("accept", "application/json")
        .json(patch)?
        .send()
        .await?;
    if response.ok() {
        return Ok(());
    }
    Err(ApiError::Http {
        status: response.status(),
        message: None,
    })
}

#[component]
pub(super) fn SettingsPage(project_id: String, section: String) -> Element {
    let current = Section::parse(&section);
    rsx! {
        SettingsShell { project_id: project_id.clone(), current,
            match current {
                Some(Section::Account) => rsx! { AccountSettings {} },
                Some(Section::Preferences) => rsx! { PreferenceSettings {} },
                Some(Section::Repositories) => rsx! { RepositorySettings { key: "{project_id}", project_id: project_id.clone() } },
                Some(Section::Models) => rsx! { crate::models::ModelSettings { project_id: project_id.clone() } },
                Some(Section::Connections) => rsx! { connections::Connections {} },
                Some(Section::Skills) => rsx! { skills::Skills { project_id: project_id.clone(), name: None, create: false } },
                Some(Section::NewSkill) => rsx! { skills::Skills { project_id: project_id.clone(), name: None, create: true } },
                Some(Section::FactoryDetails) => rsx! { FactoryDetails { project_id: project_id.clone() } },
                None => rsx! {
                    h1 { "Settings section not found" }
                    p { "No settings section named “{section}”." }
                },
            }
        }
    }
}

/// One skill's page, reached from the Skills section.
#[component]
pub(super) fn SkillSettingsPage(project_id: String, name: String) -> Element {
    rsx! {
        SettingsShell { project_id: project_id.clone(), current: Some(Section::Skills),
            skills::Skills { project_id, name: Some(name), create: false }
        }
    }
}

/// The Slack connection page, reached from the Connections section.
#[component]
pub(super) fn SlackSettingsPage(project_id: String) -> Element {
    rsx! {
        SettingsShell { project_id, current: Some(Section::Connections),
            connections::SlackConnection {}
        }
    }
}

#[component]
fn SettingsShell(project_id: String, current: Option<Section>, children: Element) -> Element {
    rsx! {
        div { class: "settings",
            nav { class: "settings-nav", aria_label: "Settings sections",
                Link {
                    to: Route::FactoryHome { project_id: project_id.clone() },
                    class: "settings-return",
                    "Back to factory"
                }
                for entry in SECTIONS {
                    Link {
                        key: "{entry.key()}",
                        to: Route::Settings { project_id: project_id.clone(), section: entry.key().into() },
                        class: if Some(entry) == current || (entry == Section::Skills && current == Some(Section::NewSkill)) { "active" } else { "" },
                        "{entry.label()}"
                    }
                }
            }
            main { class: "settings-body", {children} }
        }
    }
}

#[component]
fn AccountSettings() -> Element {
    let account = use_resource(load_account);
    match &*account.read() {
        Some(Ok(AccountState::SignedIn(session))) => {
            rsx! { ProfileView { session: session.clone() } }
        }
        Some(Ok(AccountState::SignedOut)) => rsx! {
            p { role: "status", "Sign in to view your account details." }
        },
        Some(Ok(AccountState::AuthDisabled)) => rsx! {
            p { role: "status", "Authentication is not enabled for this deployment." }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading your account…" } },
    }
}

#[component]
fn ProfileView(session: Session) -> Element {
    let user = session.user.unwrap_or(User {
        name: None,
        email: None,
        user_id: None,
        organization_id: None,
    });
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-profile",
            h1 { id: "settings-profile", "Profile" }
            p { class: "muted", "Your signed-in identity for this MastraCode deployment." }
            dl {
                dt { "Name" }
                dd { "{user.name.as_deref().unwrap_or(\"Not provided\")}" }
                dt { "Email" }
                dd { "{user.email.as_deref().unwrap_or(\"Not provided\")}" }
                dt { "Authentication" }
                dd { "{session.provider.as_deref().unwrap_or(\"Unknown\")}" }
                if let Some(account_id) = user.user_id {
                    dt { "Account ID" }
                    dd { "{account_id}" }
                }
                if let Some(organization_id) = user.organization_id {
                    dt { "Organization ID" }
                    dd { "{organization_id}" }
                }
            }
        }
    }
}

#[component]
fn PreferenceSettings() -> Element {
    let mut theme = use_signal(stored_theme);
    use_effect(move || apply_resolved(theme().resolve()));
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-preferences",
            h1 { id: "settings-preferences", "Preferences" }
            p { class: "muted", "Stored in this browser." }
            label { r#for: "settings-theme", "Theme" }
            p { class: "muted", "Color scheme for the interface." }
            select {
                id: "settings-theme",
                onchange: move |event| {
                    if let Some(choice) = Theme::parse(&event.value()) {
                        store_theme(choice);
                        theme.set(choice);
                    }
                },
                for option in THEMES {
                    option {
                        key: "{option.value()}",
                        value: "{option.value()}",
                        selected: theme() == option,
                        "{option.label()}"
                    }
                }
            }
        }
    }
}

#[component]
fn RepositorySettings(project_id: String) -> Element {
    let environment = use_resource(use_reactive!(|project_id| async move {
        load_environment(&project_id).await
    }));
    match &*environment.read() {
        Some(Ok(loaded)) => {
            let fingerprint = format!(
                "{}\u{0}{}",
                loaded
                    .sandbox_working_directory
                    .as_deref()
                    .unwrap_or_default(),
                loaded
                    .workspace_setup_command
                    .as_deref()
                    .unwrap_or_default(),
            );
            rsx! {
                EnvironmentForm {
                    key: "{fingerprint}",
                    project_id: project_id.clone(),
                    environment: loaded.clone(),
                    on_saved: move |()| {
                        let mut environment = environment;
                        environment.restart();
                    },
                }
                SandboxEnvsBlock { project_id: project_id.clone() }
                RepositoryInventory { repositories: loaded.repositories.clone() }
                EnvironmentBuildHistory { project_id: project_id.clone() }
            }
        }
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading repository settings…" } },
    }
}

#[component]
fn EnvironmentForm(
    project_id: String,
    environment: Environment,
    on_saved: EventHandler<()>,
) -> Element {
    let saved_workdir = environment
        .sandbox_working_directory
        .clone()
        .unwrap_or_default();
    let saved_command = environment
        .workspace_setup_command
        .clone()
        .unwrap_or_default();
    let saved_command_check = saved_command.clone();
    let mut workdir = use_signal(|| saved_workdir.clone());
    let mut command = use_signal(|| saved_command.clone());
    let pending = use_signal(|| false);
    let failure = use_signal(|| None::<String>);
    let mut confirm_clear = use_signal(|| false);

    let save_workdir = {
        let project_id = project_id.clone();
        move |_| {
            let project_id = project_id.clone();
            let value = workdir();
            spawn(async move {
                commit(
                    project_id,
                    EnvironmentPatch {
                        sandbox_working_directory: Some(&value),
                        workspace_setup_command: None,
                    },
                    pending,
                    failure,
                    on_saved,
                )
                .await;
            });
        }
    };

    let save_command = {
        let project_id = project_id.clone();
        move |_| {
            let value = command();
            if value.trim().is_empty() && !saved_command_check.is_empty() && !confirm_clear() {
                confirm_clear.set(true);
                return;
            }
            let project_id = project_id.clone();
            spawn(async move {
                confirm_clear.set(false);
                commit(
                    project_id,
                    EnvironmentPatch {
                        sandbox_working_directory: None,
                        workspace_setup_command: Some(&value),
                    },
                    pending,
                    failure,
                    on_saved,
                )
                .await;
            });
        }
    };

    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-repositories",
            h1 { id: "settings-repositories", "Repositories" }
            p { class: "muted", "Sandbox environment for this factory." }
            dl {
                dt { "Sandbox provider" }
                dd { "{environment.sandbox.provider}" }
            }
            label { r#for: "settings-workdir", "Working directory" }
            input {
                id: "settings-workdir",
                value: "{workdir}",
                disabled: pending(),
                oninput: move |event| workdir.set(event.value()),
            }
            button {
                r#type: "button",
                disabled: pending() || workdir() == saved_workdir,
                onclick: save_workdir,
                "Save working directory"
            }
            label { r#for: "settings-setup-command", "Workspace setup command" }
            input {
                id: "settings-setup-command",
                value: "{command}",
                disabled: pending(),
                oninput: move |event| {
                    command.set(event.value());
                    confirm_clear.set(false);
                },
            }
            button {
                r#type: "button",
                disabled: pending() || command() == saved_command,
                onclick: save_command,
                if confirm_clear() { "Confirm clearing setup command" } else { "Save setup command" }
            }
            if confirm_clear() {
                p { role: "alert", "Clear the workspace setup command for this factory?" }
                button {
                    r#type: "button",
                    onclick: move |_| confirm_clear.set(false),
                    "Cancel"
                }
            }
            if let Some(message) = failure() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
    }
}

async fn commit(
    project_id: String,
    patch: EnvironmentPatch<'_>,
    mut pending: Signal<bool>,
    mut failure: Signal<Option<String>>,
    on_saved: EventHandler<()>,
) {
    pending.set(true);
    failure.set(None);
    match save_environment(&project_id, &patch).await {
        Ok(()) => on_saved.call(()),
        Err(error) => failure.set(Some(error.to_string())),
    }
    pending.set(false);
}
