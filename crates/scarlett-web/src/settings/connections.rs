use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::api;

#[derive(Clone, Debug, PartialEq)]
struct Card {
    name: &'static str,
    description: String,
    connected: Vec<String>,
    guidance: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct GithubStatus {
    enabled: bool,
    connected: bool,
    installations: Vec<Installation>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Installation {
    account: Option<InstallationAccount>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct InstallationAccount {
    login: Option<String>,
}

fn installation_name(installation: &Installation) -> Option<String> {
    installation.account.as_ref()?.login.as_ref().cloned()
}

fn github_card(status: &GithubStatus) -> Card {
    let connected = status.connected;
    let description = if connected {
        "GitHub App installations are linked to this factory."
    } else if status.enabled {
        "GitHub credentials are configured for this server."
    } else {
        "GitHub credentials are not configured for this server."
    };
    Card {
        name: "GitHub",
        description: description.into(),
        connected: status
            .installations
            .iter()
            .filter_map(installation_name)
            .collect(),
        guidance: "Set GITHUB_ACCESS_TOKEN or run gh auth login for the service account, then restart the service. GitHub App installation is unavailable here.".into(),
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct GitlabStatus {
    enabled: bool,
    configured: bool,
    accounts: Vec<String>,
}

fn gitlab_card(status: &GitlabStatus) -> Card {
    let configured = status.enabled && status.configured;
    let description = if configured {
        "GitLab is configured for this server."
    } else {
        "GitLab is not configured for this server."
    };
    Card {
        name: "GitLab",
        description: description.into(),
        connected: if configured {
            status.accounts.clone()
        } else {
            Vec::new()
        },
        guidance: if configured {
            "GitLab access uses the native service environment. Update GITLAB_ACCESS_TOKEN or GITLAB_BASE_URL there and restart to change it."
        } else {
            "Set GITLAB_ACCESS_TOKEN in the native service environment. Set GITLAB_ACCESS_TOKEN_TYPE=group for a group token and GITLAB_BASE_URL for a self-managed instance, then restart. This page cannot start GitLab OAuth."
        }
        .into(),
    }
}

fn gitlab_unavailable_card() -> Card {
    Card {
        name: "GitLab",
        description: "Couldn't verify GitLab status.".into(),
        connected: Vec::new(),
        guidance: "Check the native service environment. GitLab uses GITLAB_ACCESS_TOKEN, optional GITLAB_ACCESS_TOKEN_TYPE=group, and optional GITLAB_BASE_URL. Restart the service after changes.".into(),
    }
}

#[component]
fn CardView(card: Card) -> Element {
    rsx! {
        section { class: "settings-group", aria_label: "{card.name}", "data-connection": "{card.name}",
            h2 { "{card.name}" }
            p { class: "muted", "{card.description}" }
            p { class: "muted", "data-connection-guidance": "true", "{card.guidance}" }
            if !card.connected.is_empty() {
                ul {
                    for account in card.connected.iter() {
                        li { key: "{account}", "{account}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Status(name: &'static str, card: Option<Result<Card, String>>) -> Element {
    match card {
        Some(Ok(card)) => rsx! { CardView { card } },
        Some(Err(_)) => rsx! {
            section { class: "settings-group", aria_label: "{name}", "data-connection": "{name}",
                h2 { "{name}" }
                p { class: "muted", role: "alert", "Couldn't load {name} status." }
            }
        },
        None => rsx! { p { role: "status", "Loading {name}…" } },
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct GithubPatStatus {
    configured: bool,
    reviewer_configured: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PatKind {
    Default,
    Reviewer,
}

impl PatKind {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Reviewer => "reviewer",
        }
    }

    fn configured(self, status: &GithubPatStatus) -> bool {
        match self {
            Self::Default => status.configured,
            Self::Reviewer => status.reviewer_configured,
        }
    }
}

fn pat_kind(value: &str) -> PatKind {
    if value == "reviewer" {
        PatKind::Reviewer
    } else {
        PatKind::Default
    }
}

fn token_error(token: &str) -> Option<&'static str> {
    let value = super::normalized(token);
    if value.encode_utf16().count() > 500 {
        Some("GitHub tokens can be at most 500 characters.")
    } else if value.contains(super::environment_whitespace) {
        Some("Remove spaces and other whitespace inside the token.")
    } else {
        None
    }
}

#[component]
fn GithubPatSettings() -> Element {
    let mut status =
        use_resource(|| async { api::get::<GithubPatStatus>("/web/github/pat").await });
    let mut confirming = use_signal(|| None::<PatKind>);
    let mut busy = use_signal(|| false);
    let mut kind = use_signal(|| PatKind::Default);
    let mut token = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let save = use_callback(move |()| {
        if *busy.peek()
            || confirming.peek().is_some()
            || super::normalized(&token.peek()).is_empty()
            || token_error(&token.peek()).is_some()
        {
            return;
        }
        busy.set(true);
        error.set(None);
        let selected_kind = *kind.peek();
        let submitted_token = std::mem::take(&mut *token.write());
        spawn(async move {
            let body = serde_json::json!({"kind": selected_kind.label(), "token": submitted_token});
            match api::post::<GithubPatStatus>("/web/github/pat", &body).await {
                Ok(_) => status.restart(),
                Err(_) => error.set(Some("Couldn't save the GitHub token. Try again.".into())),
            }
            busy.set(false);
        });
    });
    let remove = use_callback(move |kind: PatKind| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        error.set(None);
        let path = format!("/web/github/pat?kind={}", kind.label());
        spawn(async move {
            match api::delete::<GithubPatStatus>(&path).await {
                Ok(_) => {
                    confirming.set(None);
                    status.restart();
                }
                Err(_) => error.set(Some("Couldn’t remove the GitHub token. Try again.".into())),
            }
            busy.set(false);
        });
    });
    let result = status.read();
    let validation = token_error(&token.read());
    rsx! {
        section { class: "settings-group", aria_label: "GitHub PAT", "data-connection": "GitHub PAT",
            h2 { "GitHub personal access tokens" }
            p { class: "muted", "Token values are never shown here. Saving replaces the selected token. Removal requires confirmation." }
            form { class: "form-stack",
                "data-pat-form": "true",
                onsubmit: move |event| {
                    event.prevent_default();
                    save.call(());
                },
                label { r#for: "github-pat-kind", "Token type" }
                select {
                    id: "github-pat-kind",
                    value: "{kind().label()}",
                    onchange: move |event| kind.set(pat_kind(&event.value())),
                    option { value: "default", "Default token" }
                    option { value: "reviewer", "Reviewer token" }
                }
                label { r#for: "github-pat-token", "GitHub personal access token" }
                input {
                    id: "github-pat-token",
                    name: "token",
                    r#type: "password",
                    autocomplete: "new-password",
                    value: "{token}",
                    disabled: busy(),
                    "aria-invalid": if validation.is_some() { "true" } else { "false" },
                    oninput: move |event| {
                        error.set(None);
                        token.set(event.value());
                    },
                }
                if let Some(message) = validation {
                    p { class: "error", role: "alert", "{message}" }
                }
                button { r#type: "submit", disabled: busy() || confirming().is_some() || validation.is_some() || super::normalized(&token.read()).is_empty(), "data-pat-save": "true", if busy() && confirming().is_none() { "Saving…" } else { "Save token" } }
            }
            match &*result {
                Some(Ok(tokens)) => rsx! {
                    for kind in [PatKind::Default, PatKind::Reviewer] {
                        if kind.configured(tokens) {
                            p { "data-pat-state": "configured", "A {kind.label()} GitHub token is stored." }
                            button {
                                r#type: "button",
                                disabled: busy() || confirming().is_some(),
                                "data-pat-remove": "{kind.label()}",
                                onclick: move |_| confirming.set(Some(kind)),
                                "Remove {kind.label()} token"
                            }
                        } else {
                            p { "data-pat-state": "missing", "No {kind.label()} GitHub token is stored." }
                        }
                    }
                },
                Some(Err(_)) => rsx! { p { class: "error", role: "alert", "Couldn't load GitHub token status." } },
                None => rsx! { p { role: "status", "Loading GitHub token status…" } },
            }
            if let Some(kind) = confirming() {
                div { role: "alertdialog", "aria-label": "Confirm token removal", "data-pat-confirm": "{kind.label()}",
                    p { "Remove the stored {kind.label()} GitHub token?" }
                    crate::ui::Actions {
                        button { class: "danger", r#type: "button", disabled: busy(), onclick: move |_| remove.call(kind), "Confirm removal" }
                        button { r#type: "button", disabled: busy(), onclick: move |_| confirming.set(None), "Cancel" }
                    }
                }
            }
            if let Some(message) = error() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LinearStatus {
    enabled: bool,
    connected: bool,
    workspace: Value,
    reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Accounts {
    accounts: Vec<Account>,
    #[serde(rename = "canConnect")]
    can_connect: bool,
    reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Account {
    platform: String,
    #[serde(rename = "externalTeamName")]
    external_team_name: Option<String>,
    #[serde(rename = "externalUserName")]
    external_user_name: Option<String>,
}

fn workspace_name(workspace: &Value) -> Option<String> {
    match workspace {
        Value::String(name) => Some(name.clone()),
        Value::Object(fields) => ["name", "urlKey", "id"]
            .into_iter()
            .find_map(|key| fields.get(key)?.as_str().map(str::to_owned)),
        _ => None,
    }
}

fn linear_card(status: &LinearStatus) -> Card {
    let connected = status.enabled && status.connected;
    let description = if !status.enabled {
        "Linear is not configured for this server."
    } else if status.reason.as_deref() == Some("unavailable") {
        "Couldn't load Linear status."
    } else if connected {
        "A Linear workspace is connected to this server."
    } else {
        "No Linear workspace is connected."
    };
    Card {
        name: "Linear",
        description: description.into(),
        connected: if connected {
            workspace_name(&status.workspace).into_iter().collect()
        } else {
            Vec::new()
        },
        guidance: "Linear status is read from the native service; this page does not initiate authorization.".into(),
    }
}

fn slack_card(accounts: &Accounts) -> Card {
    let connected: Vec<String> = accounts
        .accounts
        .iter()
        .filter(|account| account.platform == "slack")
        .map(|account| {
            let team = account
                .external_team_name
                .as_deref()
                .filter(|name| !name.is_empty());
            let user = account
                .external_user_name
                .as_deref()
                .filter(|name| !name.is_empty());
            match (team, user) {
                (Some(team), Some(user)) => format!("{team} · {user}"),
                (Some(team), None) => team.to_owned(),
                (None, Some(user)) => user.to_owned(),
                (None, None) => "Slack account".into(),
            }
        })
        .collect();
    let description = if !connected.is_empty() {
        "Slack accounts connected to this factory."
    } else if accounts.reason.as_deref() == Some("not_registered") {
        "Slack is not registered with this service."
    } else if accounts.can_connect {
        "No Slack accounts are connected."
    } else {
        "No Slack accounts are registered with this service."
    };
    Card {
        name: "Slack",
        description: description.into(),
        connected,
        guidance: "Slack account status is read from the native service; this page does not initiate authorization.".into(),
    }
}
fn slack_resource() -> Resource<Result<Card, String>> {
    use_resource(|| async {
        api::get::<Accounts>("/web/channel-accounts")
            .await
            .map(|accounts| slack_card(&accounts))
            .map_err(|error| error.to_string())
    })
}

#[component]
pub(super) fn Connections() -> Element {
    let linear = use_resource(|| async {
        api::get::<LinearStatus>("/web/linear/status")
            .await
            .map(|status| linear_card(&status))
            .map_err(|error| error.to_string())
    });
    let slack = slack_resource();
    let github = use_resource(|| async {
        api::get::<GithubStatus>("/web/github/status")
            .await
            .map(|status| github_card(&status))
            .map_err(|error| error.to_string())
    });
    let gitlab = use_resource(|| async {
        match api::get::<GitlabStatus>("/web/gitlab/status").await {
            Ok(status) => Ok(gitlab_card(&status)),
            Err(api::ApiError::Http { status: 404, .. }) => {
                Ok(gitlab_card(&GitlabStatus::default()))
            }
            Err(_) => Ok(gitlab_unavailable_card()),
        }
    });

    rsx! {
        h1 { "Connections" }
        p { class: "muted", "Accounts this factory syncs work from, plus source-control connections available to this deployment." }
        Status { name: "Linear", card: linear.read().clone() }
        Status { name: "Slack", card: slack.read().clone() }
        Status { name: "GitHub", card: github.read().clone() }
        GithubPatSettings {}
        Status { name: "GitLab", card: gitlab.read().clone() }
    }
}

#[component]
pub(super) fn SlackConnection() -> Element {
    let slack = slack_resource();
    rsx! {
        h1 { "Slack" }
        Status { name: "Slack", card: slack.read().clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse<T: for<'de> Deserialize<'de>>(body: &str) -> T {
        serde_json::from_str(body).expect("status body should parse")
    }

    #[test]
    fn connection_cards_describe_only_supported_local_setup_paths() {
        let gitlab: GitlabStatus = parse(
            r#"{"enabled":true,"configured":true,"mode":"direct","accounts":["gitlab.example"],"reason":"ready","reauthRequired":false}"#,
        );
        let card = gitlab_card(&gitlab);
        assert_eq!(card.connected, ["gitlab.example"]);
        assert!(card.guidance.contains("GITLAB_ACCESS_TOKEN"));
        assert!(!card.guidance.contains("OAuth"));
        let unavailable = gitlab_unavailable_card();
        assert!(unavailable.guidance.contains("GITLAB_ACCESS_TOKEN"));

        let github: GithubStatus = parse(
            r#"{"enabled":false,"connected":false,"installations":[],"reason":"missing_config"}"#,
        );
        let card = github_card(&github);
        assert!(card.guidance.contains("GITHUB_ACCESS_TOKEN"));
        assert!(!card.guidance.contains("Connect GitHub"));
    }

    #[test]
    fn github_pat_status_reads_independent_flags() {
        let tokens: GithubPatStatus =
            parse(r#"{"configured":true,"reviewerConfigured":false,"pat":"synthetic-secret"}"#);
        assert!(PatKind::Default.configured(&tokens));
        assert!(!PatKind::Reviewer.configured(&tokens));
    }

    #[test]
    fn linear_card_names_the_workspace_only_while_enabled_and_connected() {
        let named: LinearStatus = parse(
            r#"{"enabled":true,"connected":true,"workspace":{"id":"w1","urlKey":"acme-co","name":"Acme"}}"#,
        );
        assert_eq!(linear_card(&named).connected, ["Acme"]);
        let url_key_only: LinearStatus = parse(
            r#"{"enabled":true,"connected":true,"workspace":{"id":"w1","urlKey":"acme-co"}}"#,
        );
        assert_eq!(linear_card(&url_key_only).connected, ["acme-co"]);

        let not_configured: LinearStatus = parse(
            r#"{"enabled":false,"connected":false,"workspace":null,"reason":"missing_config"}"#,
        );
        assert!(linear_card(&not_configured).connected.is_empty());
        let stale: LinearStatus =
            parse(r#"{"enabled":false,"connected":true,"workspace":{"name":"Acme"}}"#);
        assert!(linear_card(&stale).connected.is_empty());
    }

    #[test]
    fn slack_card_names_slack_accounts_and_tells_service_states_apart() {
        let accounts: Accounts = parse(
            r#"{"accounts":[
                {"platform":"slack","externalTeamName":"Acme HQ","externalUserName":"ada"},
                {"platform":"slack","externalTeamName":"Acme HQ"},
                {"platform":"slack","externalTeamName":"","externalUserName":"grace"},
                {"platform":"slack"},
                {"platform":"discord","externalTeamName":"Other"}
            ],"canConnect":true}"#,
        );
        assert_eq!(
            slack_card(&accounts).connected,
            ["Acme HQ · ada", "Acme HQ", "grace", "Slack account"]
        );

        let unregistered: Accounts =
            parse(r#"{"accounts":[],"canConnect":false,"reason":"not_registered"}"#);
        let unconnectable: Accounts = parse(r#"{"accounts":[],"canConnect":false}"#);
        let connectable: Accounts = parse(r#"{"accounts":[],"canConnect":true}"#);
        let [first, second, third] = [unregistered, unconnectable, connectable]
            .map(|accounts| slack_card(&accounts).description);
        assert_ne!(first, second);
        assert_ne!(second, third);
        assert_ne!(first, third);
    }
}
