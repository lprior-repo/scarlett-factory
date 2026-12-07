//! Rule decisions: the durable effects rules queued, with approval, retry and dismissal.

use dioxus::prelude::*;
use js_sys::Date;
use serde::Deserialize;
use serde_json::Value;

use crate::{ErrorNotice, Route, api, dates};

const PAGE_SIZE: u32 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    All,
    Active,
    Proposed,
    Failed,
    Succeeded,
}

const GROUPS: [Group; 5] = [
    Group::All,
    Group::Active,
    Group::Proposed,
    Group::Failed,
    Group::Succeeded,
];

impl Group {
    /// An unknown or missing `group` shows every effect.
    pub(super) fn parse(value: Option<&str>) -> Self {
        GROUPS
            .into_iter()
            .find(|group| Some(group.key()) == value)
            .unwrap_or(Self::All)
    }

    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Active => "active",
            Self::Proposed => "proposed",
            Self::Failed => "failed",
            Self::Succeeded => "succeeded",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All effects",
            Self::Active => "Active",
            Self::Proposed => "Awaiting approval",
            Self::Failed => "Failed",
            Self::Succeeded => "Succeeded",
        }
    }

    fn statuses(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Active => Some("pending,leased,retry"),
            Self::Proposed => Some("proposed"),
            Self::Failed => Some("failed"),
            Self::Succeeded => Some("succeeded"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Decision {
    id: String,
    #[serde(rename = "type", default)]
    decision_type: String,
    status: String,
    #[serde(default)]
    attempts: i64,
    #[serde(default)]
    can_retry: bool,
    last_error: Option<String>,
    created_at: String,
    updated_at: String,
    completed_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Page {
    decisions: Vec<Decision>,
    next_cursor: Option<String>,
}

#[derive(Clone, Copy)]
enum Act {
    Retry,
    Approve,
    Dismiss,
}

impl Act {
    fn verb(self) -> &'static str {
        match self {
            Self::Retry => "retry",
            Self::Approve => "approve",
            Self::Dismiss => "dismiss",
        }
    }
}

fn list_url(project_id: &str, group: Group, before: Option<&str>) -> String {
    let mut url = format!(
        "{}/decisions?limit={PAGE_SIZE}",
        api::project_path(project_id)
    );
    if let Some(statuses) = group.statuses() {
        url.push_str(&format!("&statuses={statuses}"));
    }
    if let Some(cursor) = before {
        url.push_str(&format!("&before={}", api::encode(cursor)));
    }
    url
}

fn action_url(project_id: &str, decision_id: &str, act: Act) -> String {
    format!(
        "{}/decisions/{}/{}",
        api::project_path(project_id),
        api::encode(decision_id),
        act.verb()
    )
}

fn status_label(status: &str) -> &str {
    match status {
        "pending" => "queued",
        "proposed" => "awaiting approval",
        "leased" => "running",
        "retry" => "retrying",
        "succeeded" => "done",
        other => other,
    }
}

fn empty_message(group: Group) -> (&'static str, String) {
    match group {
        Group::All => (
            "No rule effects yet",
            "Durable rule effects will appear here when a rule queues work.".into(),
        ),
        other => (
            "No matching rule effects",
            format!("No rule effects match the “{}” filter.", other.label()),
        ),
    }
}

/// The loaded decisions for the current filter, shared with the fetches that fill it.
#[derive(Clone, Copy)]
struct Feed {
    pages: Signal<Vec<Decision>>,
    cursor: Signal<Option<String>>,
    loaded: Signal<bool>,
    loading: Signal<bool>,
    failure: Signal<Option<String>>,
    /// Bumped on every reset; a response from an older generation is dropped.
    generation: Signal<u64>,
}

impl Feed {
    /// Loads the first page (replacing what is shown) or the page after the cursor.
    fn fetch(self, project_id: String, group: Group, reset: bool) {
        let Self {
            mut pages,
            mut cursor,
            mut loaded,
            mut loading,
            mut failure,
            mut generation,
        } = self;
        if !reset && *loading.peek() {
            return;
        }
        if reset {
            generation += 1;
            pages.set(Vec::new());
            cursor.set(None);
            loaded.set(false);
        }
        let issued = *generation.peek();
        spawn(async move {
            loading.set(true);
            let before = if reset { None } else { cursor.read().clone() };
            let result = api::get::<Page>(&list_url(&project_id, group, before.as_deref())).await;
            if *generation.peek() != issued {
                return;
            }
            match result {
                Ok(page) => {
                    failure.set(None);
                    pages.write().extend(page.decisions);
                    cursor.set(page.next_cursor);
                    loaded.set(true);
                }
                Err(error) => failure.set(Some(error.to_string())),
            }
            loading.set(false);
        });
    }
}

#[component]
pub(super) fn RuleDecisionsPage(project_id: String, group: Option<String>) -> Element {
    let group = Group::parse(group.as_deref());
    rsx! { RuleDecisions { project_id, group } }
}

#[component]
fn RuleDecisions(project_id: String, group: Group) -> Element {
    let pages = use_signal(Vec::<Decision>::new);
    let cursor = use_signal(|| None::<String>);
    let loaded = use_signal(|| false);
    let loading = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let generation = use_signal(|| 0_u64);
    let mut acting = use_signal(|| None::<(String, &'static str)>);

    let effect_project = project_id.clone();
    let state = Feed {
        pages,
        cursor,
        loaded,
        loading,
        failure,
        generation,
    };
    let load = {
        let project_id = project_id.clone();
        move |reset: bool| state.fetch(project_id.clone(), group, reset)
    };
    use_effect(use_reactive!(|(effect_project, group)| {
        state.fetch(effect_project, group, true);
    }));

    let act = {
        let project_id = project_id.clone();
        let load = load.clone();
        move |decision_id: String, act: Act| {
            let (project_id, load) = (project_id.clone(), load.clone());
            let issued = *generation.peek();
            spawn(async move {
                acting.set(Some((decision_id.clone(), act.verb())));
                let result =
                    api::post_bare::<Value>(&action_url(&project_id, &decision_id, act)).await;
                // A feed that was reset meanwhile (navigation) shows nothing from the old view.
                if *generation.peek() == issued {
                    match result {
                        Ok(_) => load(true),
                        Err(error) => failure.set(Some(error.to_string())),
                    }
                }
                acting.set(None);
            });
        }
    };

    let now = Date::new_0();
    let rows = pages.read().clone();
    let busy = acting();
    let (empty_title, empty_text) = empty_message(group);
    rsx! {
        section { class: "rule-decisions", "aria-labelledby": "rule-decisions-heading",
            h1 { id: "rule-decisions-heading", "Rule decisions" }
            div { role: "group", "aria-label": "Rule decision filter",
                for entry in GROUPS {
                    Link {
                        key: "{entry.key()}",
                        to: Route::RuleDecisions {
                            project_id: project_id.clone(),
                            group: (entry != Group::All).then(|| entry.key().to_owned()),
                        },
                        class: if entry == group { "active" } else { "" },
                        "aria-current": if entry == group { "true" } else { "false" },
                        "{entry.label()}"
                    }
                }
            }
            if let Some(message) = failure() {
                ErrorNotice { message }
            }
            if !loaded() && failure().is_none() {
                p { role: "status", "Loading rule decisions…" }
            } else if loaded() && rows.is_empty() {
                h2 { "{empty_title}" }
                p { class: "muted", "{empty_text}" }
                if group != Group::All {
                    Link {
                        to: Route::RuleDecisions { project_id: project_id.clone(), group: None },
                        "Show all effects"
                    }
                }
            } else {
                ul { class: "decision-list",
                    for decision in rows {
                        li { key: "{decision.id}",
                            span { "{decision.decision_type}" }
                            " "
                            span { class: "badge", "{status_label(&decision.status)}" }
                            if decision.attempts > 1 {
                                " "
                                span { title: "Attempts", "{decision.attempts}" }
                            }
                            if let Some(error) = &decision.last_error {
                                " "
                                span { class: "muted", title: "{error}", "{error}" }
                            }
                            " "
                            if decision.status == "proposed" {
                                button {
                                    disabled: busy.is_some(),
                                    onclick: {
                                        let (id, act) = (decision.id.clone(), act.clone());
                                        move |_| act(id.clone(), Act::Dismiss)
                                    },
                                    "Dismiss"
                                }
                                button {
                                    disabled: busy.is_some(),
                                    onclick: {
                                        let (id, act) = (decision.id.clone(), act.clone());
                                        move |_| act(id.clone(), Act::Approve)
                                    },
                                    "Run"
                                }
                            } else if decision.status == "failed" && decision.can_retry {
                                button {
                                    disabled: busy.is_some(),
                                    onclick: {
                                        let (id, act) = (decision.id.clone(), act.clone());
                                        move |_| act(id.clone(), Act::Retry)
                                    },
                                    "Retry"
                                }
                            }
                            " "
                            time {
                                datetime: "{decision.created_at}",
                                title: "{timing_title(&decision, &now)}",
                                "{dates::updated_time(&decision.created_at, &now)}"
                            }
                        }
                    }
                }
                if cursor().is_some() {
                    button {
                        disabled: loading(),
                        onclick: move |_| load(false),
                        "Load more effects"
                    }
                }
            }
        }
    }
}

fn timing_title(decision: &Decision, now: &Date) -> String {
    match &decision.completed_at {
        Some(completed) => format!("Completed {}", dates::updated_time(completed, now)),
        None => format!("Updated {}", dates::updated_time(&decision.updated_at, now)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_ask_for_the_statuses_they_name() {
        assert_eq!(Group::parse(None), Group::All);
        assert_eq!(Group::parse(Some("bogus")), Group::All);
        assert_eq!(
            list_url("p", Group::parse(Some("active")), None),
            "/web/factory/projects/p/decisions?limit=25&statuses=pending,leased,retry"
        );
        assert_eq!(
            list_url("p", Group::All, Some("a b")),
            "/web/factory/projects/p/decisions?limit=25&before=a%20b"
        );
        assert_eq!(
            action_url("p", "d/1", Act::Approve),
            "/web/factory/projects/p/decisions/d%2F1/approve"
        );
    }

    #[test]
    fn pages_decode_with_their_cursor_and_retry_flag() {
        let page: Page = serde_json::from_str(
            r#"{"decisions":[{"id":"d1","evaluationId":"e","workItemId":null,"type":"transition","role":null,"source":null,"status":"failed","attempts":3,"failureOccurrence":1,"failureCode":null,"canRetry":true,"lastError":"boom","createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:01.000Z","completedAt":null}],"nextCursor":"c1"}"#,
        )
        .expect("decision page should decode");
        assert_eq!(page.next_cursor.as_deref(), Some("c1"));
        assert!(page.decisions[0].can_retry);
        assert_eq!(status_label(&page.decisions[0].status), "failed");
        assert_eq!(status_label("leased"), "running");
        assert_eq!(empty_message(Group::Failed).0, "No matching rule effects");
    }
}
