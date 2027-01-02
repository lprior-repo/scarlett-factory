use dioxus::prelude::*;
use js_sys::Date;
use serde::Deserialize;

use crate::{api, dates, routes::Route, shell::ErrorNotice};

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
    work_item_id: Option<String>,
    role: Option<String>,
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

#[derive(Deserialize)]
struct ActionResponse {
    decision: Decision,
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

async fn find_decision(
    project_id: &str,
    decision_id: &str,
) -> Result<Option<Decision>, api::ApiError> {
    let page = api::get::<Page>(&target_url(project_id, decision_id)).await?;
    Ok(decision_by_id(page.decisions, decision_id))
}

fn target_url(project_id: &str, decision_id: &str) -> String {
    format!(
        "{}/decisions?decisionId={}&limit=1",
        api::project_path(project_id),
        api::encode(decision_id)
    )
}

fn decision_by_id(decisions: Vec<Decision>, decision_id: &str) -> Option<Decision> {
    decisions
        .into_iter()
        .find(|decision| decision.id == decision_id)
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

#[derive(Clone, Copy)]
struct Feed {
    pages: Signal<Vec<Decision>>,
    cursor: Signal<Option<String>>,
    loaded: Signal<bool>,
    loading: Signal<bool>,
    failure: Signal<Option<String>>,
    generation: Signal<u64>,
}

impl Feed {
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
pub(super) fn RuleDecisionsPage(
    project_id: String,
    group: Option<String>,
    fragment: String,
) -> Element {
    let group = Group::parse(group.as_deref());
    rsx! { RuleDecisions { project_id, group, fragment } }
}

#[component]
fn RuleDecisions(project_id: String, group: Group, fragment: String) -> Element {
    let pages = use_signal(Vec::<Decision>::new);
    let target_id = fragment
        .strip_prefix("decision-")
        .map(|value| value.strip_suffix("-run").unwrap_or(value).to_owned());
    let target_props = (project_id.clone(), target_id.clone());
    let target = use_resource(use_reactive!(|(target_props)| async move {
        let (project_id, target_id) = target_props;
        let Some(decision_id) = target_id else {
            return Ok(None);
        };
        find_decision(&project_id, &decision_id).await
    }));
    let mut refreshed_target = use_signal(|| None::<(String, Decision)>);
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
        let target_id = target_id.clone();
        move |decision_id: String, act: Act| {
            let (project_id, load, target_id) =
                (project_id.clone(), load.clone(), target_id.clone());
            let issued = *generation.peek();
            spawn(async move {
                acting.set(Some((decision_id.clone(), act.verb())));
                let result =
                    api::post_bare::<ActionResponse>(&action_url(&project_id, &decision_id, act))
                        .await;
                if *generation.peek() == issued {
                    match result {
                        Ok(response) => {
                            let decision = response.decision;
                            if target_id.as_deref() == Some(decision.id.as_str()) {
                                refreshed_target.set(Some((decision.id.clone(), decision)));
                            }
                            load(true);
                        }
                        Err(error) => failure.set(Some(error.to_string())),
                    }
                }
                acting.set(None);
            });
        }
    };

    let now = Date::new_0();
    let rows = pages.read().clone();
    let target_state = target.read();
    let target_result: Option<Result<Option<Decision>, String>> = refreshed_target
        .read()
        .as_ref()
        .and_then(|(id, decision)| {
            (target_id.as_deref() == Some(id.as_str())).then(|| Ok(Some(decision.clone())))
        })
        .or_else(|| {
            (*target_state).as_ref().map(|result| match result {
                Ok(decision) => Ok(decision.clone()),
                Err(error) => Err(error.to_string()),
            })
        });
    let busy = acting();
    let (empty_title, empty_text) = empty_message(group);
    rsx! {
        section { class: "rule-decisions", "aria-labelledby": "rule-decisions-heading",
            h1 { id: "rule-decisions-heading", "Rule decisions" }
                if let Some(decision_id) = target_id.as_deref() {
                    a { href: "#decision-{decision_id}", "Jump to selected decision" }
                }
            div { role: "group", "aria-label": "Rule decision filter",
                for entry in GROUPS {
                    Link {
                        key: "{entry.key()}",
                        to: Route::RuleDecisions {
                            project_id: project_id.clone(),
                            group: (entry != Group::All).then(|| entry.key().to_owned()),
                            fragment: String::new(),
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
            if target_id.is_some() {
                match &target_result {
                    Some(Ok(Some(decision))) => rsx! {
                        h2 { "Selected decision" }
                        ul { class: "decision-list decision-target",
                            li { id: "decision-{decision.id}", "data-decision": "{decision.id}", "data-status": "{decision.status}",
                                span { "{decision.decision_type}" }
                                if let Some(role) = &decision.role { span { class: "muted", " · {role}" } }
                                if let Some(item) = &decision.work_item_id { span { class: "decision-item", "Work item {item}" } }
                                " "
                                span { class: "badge", "{status_label(&decision.status)}" }
                                if matches!(decision.decision_type.as_str(), "invokeSkill" | "sendMessage") {
                                    if let (Some(item), Some(role)) = (&decision.work_item_id, &decision.role) {
                                        crate::card_run_approval::RunViewApproval {
                                            project_id: project_id.clone(),
                                            work_item_id: item.clone(),
                                            role: role.clone(),
                                        }
                                    }
                                }
                                if decision.status == "proposed" {
                                    button {
                                        id: "decision-{decision.id}-run",
                                        disabled: busy.is_some(),
                                        onclick: { let (id, act) = (decision.id.clone(), act.clone()); move |_| act(id.clone(), Act::Approve) },
                                        "Run"
                                    }
                                }
                            }
                        }
                    },
                    Some(Ok(None)) => rsx! { p { class: "muted", "The linked decision was not found." } },
                    Some(Err(error)) => rsx! { ErrorNotice { message: error.clone() } },
                    None => rsx! { p { role: "status", "Loading linked decision…" } },
                }
            }
            if !loaded() && failure().is_none() {
                p { role: "status", "Loading rule decisions…" }
            } else if loaded() && rows.is_empty() {
                h2 { "{empty_title}" }
                p { class: "muted", "{empty_text}" }
                if group != Group::All {
                    Link {
                        to: Route::RuleDecisions { project_id: project_id.clone(), group: None, fragment: String::new() },
                        "Show all effects"
                    }
                }
            } else {
                ul { class: "decision-list",
                    for decision in rows {
                        li { id: "decision-list-{decision.id}", key: "{decision.id}", "data-decision": "{decision.id}", "data-status": "{decision.status}",
                            span { "{decision.decision_type}" }
                            if let Some(role) = &decision.role {
                                span { class: "muted", " · {role}" }
                            }
                            if let Some(item) = &decision.work_item_id {
                                span { class: "decision-item", "Work item {item}" }
                            }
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
                                    id: "decision-{decision.id}-run",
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
    fn target_lookup_selects_the_exact_decision_even_when_another_decision_is_on_the_page() {
        assert!(
            target_url("p", "37000000-0000-4000-8000-000000000005")
                .contains("decisionId=37000000-0000-4000-8000-000000000005")
        );
        let make = |id: &str, status: &str| Decision {
            id: id.to_owned(),
            work_item_id: None,
            role: None,
            decision_type: "invokeSkill".to_owned(),
            status: status.to_owned(),
            attempts: 0,
            can_retry: false,
            last_error: None,
            created_at: String::new(),
            updated_at: String::new(),
            completed_at: None,
        };
        let decisions = vec![make("other", "proposed"), make("target", "proposed")];
        assert_eq!(decision_by_id(decisions, "target").unwrap().id, "target");
        assert!(decision_by_id(vec![make("other", "proposed")], "missing").is_none());
    }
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
            target_url("p", "550e8400-e29b-41d4-a716-446655440000"),
            "/web/factory/projects/p/decisions?decisionId=550e8400-e29b-41d4-a716-446655440000&limit=1"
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
