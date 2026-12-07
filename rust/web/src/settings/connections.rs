//! Linear, Jira and Slack connection status, read from the Factory's `/web` status routes.

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use web_sys::window;

use crate::api;

const SLACK_SETUP_URL: &str = "https://factory.mastra.ai/configure/slack#create-your-own-slack-app";

/// Start the Linear OAuth flow by redirecting the browser.
fn linear_connect() {
    let url = "/auth/linear/connect";
    if let Some(w) = window() {
        w.location().set_href(url).ok();
    }
}

/// Start the Jira platform-integration connection flow.
async fn jira_connect(mut state: Signal<ConnectionState>) {
    state.set(ConnectionState::Connecting);
    let body = Value::Object(Default::default());
    match api::post::<Value>("/web/integrations/platform/jira/connect-session", &body).await {
        Ok(response) => {
            if let Some(url) = response["url"].as_str()
                && let Some(w) = window()
            {
                w.location().set_href(url).ok();
            } else {
                state.set(ConnectionState::Error(
                    "Connect session did not return a URL".to_string(),
                ));
            }
        }
        Err(error) => state.set(ConnectionState::Error(error.to_string())),
    }
}

/// Start the Slack OIDC connection flow.
fn slack_connect() {
    if let Some(w) = window() {
        w.location().set_href("/connect/slack/oidc/start").ok();
    }
}

/// Start the GitHub OAuth flow by redirecting the browser.
fn github_connect() {
    let url = "/auth/github/connect";
    if let Some(w) = window() {
        w.location().set_href(url).ok();
    }
}

/// Start the GitHub PAT (personal access token) flow.
fn github_pat_connect() {
    if let Some(w) = window() {
        w.location().set_href("/web/github/pat").ok();
    }
}

/// Start the GitLab platform-integration connection flow.
async fn gitlab_connect(mut state: Signal<ConnectionState>) {
    state.set(ConnectionState::Connecting);
    let body = Value::Object(Default::default());
    match api::post::<Value>("/web/integrations/platform/gitlab/connect-session", &body).await {
        Ok(response) => {
            if let Some(url) = response["url"].as_str()
                && let Some(w) = window()
            {
                w.location().set_href(url).ok();
            } else {
                state.set(ConnectionState::Error(
                    "Connect session did not return a URL".to_string(),
                ));
            }
        }
        Err(error) => state.set(ConnectionState::Error(error.to_string())),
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

/// What a connection card says: its state line and the account names it lists.
#[derive(Clone, Debug, PartialEq)]
struct Card {
    name: &'static str,
    description: String,
    connected: Vec<String>,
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
        "Connect a Linear workspace to sync its issues."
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
    }
}

fn jira_card(status: &JiraStatus) -> Card {
    let configured = status.enabled && status.configured;
    let description = if !status.enabled || !status.configured {
        "Jira is not configured on this server. Set JIRA_BASE_URL, JIRA_EMAIL, and JIRA_API_TOKEN to enable it."
    } else {
        "Jira issues sync into this factory."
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
    }
}

/// GitHub installation status.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct GithubStatus {
    connected: bool,
    installations: Vec<Installation>,
    reason: Option<String>,
}

/// A GitHub installation.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Installation {
    account: Option<InstallationAccount>,
}

/// A GitHub installation account.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct InstallationAccount {
    login: Option<String>,
}

fn installation_name(installation: &Installation) -> Option<String> {
    installation.account.as_ref()?.login.as_ref().cloned()
}

/// GitLab installation status.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct GitlabStatus {
    connected: bool,
    reason: Option<String>,
}

fn github_card(status: &GithubStatus) -> Card {
    let connected = status.connected;
    let description = if connected {
        "GitHub repositories are linked to this factory."
    } else if !status.installations.is_empty() {
        "GitHub is connected but has no repository installations."
    } else {
        "Link GitHub repositories to sync issues and pull requests."
    };
    Card {
        name: "GitHub",
        description: description.into(),
        connected: status
            .installations
            .iter()
            .filter_map(installation_name)
            .collect(),
    }
}

