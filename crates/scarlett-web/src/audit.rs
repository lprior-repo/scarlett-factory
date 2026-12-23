use std::collections::HashSet;

use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, dates};

const PAGE_LIMIT: &str = "50";
const NAMESPACES: &[(&str, &[&str])] = &[
    (
        "work_item",
        &[
            "created",
            "updated",
            "deleted",
            "stage_moved",
            "transition_rejected",
            "labels_reconciled",
        ],
    ),
    (
        "run",
        &[
            "started",
            "ended",
            "approved",
            "dismissed",
            "retry",
            "queued",
            "rejected",
        ],
    ),
    ("git", &["commit", "push", "pr_opened"]),
    ("agent", &["commit", "push", "pr_opened", "signaled"]),
    (
        "intake",
        &[
            "config_updated",
            "binding_updated",
            "label_route_updated",
            "routed_again",
        ],
    ),
    ("intake_order", &["updated", "evaluator_updated"]),
    ("session", &["owner_transferred"]),
    ("board", &["created", "updated", "deleted", "reset"]),
    ("skill", &["created", "updated", "reverted", "deleted"]),
    (
        "intake_route",
        &["created", "updated", "deleted", "reordered", "rerouted"],
    ),
    ("sandbox_env", &["set", "updated", "deleted"]),
];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct AuditEvent {
    id: String,
    actor_id: String,
    actor_type: String,
    action: String,
    targets: Option<Vec<AuditTarget>>,
    occurred_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct AuditTarget {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    name: Option<String>,
    title: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Actor {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuditPageResponse {
    events: Vec<AuditEvent>,
    actors: std::collections::HashMap<String, Actor>,
    next_cursor: Option<String>,
}

fn audit_url(
    project_id: &str,
    namespace: Option<&str>,
    action: Option<&str>,
    before: Option<&str>,
) -> String {
    let mut url = format!("{}/audit?limit={PAGE_LIMIT}", api::project_path(project_id));
    for (key, value) in [
        ("namespaces", namespace),
        ("actions", action),
        ("before", before),
    ] {
        if let Some(value) = value {
            url.push('&');
            url.push_str(key);
            url.push('=');
            url.push_str(&api::encode(value).to_string());
        }
    }
    url
}

fn query_key(project_id: &str, namespace: Option<&str>, action: Option<&str>) -> String {
    format!(
        "{project_id}\u{1f}{}\u{1f}{}",
        namespace.unwrap_or(""),
        action.unwrap_or("")
    )
}

fn merge_page(
    existing: &mut Vec<AuditEvent>,
    seen: &mut HashSet<String>,
    incoming: Vec<AuditEvent>,
) {
    existing.extend(
        incoming
            .into_iter()
            .filter(|event| seen.insert(event.id.clone())),
    );
}

fn compatible_action(namespace: Option<&str>, action: Option<String>) -> Option<String> {
    action.filter(|action| {
        namespace_actions(namespace)
            .iter()
            .any(|candidate| candidate == action)
    })
}

fn namespace_actions(namespace: Option<&str>) -> Vec<String> {
    NAMESPACES
        .iter()
        .filter(|(name, _)| namespace.is_none_or(|selected| *name == selected))
        .flat_map(|(namespace, actions)| {
            actions
                .iter()
                .map(move |action| format!("factory.{namespace}.{action}"))
        })
        .collect()
}

fn display_action(action: &str) -> String {
    if let Some((namespace, leaf)) = action
        .strip_prefix("factory.")
        .and_then(|rest| rest.split_once('.'))
    {
        let known = NAMESPACES
            .iter()
            .any(|(name, actions)| *name == namespace && actions.contains(&leaf));
        if known {
            return format!(
                "{}: {}",
                namespace.replace('_', " "),
                leaf.replace('_', " ")
            );
        }
    }
    action.to_owned()
}

fn display_actor(event: &AuditEvent, actors: &std::collections::HashMap<String, Actor>) -> String {
    if let Some(actor) = actors.get(&event.actor_id) {
        return actor.name.clone();
    }
    match event.actor_id.as_str() {
        "factory" => "Factory".to_owned(),
        "system" => "System".to_owned(),
        "automation" => "Automation".to_owned(),
        "factory-rule-dispatcher" => "Factory rule dispatcher".to_owned(),
        "factory-tool-result-rule" => "Factory tool-result rule".to_owned(),
        _ => match event.actor_type.as_str() {
            "agent" => format!("Agent ({})", event.actor_id),
            "system" | "service" => format!("{} ({})", event.actor_type, event.actor_id),
            _ => event.actor_id.clone(),
        },
    }
}

fn display_target(targets: Option<&[AuditTarget]>) -> String {
    let display = targets
        .into_iter()
        .flatten()
        .map(|target| {
            target
                .name
                .as_deref()
                .or(target.title.as_deref())
                .map(str::to_owned)
                .unwrap_or_else(|| match (target.kind.as_deref(), target.id.as_deref()) {
                    (Some(kind), Some(id)) => format!("{kind} {id}"),
                    (Some(kind), None) => kind.to_owned(),
                    (None, Some(id)) => id.to_owned(),
                    (None, None) => "Target".to_owned(),
                })
        })
        .collect::<Vec<_>>()
        .join(", ");
    if display.is_empty() {
        "No target".to_owned()
    } else {
        display
    }
}

fn namespace_label(namespace: &str) -> String {
    namespace.replace('_', " ")
}

#[derive(Clone)]
struct AuditQuery {
    project_id: String,
    namespace: Option<String>,
    action: Option<String>,
}

impl AuditQuery {
    fn key(&self) -> String {
        query_key(
            &self.project_id,
            self.namespace.as_deref(),
            self.action.as_deref(),
        )
    }
}

#[derive(Clone, Copy)]
struct AuditState {
    active_key: Signal<String>,
    active_token: Signal<u64>,
    events: Signal<Vec<AuditEvent>>,
    seen: Signal<HashSet<String>>,
    actors: Signal<std::collections::HashMap<String, Actor>>,
    cursor: Signal<Option<String>>,
    retry_before: Signal<Option<String>>,
    loading: Signal<bool>,
    error: Signal<Option<String>>,
}

fn fetch_page(query: AuditQuery, before: Option<String>, token: u64, mut state: AuditState) {
    state.retry_before.set(before.clone());
    state.loading.set(true);
    state.error.set(None);
    let key = query.key();
    spawn(async move {
        let result = api::get::<AuditPageResponse>(&audit_url(
            &query.project_id,
            query.namespace.as_deref(),
            query.action.as_deref(),
            before.as_deref(),
        ))
        .await;
        if *state.active_token.peek() != token || state.active_key.peek().as_str() != key {
            return;
        }
        state.loading.set(false);
        match result {
            Ok(page) => {
                merge_page(
                    &mut state.events.write(),
                    &mut state.seen.write(),
                    page.events,
                );
                state.actors.write().extend(page.actors);
                state.cursor.set(page.next_cursor);
            }
            Err(failure) => state.error.set(Some(failure.to_string())),
        }
    });
}

#[component]
pub(crate) fn AuditPage(project_id: String) -> Element {
    let mut namespace = use_signal(|| None::<String>);
    let mut action = use_signal(|| None::<String>);
    let events = use_signal(Vec::<AuditEvent>::new);
    let seen = use_signal(HashSet::<String>::new);
    let actors = use_signal(std::collections::HashMap::<String, Actor>::new);
    let cursor = use_signal(|| None::<String>);
    let retry_before = use_signal(|| None::<String>);
    let loading = use_signal(|| false);
    let error = use_signal(|| None::<String>);
    let active_key = use_signal(String::new);
    let active_token = use_signal(|| 0_u64);
    let mut state = AuditState {
        active_key,
        active_token,
        events,
        seen,
        actors,
        cursor,
        retry_before,
        loading,
        error,
    };

    let effect_project = project_id.clone();
    let selected_namespace = namespace();
    let selected_action = action();
    use_effect(use_reactive!(|(
        effect_project,
        selected_namespace,
        selected_action,
    )| {
        let query = AuditQuery {
            project_id: effect_project,
            namespace: selected_namespace,
            action: selected_action,
        };
        let token = state.active_token.peek().wrapping_add(1);
        state.active_token.set(token);
        state.active_key.set(query.key());
        state.events.set(Vec::new());
        state.seen.set(HashSet::new());
        state.actors.set(std::collections::HashMap::new());
        state.cursor.set(None);
        state.retry_before.set(None);
        fetch_page(query, None, token, state);
    }));

    let retry_project_id = project_id.clone();
    let load_more_project_id = project_id.clone();
    let available_actions = namespace_actions(namespace().as_deref());
    let current_key = query_key(&project_id, namespace().as_deref(), action().as_deref());
    let is_loading = loading();
    let is_current = active_key() == current_key;
    let has_cursor = is_current && cursor().is_some();

    rsx! {
        main { class: "audit-page", "data-testid": "factory-audit",
            header { class: "audit-header",
                h1 { "Audit" }
                p { class: "muted", "Project activity and changes" }
            }
            section { class: "audit-filters", aria_label: "Audit filters",
                label { r#for: "audit-namespace", "Namespace" }
                select {
                    id: "audit-namespace",
                    value: namespace().unwrap_or_default(),
                    onchange: move |event| {
                        let selected = event.value();
                        let selected = (!selected.is_empty()).then_some(selected);
                        action.set(compatible_action(selected.as_deref(), action()));
                        namespace.set(selected);
                    },
                    option { value: "", "All namespaces" }
                    for (name, _) in NAMESPACES {
                        option { key: "{name}", value: "{name}", "{namespace_label(name)}" }
                    }
                }
                label { r#for: "audit-action", "Action" }
                select {
                    id: "audit-action",
                    value: action().unwrap_or_default(),
                    onchange: move |event| {
                        let selected = event.value();
                        action.set((!selected.is_empty()).then_some(selected));
                    },
                    option { value: "", "All actions" }
                    for action_name in available_actions.iter() {
                        option { key: "{action_name}", value: "{action_name}", "{display_action(action_name)}" }
                    }
                }
            }
            if !is_current {
                p { role: "status", "Loading audit events…" }
            }
            if is_current {
                if let Some(message) = error() {
                    section { class: "audit-error", role: "alert",
                        p { "Could not load audit events: {message}" }
                        button {
                            r#type: "button",
                            disabled: is_loading,
                            onclick: move |_| {
                                if loading() { return; }
                                let mut state = state;
                                let query = AuditQuery {
                                    project_id: retry_project_id.clone(),
                                    namespace: namespace(),
                                    action: action(),
                                };
                                let token = state.active_token.peek().wrapping_add(1);
                                state.active_token.set(token);
                                fetch_page(query, state.retry_before.peek().clone(), token, state);
                            },
                            "Retry"
                        }
                    }
                }
                if events.read().is_empty() && is_loading {
                    p { role: "status", "Loading audit events…" }
                }
                if events.read().is_empty() && !is_loading && error().is_none() {
                    p { class: "muted", "No audit events match these filters." }
                }
                if !events.read().is_empty() {
                    section { class: "audit-events", aria_label: "Audit events",
                        ol {
                            for event in events.read().iter() {
                                li { key: "{event.id}", class: "audit-event",
                                    time { datetime: "{event.occurred_at}", "{dates::decision_time(&event.occurred_at)}" }
                                    span { class: "audit-event-actor", "{display_actor(event, &actors.read())}" }
                                    span { class: "audit-event-action", "{display_action(&event.action)}" }
                                    span { class: "audit-event-target", "{display_target(event.targets.as_deref())}" }
                                }
                            }
                        }
                    }
                }
            }
            if is_loading && !events.read().is_empty() {
                p { role: "status", "Loading more audit events…" }
            }
            if has_cursor && !is_loading && error().is_none() {
                button {
                    r#type: "button",
                    class: "audit-load-more",
                    onclick: move |_| {
                        if loading() { return; }
                        let Some(before) = cursor() else { return; };
                        let mut state = state;
                        let query = AuditQuery {
                            project_id: load_more_project_id.clone(),
                            namespace: namespace(),
                            action: action(),
                        };
                        let token = state.active_token.peek().wrapping_add(1);
                        state.active_token.set(token);
                        fetch_page(query, Some(before), token, state);
                    },
                    "Load more"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str) -> AuditEvent {
        AuditEvent {
            id: id.to_owned(),
            actor_id: "actor".to_owned(),
            actor_type: "human".to_owned(),
            action: "factory.board.created".to_owned(),
            targets: None,
            occurred_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn merging_a_page_keeps_order_and_drops_boundary_duplicates() {
        let mut accumulated = vec![event("one"), event("two")];
        let mut seen = HashSet::from(["one".to_owned(), "two".to_owned()]);
        merge_page(
            &mut accumulated,
            &mut seen,
            vec![event("two"), event("three"), event("three")],
        );
        assert_eq!(
            accumulated
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            ["one", "two", "three"]
        );
    }

    #[test]
    fn namespace_action_filter_values_match_the_server_vocabulary() {
        assert_eq!(
            namespace_actions(Some("board")),
            [
                "factory.board.created",
                "factory.board.updated",
                "factory.board.deleted",
                "factory.board.reset"
            ]
        );
        assert!(namespace_actions(Some("unknown")).is_empty());
    }

    #[test]
    fn changing_namespace_keeps_only_compatible_action_filters() {
        assert_eq!(
            compatible_action(Some("board"), Some("factory.board.created".to_owned())),
            Some("factory.board.created".to_owned())
        );
        assert_eq!(
            compatible_action(Some("board"), Some("factory.skill.created".to_owned())),
            None
        );
        assert_eq!(
            compatible_action(None, Some("factory.skill.created".to_owned())),
            Some("factory.skill.created".to_owned())
        );
    }

    #[test]
    fn unknown_actions_remain_unmodified_for_display() {
        assert_eq!(display_action("factory.board.created"), "board: created");
        assert_eq!(
            display_action("factory.unrecognized.action"),
            "factory.unrecognized.action"
        );
    }

    #[test]
    fn actor_profiles_render_names_and_automation_actors_get_readable_labels() {
        let event = event("event");
        let actors = std::collections::HashMap::from([(
            "actor".to_owned(),
            Actor {
                name: "Project Member".to_owned(),
            },
        )]);
        assert_eq!(display_actor(&event, &actors), "Project Member");
        let mut factory_event = event;
        factory_event.actor_id = "factory".to_owned();
        assert_eq!(display_actor(&factory_event, &actors), "Factory");
    }
}
