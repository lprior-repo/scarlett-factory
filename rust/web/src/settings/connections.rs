use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::api;

const SLACK_SETUP_URL: &str = "https://factory.mastra.ai/configure/slack#create-your-own-slack-app";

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
struct JiraStatus {
    enabled: bool,
    configured: bool,
    site: Option<String>,
    sites: Vec<String>,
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
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Card {
    name: &'static str,
    description: String,
    connected: Vec<String>,
    guidance: String,
    setup_link: bool,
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
        "Linear is not configured on this server."
    } else if status.reason.as_deref() == Some("unavailable") {
        "Couldn't load Linear status."
    } else if !connected && status.reason.as_deref() == Some("migration_required") {
        "Linear workspaces are moving to Mastra Connect."
    } else if !connected {
        "No Linear workspace is connected."
    } else {
        "Linear issues sync into this factory."
    };
    Card {
        name: "Linear",
        description: description.into(),
        connected: if connected {
            workspace_name(&status.workspace).into_iter().collect()
        } else {
            Vec::new()
        },
        guidance: "Linear workspace authorization is unavailable here.".into(),
        setup_link: false,
    }
}

fn jira_card(status: &JiraStatus) -> Card {
    let configured = status.enabled && status.configured;
    let description = if status.reason.as_deref() == Some("unavailable") {
        "Couldn't load Jira status."
    } else if !configured {
        "Jira is not configured on this server."
    } else {
        "Jira is configured on this server."
    };
    let sites = if status.sites.is_empty() {
        status.site.iter().cloned().collect()
    } else {
        status.sites.clone()
    };
    Card {
        name: "Jira",
        description: description.into(),
        connected: if configured { sites } else { Vec::new() },
        guidance: if configured {
            "Manage Jira connections in Mastra Connect."
        } else {
            "For Jira via Mastra Connect, set MASTRA_PROJECT_ID and MASTRA_PLATFORM_ACCESS_TOKEN in the service environment, then restart it."
        }
        .into(),
        setup_link: false,
    }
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
        setup_link: false,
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
        setup_link: false,
    }
}

fn gitlab_unavailable_card() -> Card {
    Card {
        name: "GitLab",
        description: "Couldn't verify GitLab status.".into(),
        connected: Vec::new(),
        guidance: "Check the native service environment. GitLab uses GITLAB_ACCESS_TOKEN, optional GITLAB_ACCESS_TOKEN_TYPE=group, and optional GITLAB_BASE_URL. Restart the service after changes.".into(),
        setup_link: false,
    }
}

