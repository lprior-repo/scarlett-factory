use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{self, ApiError, PROJECTS, encode};
use crate::shell::ErrorNotice;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Hold {
    work_item_id: String,
    lane: String,
    tier: String,
    period: String,
    unit_kind: String,
    units_needed: i64,
    units_free: i64,
    reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Capacity {
    holds: Vec<Hold>,
    deferrals: Vec<Deferral>,
    can_manage: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Deferral {
    work_item_id: String,
    reason: String,
    until_date: Option<String>,
}

async fn load(project: String, item: Option<String>, alternate: Option<String>) -> Result<Capacity, ApiError> {
    let path = format!("{PROJECTS}/{}/capacity-holds", encode(&project));
    let filters = item.as_ref().map_or_else(String::new, |id| format!("?item={}", encode(id)));
    let mut snapshot = api::get_project::<Capacity>(&format!("{path}{filters}"), &project).await?;
    if let Some(other) = alternate.filter(|other| Some(other) != item.as_ref()) {
        if snapshot.holds.is_empty() {
            snapshot.holds = api::get_project::<Capacity>(&format!("{path}?item={}", encode(&other)), &project).await?.holds;
        }
    }
    if let Some(item) = item {
        snapshot.deferrals.retain(|row| row.work_item_id == item);
    }
    Ok(snapshot)
}

#[component]
pub(crate) fn CapacityPanel(
    project_id: String,
    #[props(default)] item: Option<String>,
    #[props(default)] alternate_item: Option<String>,
    #[props(default)] revision: u64,
) -> Element {
    let project = project_id.clone();
    let mut resource = use_resource(use_reactive!(|(project, item, alternate_item, revision)| async move {
        let _ = revision;
        load(project, item, alternate_item).await
    }));
    let state = resource.read();
    match &*state {
        Some(Ok(snapshot)) if !snapshot.holds.is_empty() || !snapshot.deferrals.is_empty() => rsx! {
            CapacityRows { project_id, snapshot: snapshot.clone(), refresh: move |_| resource.restart() }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Capacity holds unavailable: {error}") } },
        _ => rsx! {},
    }
}

#[component]
fn CapacityRows(project_id: String, snapshot: Capacity, refresh: EventHandler<()>) -> Element {
    rsx! {
        section { aria_label: "Lane capacity and planning deferrals",
            h3 { "Lane capacity and planning deferrals" }
            ul {
                for hold in &snapshot.holds {
                    li { key: "hold:{hold.work_item_id}",
                        HoldRow {
                            project_id: project_id.clone(), hold: hold.clone(), refresh,
                            can_manage: snapshot.can_manage,
                            deferred: snapshot.deferrals.iter().any(|row| row.work_item_id == hold.work_item_id),
                        }
                    }
                }
                for row in &snapshot.deferrals {
                    li { key: "defer:{row.work_item_id}",
                        p { "{row.work_item_id} — Deferred: {row.reason}" }
                        if let Some(until) = &row.until_date {
                            p { "Eligible again on {until} UTC" }
                        }
                        if snapshot.can_manage {
                            Resume { url: item_action(&project_id, &row.work_item_id, "resume"), project_id: project_id.clone(), refresh }
                        }
                    }
                }
            }
        }
    }
}

fn units_label(hold: &Hold) -> &'static str {
    if hold.unit_kind == "items" { "items" } else { "size units" }
}

fn hold_reason(hold: &Hold) -> String {
    let label = units_label(hold);
    match hold.reason.as_str() {
        "capacity" => format!("Lane capacity hold: {} needed, {} free ({label}).", hold.units_needed, hold.units_free),
        "missing_lane" => "Lane capacity hold: no lane is assigned.".to_owned(),
        "missing_size" => "Lane capacity hold: no work size is assigned.".to_owned(),
        "unknown_size" => "Lane capacity hold: the work size is not recognized.".to_owned(),
        reason => format!("Lane capacity hold: {reason}."),
    }
}

fn item_action(project: &str, item: &str, action: &str) -> String {
    format!("{PROJECTS}/{}/work-items/{}/planning-{action}", encode(project), encode(item))
}

#[component]
fn HoldRow(project_id: String, hold: Hold, can_manage: bool, deferred: bool, refresh: EventHandler<()>) -> Element {
    let reason = hold_reason(&hold);
    rsx! {
        p { "{hold.work_item_id} — {hold.lane} / {hold.tier} / {hold.period}" }
        p { "{reason}" }
        if can_manage && !deferred {
            details {
                summary { "Defer work item" }
                ActionForm { url: item_action(&project_id, &hold.work_item_id, "defer"), project_id: project_id.clone(), refresh }
            }
            if hold.reason == "capacity" {
                details {
                    summary { "Grant extra {units_label(&hold)}" }
                    ActionForm { url: format!("{PROJECTS}/{}/capacity-grants", encode(&project_id)), project_id, hold, refresh }
                }
            }
        }
    }
}

#[derive(Clone, Default)]
enum ActionState {
    #[default]
    Ready,
    Sending,
    Error(String),
    Saved,
}

#[component]
fn Resume(url: String, project_id: String, refresh: EventHandler<()>) -> Element {
    let mut state = use_signal(ActionState::default);
    rsx! {
        button { r#type: "button", disabled: matches!(*state.read(), ActionState::Sending),
            onclick: move |_| {
                let url = url.clone();
                state.set(ActionState::Sending);
                let project_id = project_id.clone();
                spawn(async move { finish(&mut state, api::post_bare_for_project(&url, Some(&project_id)).await, refresh); });
            }, "Resume work item"
        }
        ActionStatus { state }
    }
}

async fn submit(url: &str, project: &str, data: &Value, key: Option<&str>) -> Result<Value, ApiError> {
    if let Some(key) = key {
        let response = Request::post(url).header("accept", "application/json")
            .header("x-scarlett-project", project).header("idempotency-key", key).json(data)?.send().await?;
        api::decode(response).await
    } else {
        api::post_project(url, project, data).await
    }
}

fn finish(state: &mut Signal<ActionState>, result: Result<Value, ApiError>, refresh: EventHandler<()>) {
    match result {
        Ok(_) => { state.set(ActionState::Saved); refresh.call(()); }
        Err(error) => state.set(ActionState::Error(error.to_string())),
    }
}

#[component]
fn ActionStatus(state: Signal<ActionState>) -> Element {
    match &*state.read() {
        ActionState::Error(message) => rsx! { ErrorNotice { message: message.clone() } },
        ActionState::Saved => rsx! { p { role: "status", "Saved" } },
        _ => rsx! {},
    }
}

#[component]
fn ActionForm(url: String, project_id: String, #[props(default)] hold: Option<Hold>, refresh: EventHandler<()>) -> Element {
    let mut state = use_signal(ActionState::default);
    let mut retry = use_signal(|| None::<(Value, String)>);
    let grant = hold.is_some();
    rsx! {
        form {
            onsubmit: move |event| {
                event.prevent_default();
                let values = event.values();
                let value = |name: &str| values.iter().find_map(|(key, field)| match field {
                    dioxus::html::FormValue::Text(text) if key == name => Some(text.as_str()),
                    _ => None,
                }).unwrap_or_default();
                let reason = value("reason");
                let (data, key) = if let Some(hold) = &hold {
                    let Some(units) = value("units").parse::<i64>().ok().filter(|n| (1..=10_000).contains(n)) else {
                        state.set(ActionState::Error("Enter a whole number from 1 to 10000.".into()));
                        return;
                    };
                    let data = json!({"lane": hold.lane, "tier": hold.tier, "period": hold.period,
                        "unitKind": hold.unit_kind, "units": units, "reason": reason});
                    let prior = retry.read().as_ref().filter(|(prior, _)| prior == &data).map(|(_, key)| key.clone());
                    let key = match prior.map_or_else(api::automation_request_id, Ok) {
                        Ok(key) => key,
                        Err(error) => { state.set(ActionState::Error(error.to_string())); return; }
                    };
                    retry.set(Some((data.clone(), key.clone())));
                    (data, Some(key))
                } else {
                    let date = value("untilDate");
                    (json!({"reason": reason, "untilDate": (!date.is_empty()).then_some(date)}), None)
                };
                let url = url.clone();
                state.set(ActionState::Sending);
                let project_id = project_id.clone();
                spawn(async move { finish(&mut state, submit(&url, &project_id, &data, key.as_deref()).await, refresh); });
            },
            if grant {
                label { "Additional capacity" input { name: "units", r#type: "number", min: "1", max: "10000", required: true } }
            } else {
                label { "Defer until (optional, UTC)" input { name: "untilDate", r#type: "date" } }
            }
            label { "Reason" input { name: "reason", maxlength: "2048", required: true } }
            button { r#type: "submit", disabled: matches!(*state.read(), ActionState::Sending | ActionState::Saved),
                if grant { "Grant capacity" } else { "Defer" }
            }
        }
        ActionStatus { state }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(can_manage: bool) -> Element {
        let snapshot = Capacity { can_manage, holds: vec![Hold {
            work_item_id: "planned-item".to_owned(), lane: "work".to_owned(), tier: "fast".to_owned(),
            period: "2027-01-01".to_owned(), unit_kind: "items".to_owned(), units_needed: 1,
            units_free: 0, reason: "capacity".to_owned(),
        }], ..Default::default() };
        rsx! { CapacityRows { project_id: "project".to_owned(), snapshot, refresh: move |_| {} } }
    }

    fn render(can_manage: bool) -> String {
        let mut dom = VirtualDom::new_with_props(fixture, can_manage);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn probation_reason_is_visible_but_actions_are_owner_only() {
        let viewer = render(false);
        assert!(viewer.contains("Lane capacity hold: 1 needed, 0 free (items)."));
        assert!(!viewer.contains("Defer work item"));
        assert!(!viewer.contains("Grant extra items"));
        let owner = render(true);
        assert!(owner.contains("Defer work item"));
        assert!(owner.contains("Grant extra items"));
    }
}