fn gitlab_card(status: &GitlabStatus) -> Card {
    let description = if status.connected {
        "GitLab projects are linked to this factory."
    } else {
        "Link GitLab projects to sync issues and merge requests."
    };
    Card {
        name: "GitLab",
        description: description.into(),
        connected: if status.connected {
            vec!["GitLab projects".to_string()]
        } else {
            Vec::new()
        },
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
        "Connect a Slack account to talk to this factory from Slack."
    } else {
        "Slack accounts can't be connected from here."
    };
    Card {
        name: "Slack",
        description: description.into(),
        connected,
    }
}

#[component]
fn CardView(card: Card, setup_link: bool, connect_button: Option<Element>) -> Element {
    rsx! {
        section { class: "settings-group", "aria-label": "{card.name}",
            h2 { "{card.name}" }
            p { class: "muted", "{card.description}" }
            if !card.connected.is_empty() {
                ul {
                    for account in card.connected.iter() {
                        li { key: "{account}", "{account}" }
                    }
                }
            }
            if let Some(button) = connect_button {
                {button}
            } else if setup_link {
                a { href: SLACK_SETUP_URL, target: "_blank", rel: "noopener noreferrer", "Set up Slack" }
            }
        }
    }
}

#[component]
fn Status(
    name: &'static str,
    card: Option<Result<Card, String>>,
    setup_link: bool,
    connect_button: Option<Element>,
) -> Element {
    match card {
        Some(Ok(card)) => rsx! { CardView { card, setup_link, connect_button } },
        Some(Err(_)) => rsx! {
            section { class: "settings-group", "aria-label": "{name}",
                h2 { "{name}" }
                p { class: "muted", role: "alert", "Couldn't load {name} status." }
            }
        },
        None => rsx! { p { role: "status", "Loading {name}…" } },
    }
}

#[derive(Clone, Debug, PartialEq)]
enum ConnectionState {
    Idle,
    Connecting,
    Error(String),
}