fn slack_card(accounts: &Accounts) -> Card {
    let connected: Vec<String> = accounts
        .accounts
        .iter()
        .filter(|account| account.platform == "slack")
        .map(|account| {
            account
                .display_name
                .as_ref()
                .or(account.name.as_ref())
                .cloned()
                .unwrap_or_else(|| "Slack account".into())
        })
        .collect();
    let description = if accounts.reason.as_deref() == Some("not_registered") {
        "Slack is not set up for this factory."
    } else if !connected.is_empty() {
        "Slack accounts connected to this factory."
    } else if accounts.can_connect {
        "No Slack accounts are connected."
    } else {
        "Slack accounts can't be connected from here."
    };
    Card {
        name: "Slack",
        description: description.into(),
        connected,
        guidance: "Slack account authorization is unavailable here.".into(),
        setup_link: accounts.reason.as_deref() == Some("not_registered"),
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
            if card.setup_link {
                a { href: SLACK_SETUP_URL, target: "_blank", rel: "noopener noreferrer", "Set up Slack" }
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
            form {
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
                    button { r#type: "button", disabled: busy(), onclick: move |_| remove.call(kind), "Confirm removal" }
                    button { r#type: "button", disabled: busy(), onclick: move |_| confirming.set(None), "Cancel" }
                }
            }
            if let Some(message) = error() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
    }
}

#[component]
pub(super) fn Connections() -> Element {
    let linear = use_resource(|| async {
        api::get::<LinearStatus>("/web/linear/status")
            .await
            .map(|status| linear_card(&status))
            .map_err(|error| error.to_string())
    });
    let jira = use_resource(|| async {
        api::get::<JiraStatus>("/web/jira/status")
            .await
            .map(|status| jira_card(&status))
            .map_err(|error| error.to_string())
    });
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
    let slack = slack_resource();

    rsx! {
        h1 { "Connections" }
        p { class: "muted", "Accounts this factory syncs work from." }
        Status { name: "Linear", card: linear.read().clone() }
        Status { name: "Jira", card: jira.read().clone() }
        Status { name: "Slack", card: slack.read().clone().map(|result| result.map(|accounts| slack_card(&accounts)).map_err(|error| error.to_string())) }
        Status { name: "GitHub", card: github.read().clone() }
        GithubPatSettings {}
        Status { name: "GitLab", card: gitlab.read().clone() }
    }
}

fn slack_resource() -> Resource<Result<Accounts, String>> {
    use_resource(|| async {
        api::get::<Accounts>("/web/channel-accounts")
            .await
            .map_err(|error| error.to_string())
    })
}

#[component]
pub(super) fn SlackConnection() -> Element {
    let slack = slack_resource();
    rsx! {
        h1 { "Slack" }
        Status { name: "Slack", card: slack.read().clone().map(|result| result.map(|accounts| slack_card(&accounts)).map_err(|error| error.to_string())) }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse<T: for<'de> Deserialize<'de>>(body: &str) -> T {
        serde_json::from_str(body).expect("status body should parse")
    }

    #[test]
    fn connection_cards_describe_only_supported_local_setup_paths() {
        let jira: JiraStatus = parse(
            r#"{"enabled":false,"configured":false,"site":null,"reason":"missing_config","diagnostics":{}}"#,
        );
        let card = jira_card(&jira);
        assert!(card.guidance.contains("MASTRA_PROJECT_ID"));
        assert!(!card.setup_link);

        let gitlab: GitlabStatus = parse(
            r#"{"enabled":true,"configured":true,"mode":"direct","accounts":["gitlab.example"],"reason":"ready","reauthRequired":false}"#,
        );
        let card = gitlab_card(&gitlab);
        assert_eq!(card.connected, ["gitlab.example"]);
        assert!(card.guidance.contains("GITLAB_ACCESS_TOKEN"));
        assert!(!card.guidance.contains("OAuth"));
        assert!(!card.setup_link);
        let unavailable = gitlab_unavailable_card();
        assert!(unavailable.guidance.contains("GITLAB_ACCESS_TOKEN"));
        assert!(!unavailable.setup_link);

        let github: GithubStatus = parse(
            r#"{"enabled":false,"connected":false,"installations":[],"reason":"missing_config"}"#,
        );
        let card = github_card(&github);
        assert!(card.guidance.contains("GITHUB_ACCESS_TOKEN"));
        assert!(!card.guidance.contains("Connect GitHub"));
        assert!(!card.setup_link);
    }

    #[test]
    fn github_pat_status_reads_independent_flags() {
        let tokens: GithubPatStatus =
            parse(r#"{"configured":true,"reviewerConfigured":false,"pat":"synthetic-secret"}"#);
        assert!(PatKind::Default.configured(&tokens));
        assert!(!PatKind::Reviewer.configured(&tokens));
    }

    #[test]
    fn connected_linear_workspace_and_slack_accounts_are_named() {
        let linear = LinearStatus {
            enabled: true,
            connected: true,
            workspace: json!({"id": "w1", "name": "Acme"}),
            ..LinearStatus::default()
        };
        assert_eq!(linear_card(&linear).connected, ["Acme"]);
        let accounts: Accounts = parse(
            r#"{"accounts":[{"platform":"slack","displayName":"Acme HQ"},{"platform":"discord","displayName":"Other"}],"canConnect":true}"#,
        );
        assert_eq!(slack_card(&accounts).connected, ["Acme HQ"]);
    }
}
