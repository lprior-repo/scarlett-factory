//! Linear, Jira and Slack connection status, read from the Factory's `/web` status routes.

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
fn CardView(card: Card, setup_link: bool) -> Element {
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
            if setup_link {
                a { href: SLACK_SETUP_URL, target: "_blank", rel: "noopener noreferrer", "Set up Slack" }
            }
        }
    }
}

#[component]
fn Status(name: &'static str, card: Option<Result<Card, String>>, setup_link: bool) -> Element {
    match card {
        Some(Ok(card)) => rsx! { CardView { card, setup_link } },
        Some(Err(_)) => rsx! {
            section { class: "settings-group", "aria-label": "{name}",
                h2 { "{name}" }
                p { class: "muted", role: "alert", "Couldn't load {name} status." }
            }
        },
        None => rsx! { p { role: "status", "Loading {name}…" } },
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
    let slack = slack_resource();
    rsx! {
        h1 { "Connections" }
        p { class: "muted", "Accounts this factory syncs work from." }
        Status { name: "Linear", card: linear.read().clone(), setup_link: false }
        Status { name: "Jira", card: jira.read().clone(), setup_link: false }
        SlackStatus { slack }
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
        SlackStatus { slack }
    }
}

#[component]
fn SlackStatus(slack: Resource<Result<Accounts, String>>) -> Element {
    let state = slack.read().clone().map(|result| {
        result.map(|accounts| {
            let card = slack_card(&accounts);
            (card, accounts.reason.as_deref() == Some("not_registered"))
        })
    });
    match state {
        Some(Ok((card, setup_link))) => rsx! { CardView { card, setup_link } },
        other => {
            rsx! { Status { name: "Slack", card: other.map(|result| result.map(|(card, _)| card)), setup_link: false } }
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
