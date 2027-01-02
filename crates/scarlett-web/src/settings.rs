use crate::api::encode;
use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, closure::Closure};

use crate::{
    api::{self, ApiError},
    routes::Route,
    shell::ErrorNotice,
};

mod connections;
mod environment_build_history;
mod factory_details;
mod memory;
mod repository_inventory;
mod profile_sessions;
mod sandbox_envs;
mod skills;
pub(super) mod verification;
use environment_build_history::EnvironmentBuildHistory;
use factory_details::FactoryDetails;
use repository_inventory::{EnvironmentRepository, RepositoryInventory, SourceControlRepositories};
use sandbox_envs::SandboxEnvsBlock;

const AUTH_ME: &str = "/auth/me";
const THEME_KEY: &str = "scarlett.theme";
const OLDER_THEME_KEY: &str = "scarlettcode.theme";
const SYSTEM_DARK_QUERY: &str = "(prefers-color-scheme: dark)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Account,
    Preferences,
    Repositories,
    Environments,
    Mcps,
    Variables,
    Secrets,
    Models,
    Memory,
    Connections,
    Skills,
    NewSkill,
    FactoryDetails,
    Verification,
}

const SECTIONS: [Section; 13] = [
    Section::Account,
    Section::Preferences,
    Section::Repositories,
    Section::Environments,
    Section::Mcps,
    Section::Variables,
    Section::Secrets,
    Section::Models,
    Section::Memory,
    Section::Connections,
    Section::Skills,
    Section::FactoryDetails,
    Section::Verification,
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
            Self::Environments => "environments",
            Self::Mcps => "mcps",
            Self::Variables => "variables",
            Self::Secrets => "secrets",
            Self::Models => "models",
            Self::Memory => "memory",
            Self::Connections => "connections",
            Self::Skills => "skills",
            Self::NewSkill => "new-skill",
            Self::FactoryDetails => "factory-details",
            Self::Verification => "verification",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Preferences => "Preferences",
            Self::Repositories => "Repositories",
            Self::Environments => "Environments",
            Self::Mcps => "MCP servers",
            Self::Variables => "Variables",
            Self::Secrets => "Secrets",
            Self::Models => "Models",
            Self::Memory => "Memory",
            Self::Connections => "Connections",
            Self::Skills => "Skills",
            Self::NewSkill => "New skill",
            Self::FactoryDetails => "Factory details",
            Self::Verification => "Verification",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Theme {
    System,
    Light,
    Dark,
}

pub(crate) const THEMES: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

impl Theme {
    fn parse(value: &str) -> Option<Self> {
        THEMES.into_iter().find(|theme| theme.value() == value)
    }

    pub(crate) fn value(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) fn label(self) -> &'static str {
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

pub(crate) fn stored_theme() -> Theme {
    let Some(storage) = web_sys::window().and_then(|window| window.local_storage().ok().flatten())
    else {
        return Theme::System;
    };
    if let Some(theme) = storage
        .get_item(THEME_KEY)
        .ok()
        .flatten()
        .and_then(|value| Theme::parse(&value))
    {
        return theme;
    }

    let Some(theme) = storage
        .get_item(OLDER_THEME_KEY)
        .ok()
        .flatten()
        .and_then(|value| Theme::parse(&value))
    else {
        return Theme::System;
    };
    match storage.set_item(THEME_KEY, theme.value()) {
        Ok(()) => {
            if let Err(error) = storage.remove_item(OLDER_THEME_KEY) {
                tracing::warn!("could not remove legacy theme preference: {error:?}");
            }
        }
        Err(error) => tracing::warn!("could not migrate theme preference: {error:?}"),
    }
    theme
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

thread_local! {
    static SYSTEM_THEME_LISTENER: std::cell::RefCell<Option<SystemThemeListener>> =
        const { std::cell::RefCell::new(None) };
}

struct SystemThemeListener {
    query: web_sys::MediaQueryList,
    callback: Closure<dyn Fn()>,
}

impl Drop for SystemThemeListener {
    fn drop(&mut self) {
        if let Err(error) = self
            .query
            .remove_event_listener_with_callback("change", self.callback.as_ref().unchecked_ref())
        {
            tracing::warn!("could not stop following the system theme: {error:?}");
        }
    }
}

pub(super) fn apply_stored_theme() {
    apply_resolved(stored_theme().resolve());
    follow_system_theme();
}

pub(crate) fn choose_theme(theme: Theme) {
    store_theme(theme);
    apply_resolved(theme.resolve());
}

fn follow_system_theme() {
    SYSTEM_THEME_LISTENER.with(|listener| {
        if listener.borrow().is_some() {
            return;
        }
        let Some(query) = web_sys::window()
            .and_then(|window| window.match_media(SYSTEM_DARK_QUERY).ok().flatten())
        else {
            return;
        };
        let changed = Closure::<dyn Fn()>::new(|| apply_resolved(stored_theme().resolve()));
        match query.add_event_listener_with_callback("change", changed.as_ref().unchecked_ref()) {
            Ok(()) => {
                *listener.borrow_mut() = Some(SystemThemeListener {
                    query,
                    callback: changed,
                });
            }
            Err(error) => tracing::warn!("could not follow the system theme: {error:?}"),
        }
    });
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
pub(super) struct Session {
    #[serde(default)]
    authenticated: bool,
    provider: Option<String>,
    pub(super) user: Option<User>,
    #[serde(default)]
    pub(super) builder_access: BuilderAccess,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct BuilderAccess {
    pub(super) can_write_agents: bool,
    pub(super) can_write_skills: bool,
    pub(super) can_use_favorites: bool,
    pub(super) can_read_infrastructure: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct User {
    name: Option<String>,
    email: Option<String>,
    pub(super) user_id: Option<String>,
    organization_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum AccountState {
    AuthDisabled(Session),
    SignedOut,
    SignedIn(Session),
}

pub(super) async fn draft_resource_id() -> Result<Option<String>, String> {
    let account = load_account().await.map_err(|error| error.to_string())?;
    draft_resource_for_account(account)
}

fn draft_resource_for_account(account: AccountState) -> Result<Option<String>, String> {
    match account {
        AccountState::AuthDisabled(session) => session
            .user
            .and_then(|user| user.user_id)
            .filter(|id| !id.is_empty())
            .map(Some)
            .ok_or_else(|| "The local account is missing its user ID.".to_owned()),
        AccountState::SignedOut => Err("Sign in before starting a session.".to_owned()),
        AccountState::SignedIn(session) => session
            .user
            .and_then(|user| user.user_id)
            .filter(|id| !id.is_empty())
            .map(Some)
            .ok_or_else(|| "The signed-in account is missing its user ID.".to_owned()),
    }
}

#[cfg(test)]
mod draft_resource_tests {
    use super::*;

    #[test]
    fn draft_resource_follows_account_state() -> serde_json::Result<()> {
        assert_eq!(
            draft_resource_for_account(AccountState::AuthDisabled(
                serde_json::from_value(serde_json::json!({
                    "authenticated": true,
                    "user": {"userId":"local"}
                }))?
            )),
            Ok(Some("local".to_owned()))
        );
        assert_eq!(
            draft_resource_for_account(AccountState::SignedOut),
            Err("Sign in before starting a session.".to_owned())
        );
        let account = |user: serde_json::Value| {
            serde_json::from_value::<Session>(serde_json::json!({"authenticated":true,"user":user}))
                .map(AccountState::SignedIn)
        };
        assert_eq!(
            draft_resource_for_account(account(serde_json::json!({"userId":"signed-in-user"}))?),
            Ok(Some("signed-in-user".to_owned()))
        );
        assert_eq!(
            draft_resource_for_account(account(serde_json::json!({"userId":""}))?),
            Err("The signed-in account is missing its user ID.".to_owned())
        );
        Ok(())
    }
}

pub(super) async fn load_account() -> Result<AccountState, ApiError> {
    match api::get::<Session>(AUTH_ME).await {
        Ok(session) if session.authenticated => Ok(AccountState::SignedIn(session)),
        Ok(_) => Ok(AccountState::SignedOut),
        Err(ApiError::Http { status: 404, .. }) => {
            let session: Session = api::get("/auth/local-capabilities")
                .await
                .map_err(|error| error)?;
            if !session.authenticated || session.provider.as_deref() != Some("local") {
                return Err(ApiError::Http {
                    status: 403,
                    message: Some("Local builder capabilities were not granted.".into()),
                });
            }
            Ok(AccountState::AuthDisabled(session))
        }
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
enum EnvironmentPatch {
    SandboxWorkingDirectory(String),
    WorkspaceSetupCommand(String),
    Repositories([RepositoryMembership; 1]),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryMembership {
    project_repository_id: String,
    in_environment: bool,
}

fn environment_path(project_id: &str) -> String {
    format!("/web/factory/projects/{}/environment", encode(project_id))
}

fn environment_whitespace(character: char) -> bool {
    (character.is_whitespace() && character != '\u{0085}') || character == '\u{feff}'
}

fn normalized(value: &str) -> &str {
    value.trim_matches(environment_whitespace)
}

fn working_directory_error(value: &str) -> Option<&'static str> {
    let path = normalized(value);
    if path.encode_utf16().count() > 1_000 {
        Some("Working directories can be at most 1000 characters.")
    } else if !path.is_empty() && !path.starts_with('/') {
        Some("Use an absolute path, such as /workspace.")
    } else {
        None
    }
}

fn command_error(value: &str) -> Option<&'static str> {
    (normalized(value).encode_utf16().count() > 2_000)
        .then_some("Workspace setup commands can be at most 2000 characters.")
}

async fn load_environment(project_id: &str) -> Result<Environment, ApiError> {
    Ok(
        api::get::<EnvironmentResponse>(&environment_path(project_id))
            .await?
            .environment,
    )
}

async fn save_environment(project_id: &str, patch: &EnvironmentPatch) -> Result<(), ApiError> {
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
                Some(Section::Environments) => rsx! {
                    crate::screens::configuration::EnvironmentsScreen {
                        key: "{project_id}/environments",
                        project_id: project_id.clone(),
                        client: crate::screens::configuration::Client::http(project_id.clone()),
                    }
                },
                Some(Section::Mcps) => rsx! {
                    crate::screens::configuration::McpsScreen {
                        key: "{project_id}/mcps",
                        project_id: project_id.clone(),
                        client: crate::screens::configuration::Client::http(project_id.clone()),
                    }
                },
                Some(Section::Variables) => rsx! {
                    crate::screens::configuration::VariablesScreen {
                        key: "{project_id}/variables",
                        project_id: project_id.clone(),
                        client: crate::screens::configuration::Client::http(project_id.clone()),
                    }
                },
                Some(Section::Secrets) => rsx! {
                    crate::screens::configuration::SecretsScreen {
                        key: "{project_id}/secrets",
                        project_id: project_id.clone(),
                        client: crate::screens::configuration::Client::http(project_id.clone()),
                    }
                },
                Some(Section::Models) => rsx! { crate::models::ModelSettings { project_id: project_id.clone() } },
                Some(Section::Memory) => rsx! { memory::MemorySettings { project_id: project_id.clone() } },
                Some(Section::Connections) => rsx! { connections::Connections {} },
                Some(Section::Skills) => rsx! { skills::Skills { project_id: project_id.clone(), name: None, create: false } },
                Some(Section::NewSkill) => rsx! { skills::Skills { project_id: project_id.clone(), name: None, create: true } },
                Some(Section::FactoryDetails) => rsx! { FactoryDetails { project_id: project_id.clone() } },
                Some(Section::Verification) => rsx! { verification::Verification { project_id: project_id.clone() } },
                None => rsx! {
                    h1 { "Settings section not found" }
                    p { "No settings section named “{section}”." }
                },
            }
        }
    }
}

#[component]
pub(super) fn SkillSettingsPage(project_id: String, name: String) -> Element {
    rsx! {
        SettingsShell { project_id: project_id.clone(), current: Some(Section::Skills),
            skills::Skills { project_id, name: Some(name), create: false }
        }
    }
}

#[component]
fn SettingsShell(project_id: String, current: Option<Section>, children: Element) -> Element {
    let selected = match current {
        Some(Section::NewSkill) => Some(Section::Skills),
        other => other,
    };
    let navigator = use_navigator();
    let factory = project_id.clone();
    rsx! {
        div { class: "settings",
            nav { class: "settings-nav", aria_label: "Settings sections",
                Link { to: Route::Home {}, class: "brand",
                    img { src: asset!("/assets/favicon.svg"), alt: "", width: "28", height: "28" }
                    "Scarlett"
                }
                Link {
                    to: Route::FactoryHome { project_id: project_id.clone() },
                    class: "settings-return",
                    "Back to factory"
                }
                select {
                    aria_label: "Settings section",
                    onchange: move |event| {
                        navigator.push(Route::Settings { project_id: factory.clone(), section: event.value() });
                    },
                    if selected.is_none() { option { value: "", disabled: true, "Choose section" } }
                    for entry in SECTIONS {
                        option { key: "{entry.key()}", value: entry.key(), selected: selected == Some(entry), "{entry.label()}" }
                    }
                }
                for entry in SECTIONS {
                    Link {
                        key: "{entry.key()}",
                        to: Route::Settings { project_id: project_id.clone(), section: entry.key().into() },
                        aria_current: if Some(entry) == selected { "page" } else { "false" },
                        "{entry.label()}"
                    }
                }
            }
            main { class: "settings-body", {children} }
        }
    }
}

#[component]
pub(super) fn ProfilePage(project_id: String, sessions: bool) -> Element {
    rsx! {
        SettingsShell { project_id: project_id.clone(), current: None,
            nav { aria_label: "Profile sections",
                Link { to: Route::Profile { project_id: project_id.clone() }, "Overview" }
                Link { to: Route::ProfileSessions { project_id }, "Sessions" }
            }
            if sessions { profile_sessions::Sessions {} } else { AccountSettings {} }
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
        Some(Ok(AccountState::AuthDisabled(_))) => rsx! {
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
            p { class: "muted", "Your signed-in identity for this Scarlett deployment." }
            dl { class: "facts",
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
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-preferences",
            h1 { id: "settings-preferences", "Preferences" }
            p { id: "settings-theme-storage", class: "muted", "Saved in this browser when local storage is available." }
            label { r#for: "settings-theme", "Theme" }
            p { id: "settings-theme-help", class: "muted", "Color scheme for the interface. System uses your device’s current color preference." }
            select {
                id: "settings-theme",
                aria_describedby: "settings-theme-storage settings-theme-help",
                onchange: move |event| {
                    if let Some(choice) = Theme::parse(&event.value()) {
                        choose_theme(choice);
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
    let mut environment = use_resource(use_reactive!(|project_id| async move {
        load_environment(&project_id).await
    }));
    let refresh = move |()| environment.restart();
    match &*environment.read() {
        Some(Ok(loaded)) => rsx! {
            SourceControlRepositories { project_id: project_id.clone(), on_saved: refresh }
            EnvironmentForm {
                project_id: project_id.clone(),
                environment: loaded.clone(),
                on_saved: refresh,
            }
            SandboxEnvsBlock { project_id: project_id.clone() }
            RepositoryInventory {
                project_id: project_id.clone(),
                repositories: loaded.repositories.clone(),
                on_saved: refresh,
            }
            EnvironmentBuildHistory { project_id: project_id.clone() }
        },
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
        .as_deref()
        .unwrap_or_default();
    let saved_command = environment
        .workspace_setup_command
        .as_deref()
        .unwrap_or_default();
    let mut workdir = use_signal(|| saved_workdir.to_owned());
    let mut command = use_signal(|| saved_command.to_owned());
    let pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut confirm_clear = use_signal(|| false);
    let workdir_error = working_directory_error(&workdir.read());
    let command_error = command_error(&command.read());
    let clearing = normalized(&command.read()).is_empty() && !saved_command.is_empty();
    let save = use_callback(move |patch: EnvironmentPatch| {
        if !*pending.peek() {
            confirm_clear.set(false);
            spawn(commit(
                project_id.clone(),
                patch,
                pending,
                failure,
                on_saved,
            ));
        }
    });

    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-repositories",
            h1 { id: "settings-repositories", "Repositories" }
            p { class: "muted", "Sandbox environment for this factory." }
            dl {
                dt { "Sandbox provider" }
                dd { "{environment.sandbox.provider}" }
            }
            label { r#for: "settings-workdir", "Working directory" }
            p { class: "muted", "Use an absolute path. Leave empty to use the default." }
            input {
                id: "settings-workdir",
                value: "{workdir}",
                disabled: pending(),
                "aria-invalid": if workdir_error.is_some() { "true" } else { "false" },
                oninput: move |event| {
                    workdir.set(event.value());
                    failure.set(None);
                },
            }
            if let Some(message) = workdir_error {
                p { class: "error", role: "alert", "{message}" }
            }
            button {
                r#type: "button",
                disabled: pending() || workdir_error.is_some() || normalized(&workdir.read()) == saved_workdir,
                onclick: move |_| save.call(EnvironmentPatch::SandboxWorkingDirectory(normalized(&workdir.peek()).to_owned())),
                "Save working directory"
            }
            label { r#for: "settings-setup-command", "Workspace setup command" }
            p { class: "muted", "Commands can be at most 2000 characters." }
            input {
                id: "settings-setup-command",
                value: "{command}",
                disabled: pending(),
                "aria-invalid": if command_error.is_some() { "true" } else { "false" },
                oninput: move |event| {
                    command.set(event.value());
                    confirm_clear.set(false);
                    failure.set(None);
                },
            }
            if let Some(message) = command_error {
                p { class: "error", role: "alert", "{message}" }
            }
            button {
                r#type: "button",
                disabled: pending() || command_error.is_some() || normalized(&command.read()) == saved_command,
                onclick: move |_| {
                    if clearing && !confirm_clear() {
                        confirm_clear.set(true);
                    } else {
                        save.call(EnvironmentPatch::WorkspaceSetupCommand(normalized(&command.peek()).to_owned()));
                    }
                },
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
    patch: EnvironmentPatch,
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

#[cfg(test)]
mod tests {
    use super::{command_error, normalized, working_directory_error};

    #[test]
    fn repository_settings_normalize_and_validate_before_saving() {
        assert_eq!(normalized("\u{feff} /workspace \u{feff}"), "/workspace");
        assert_eq!(normalized("\u{0085}"), "\u{0085}");
        assert_eq!(working_directory_error(""), None);
        assert_eq!(working_directory_error("/workspace"), None);
        assert_eq!(
            working_directory_error("workspace"),
            Some("Use an absolute path, such as /workspace.")
        );
        assert_eq!(working_directory_error(&"/".repeat(1_000)), None);
        assert_eq!(
            working_directory_error(&"/".repeat(1_001)),
            Some("Working directories can be at most 1000 characters.")
        );
        assert_eq!(command_error(&"x".repeat(2_000)), None);
        assert_eq!(
            command_error(&"x".repeat(2_001)),
            Some("Workspace setup commands can be at most 2000 characters.")
        );
    }
}