#[component]
pub(super) fn Connections() -> Element {
    let jira_state = use_signal(|| ConnectionState::Idle);
    let gitlab_state = use_signal(|| ConnectionState::Idle);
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
        api::get::<GitlabStatus>("/web/gitlab/status")
            .await
            .map(|status| gitlab_card(&status))
            .map_err(|error| error.to_string())
    });
    let slack = slack_resource();
    let linear_loading = linear.pending();
    let jira_loading = jira.pending();
    let github_loading = github.pending();
    let gitlab_loading = gitlab.pending();
    let slack_loading = slack.pending();

    rsx! {
        h1 { "Connections" }
        p { class: "muted", "Accounts this factory syncs work from." }
        if linear_loading {
            p { role: "status", "Loading Linear…" }
        } else {
            Status {
                name: "Linear",
                card: linear.read().clone(),
                setup_link: false,
                connect_button: Some(rsx! {
                    button {
                        onclick: move |_| {
                            linear_connect();
                        },
                        "Connect Linear"
                    }
                })
            }
        }
        if jira_loading {
            p { role: "status", "Loading Jira…" }
        } else {
            Status {
                name: "Jira",
                card: jira.read().clone(),
                setup_link: false,
                connect_button: Some(rsx! {
                    button {
                        onclick: move |_| {
                            spawn(jira_connect(jira_state));
                        },
                        if jira_state() == ConnectionState::Connecting { "Connecting…" } else { "Connect Jira" }
                    }
                })
            }
            if let ConnectionState::Error(message) = jira_state() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
        if slack_loading {
            p { role: "status", "Loading Slack…" }
        } else {
            Status {
                name: "Slack",
                card: slack
                    .read()
                    .clone()
                    .map(|result| {
                        result
                            .map(|accounts: Accounts| slack_card(&accounts))
                            .map_err(|e| e.to_string())
                    }),
                setup_link: false,
                connect_button: Some(rsx! {
                    button {
                        onclick: move |_| {
                            slack_connect();
                        },
                        "Connect Slack"
                    }
                })
            }
        }
        if github_loading {
            p { role: "status", "Loading GitHub…" }
        } else {
            Status {
                name: "GitHub",
                card: github.read().clone(),
                setup_link: false,
                connect_button: Some(rsx! {
                    button {
                        onclick: move |_| {
                            github_connect();
                        },
                        "Connect GitHub"
                    }
                })
            }
        }
        section { class: "settings-group", "aria-label": "GitHub PAT",
            h2 { "GitHub PAT" }
            p { class: "muted", "Connect using a GitHub personal access token instead of OAuth." }
            button {
                onclick: move |_| {
                    github_pat_connect();
                },
                "Connect with PAT"
            }
        }
        if gitlab_loading {
            p { role: "status", "Loading GitLab…" }
        } else {
            Status {
                name: "GitLab",
                card: gitlab.read().clone(),
                setup_link: false,
                connect_button: Some(rsx! {
                    button {
                        onclick: move |_| {
                            spawn(gitlab_connect(gitlab_state));
                        },
                        if gitlab_state() == ConnectionState::Connecting { "Connecting…" } else { "Connect GitLab" }
                    }
                })
            }
            if let ConnectionState::Error(message) = gitlab_state() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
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
    let slack_loading = slack.pending();
    rsx! {
        h1 { "Slack" }
        if slack_loading {
            p { role: "status", "Loading Slack…" }
        } else {
            Status {
                name: "Slack",
                card: slack
                    .read()
                    .clone()
                    .map(|result| {
                        result
                            .map(|accounts: Accounts| slack_card(&accounts))
                            .map_err(|e| e.to_string())
                    }),
                setup_link: false,
                connect_button: Some(rsx! {
                    button {
                        onclick: move |_| {
                            slack_connect();
                        },
                        "Connect Slack"
                    }
                })
            }
        }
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
    fn unregistered_integrations_read_as_not_configured() {
        let linear: LinearStatus = parse(
            r#"{"enabled":false,"connected":false,"workspace":null,"reason":"missing_config","diagnostics":{"linearAppConfigured":false}}"#,
        );
        let jira: JiraStatus = parse(
            r#"{"enabled":false,"configured":false,"site":null,"reason":"missing_config","diagnostics":{}}"#,
        );
        let slack: Accounts =
            parse(r#"{"accounts":[],"canConnect":false,"reason":"not_registered"}"#);
        assert_eq!(
            linear_card(&linear).description,
            "Linear is not configured on this server."
        );
        assert!(
            jira_card(&jira)
                .description
                .starts_with("Jira is not configured on this server.")
        );
        let slack = slack_card(&slack);
        assert_eq!(slack.description, "Slack is not set up for this factory.");
        assert!(slack.connected.is_empty());
    }

    #[test]
    fn a_connected_linear_workspace_is_named_and_a_disconnected_one_is_not() {
        let connected = LinearStatus {
            enabled: true,
            connected: true,
            workspace: json!({"id": "w1", "name": "Acme"}),
            reason: None,
        };
        assert_eq!(linear_card(&connected).connected, ["Acme"]);
        let lapsed = LinearStatus {
            connected: false,
            ..connected
        };
        let card = linear_card(&lapsed);
        assert!(card.connected.is_empty());
        assert_eq!(
            card.description,
            "Connect a Linear workspace to sync its issues."
        );
    }

    #[test]
    fn jira_lists_its_sites_and_slack_only_its_own_platform() {
        let jira = JiraStatus {
            enabled: true,
            configured: true,
            site: Some("one.atlassian.net".into()),
            ..JiraStatus::default()
        };
        assert_eq!(jira_card(&jira).connected, ["one.atlassian.net"]);
        let accounts: Accounts = parse(
            r#"{"accounts":[{"platform":"slack","displayName":"Acme HQ"},{"platform":"discord","displayName":"Other"}],"canConnect":true}"#,
        );
        assert_eq!(slack_card(&accounts).connected, ["Acme HQ"]);
    }
}
