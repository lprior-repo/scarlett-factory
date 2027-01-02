#[path = "card_metadata_text.rs"]
mod text;

use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::{Deserialize, Serialize};

use crate::card_timeline::{CardTimeline, StageHistory};
use crate::{
    api::{ApiError, PROJECTS, decode, encode},
    shell::ErrorNotice,
};

const WORK_ITEMS: &str = "/web/factory/work-items";
const MAX_TITLE_UNITS: usize = 500;
const MAX_DESCRIPTION_UNITS: usize = 8000;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Item {
    pub id: String,
    #[serde(rename = "workItemId")]
    pub work_item_id: Option<String>,
    pub title: String,
    pub description: Option<String>,
    #[serde(default)]
    metadata: Option<ItemMetadata>,
    pub revision: u64,
    #[serde(rename = "workItem")]
    work: WorkRevision,
    #[serde(rename = "stageHistory")]
    pub stage_history: StageHistory,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ItemMetadata {
    objective_id: Option<String>,
    flow_item: Option<String>,
    plan_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WorkRevision {
    revision: u64,
}

impl Item {
    fn objective(&self) -> &str {
        self.metadata.as_ref().and_then(|m| m.objective_id.as_deref()).unwrap_or_default()
    }

    fn flow_item(&self) -> &str {
        self.metadata.as_ref().and_then(|m| m.flow_item.as_deref()).unwrap_or_default()
    }

    fn plan_type(&self) -> &str {
        self.metadata.as_ref().and_then(|m| m.plan_type.as_deref()).unwrap_or_default()
    }

    fn version(&self) -> (u64, u64) {
        (self.revision, self.work.revision)
    }
}

#[derive(Deserialize)]
struct ItemList {
    #[serde(rename = "workItems")]
    work_items: Vec<Item>,
}

#[derive(Deserialize)]
struct ItemResponse {
    #[serde(rename = "workItem")]
    work_item: Item,
}

#[derive(Serialize)]
struct Patch<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<serde_json::Value>,
}

pub(super) async fn load(project_id: &str, work_item_id: &str) -> Result<Item, ApiError> {
    let path = format!("{PROJECTS}/{}/work-items", encode(project_id));
    let response = Request::get(&path)
        .query([("workItemId", work_item_id)])
        .header("accept", "application/json")
        .send()
        .await?;
    let list: ItemList = decode(response).await?;
    list.work_items
        .into_iter()
        .find(|item| item.id == work_item_id || item.work_item_id.as_deref() == Some(work_item_id))
        .ok_or(ApiError::Http {
            status: 404,
            message: Some("Work item not found".to_string()),
        })
}

enum Saved {
    Stale(Item),
    Updated(Item),
}

async fn save(
    project_id: &str,
    work_item_id: &str,
    (revision, work): (u64, u64),
    title: Option<&str>,
    description: Option<&str>,
    objective: Option<&str>,
    flow_item: Option<&str>,
    plan_type: Option<&str>,
) -> Result<Saved, ApiError> {
    let mut metadata = serde_json::Map::new();
    for (key, value) in [("objectiveId", objective), ("flowItem", flow_item), ("planType", plan_type)] {
        if let Some(value) = value {
            metadata.insert(key.to_owned(), if value.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(value.to_owned()) });
        }
    }
    let path = format!("{WORK_ITEMS}/{}", encode(work_item_id));
    let response = Request::patch(&path)
        .header("accept", "application/json")
        .header("x-factory-revision", &format!("{revision}:{work}"))
        .json(&Patch { title, description, metadata: (!metadata.is_empty()).then_some(serde_json::Value::Object(metadata)) })?
        .send()
        .await?;
    if response.status() == 409 {
        return load(project_id, work_item_id).await.map(Saved::Stale);
    }
    let saved: ItemResponse = decode(response).await?;
    Ok(Saved::Updated(saved.work_item))
}

async fn delete_work_item(work_item_id: &str) -> Result<(), ApiError> {
    let path = format!("{WORK_ITEMS}/{}", encode(work_item_id));
    let response = Request::delete(&path)
        .header("accept", "application/json")
        .send()
        .await?;
    if response.ok() {
        Ok(())
    } else {
        decode::<ItemResponse>(response).await.map(drop)
    }
}

pub(super) fn validate(title: &str, description: &str) -> Result<(), String> {
    if text::trim(title).is_empty() {
        return Err("Title is required".into());
    }
    if title.chars().count() > MAX_TITLE_UNITS {
        return Err(format!(
            "Title must be at most {MAX_TITLE_UNITS} characters"
        ));
    }
    if description.chars().count() > MAX_DESCRIPTION_UNITS {
        return Err(format!(
            "Description must be at most {MAX_DESCRIPTION_UNITS} characters"
        ));
    }
    Ok(())
}

pub(super) struct PendingEdit {
    base: Item,
    title: String,
    description: String,
    objective: String,
    flow_item: String,
    plan_type: String,
}

pub(super) type Drafts = std::collections::HashMap<(String, String), PendingEdit>;

#[derive(Clone, PartialEq)]
enum Notice {
    Message(String),
    Error(String),
}

#[derive(Clone, Copy)]
struct Draft {
    base: Signal<Option<Item>>,
    title: Signal<String>,
    description: Signal<String>,
    objective: Signal<String>,
    flow_item: Signal<String>,
    plan_type: Signal<String>,
}

impl Draft {
    fn is_dirty(self) -> bool {
        let base = self.base.read();
        let Some(base) = base.as_ref() else {
            return false;
        };
        text::trim(&self.title.read()) != base.title
            || text::normalize_description(&self.description.read()) != base.description
            || self.objective.read().trim() != base.objective()
            || self.flow_item.read().as_str() != base.flow_item()
            || self.plan_type.read().as_str() != base.plan_type()
    }

    fn adopt(mut self, item: Item) {
        self.title.set(item.title.clone());
        self.description
            .set(item.description.clone().unwrap_or_default());
        self.objective.set(item.objective().to_owned());
        self.flow_item.set(item.flow_item().to_owned());
        self.plan_type.set(item.plan_type().to_owned());
        self.base.set(Some(item));
    }
}

#[component]
pub(super) fn CardMetadataEditor(
    project_id: String,
    work_item_id: String,
    refresh: u64,
    on_saved: EventHandler<u64>,
    on_item: EventHandler<Item>,
    on_deleted: EventHandler<()>,
) -> Element {
    let mut draft = Draft {
        base: use_signal(|| None),
        title: use_signal(String::new),
        description: use_signal(String::new),
        objective: use_signal(String::new),
        flow_item: use_signal(String::new),
        plan_type: use_signal(String::new),
    };
    let goals = use_resource(use_reactive!(|project_id| async move {
        let path = format!("{PROJECTS}/{}/goals", encode(&project_id));
        crate::api::get::<scarlett_core::goals::GoalsReport>(&path).await
    }));
    let mut latest = use_signal(|| None::<Item>);
    let stale = use_memo(move || {
        draft.base.read().as_ref().map(Item::version) != latest.read().as_ref().map(Item::version)
    });
    let mut notice = use_signal(|| None::<Notice>);
    let mut busy = use_signal(|| false);
    let mut confirming_delete = use_signal(|| false);
    let mut drafts = use_context::<Signal<Drafts>>();
    let key = (project_id.clone(), work_item_id.clone());
    let restore_key = key.clone();
    use_drop(move || {
        if draft.is_dirty()
            && let Some(base) = draft.base.peek().as_ref()
        {
            drafts.write().insert(
                key,
                PendingEdit {
                    base: base.clone(),
                    title: draft.title.peek().clone(),
                    description: draft.description.peek().clone(),
                    objective: draft.objective.peek().clone(),
                    flow_item: draft.flow_item.peek().clone(),
                    plan_type: draft.plan_type.peek().clone(),
                },
            );
        }
    });
    let loaded = use_resource(use_reactive!(
        |project_id, work_item_id, refresh| async move {
            let _ = refresh;
            load(&project_id, &work_item_id).await
        }
    ));
    let save_project_id = project_id.clone();
    let save_work_item_id = work_item_id.clone();

    use_effect(move || {
        let item = match &*loaded.read() {
            Some(Ok(item)) => item.clone(),
            _ => return,
        };
        let current = latest.peek().as_ref().map(Item::version);
        if current.is_some_and(|version| version >= item.version()) {
            return;
        }
        latest.set(Some(item.clone()));
        on_item.call(item.clone());
        notice.set(None);
        if current.is_none()
            && let Some(saved) = drafts.write().remove(&restore_key)
        {
            draft.base.set(Some(saved.base));
            draft.title.set(saved.title);
            draft.description.set(saved.description);
            draft.objective.set(saved.objective);
            draft.flow_item.set(saved.flow_item);
            draft.plan_type.set(saved.plan_type);
        } else if !draft.is_dirty() {
            draft.adopt(item);
        }
    });

    let submit_project_id = save_project_id.clone();
    let submit_work_item_id = save_work_item_id.clone();
    let submit = move |event: FormEvent| {
        event.prevent_default();
        if busy() || stale() {
            return;
        }
        let Some(base) = draft.base.peek().clone() else {
            return;
        };
        let raw_title = draft.title.peek().clone();
        let raw_description = draft.description.peek().clone();
        if let Err(message) = validate(&raw_title, &raw_description) {
            notice.set(Some(Notice::Error(message)));
            return;
        }
        let title_patch =
            Some(text::trim(&raw_title).to_string()).filter(|title| *title != base.title);
        let new_description = text::normalize_description(&raw_description);
        let description_patch =
            (new_description != base.description).then(|| new_description.unwrap_or_default());
        let objective = draft.objective.peek().trim().to_owned();
        if objective.chars().count() > 256 {
            notice.set(Some(Notice::Error("Goal ID must be at most 256 characters".to_string())));
            return;
        }
        let objective_patch = (objective != base.objective()).then_some(objective);
        let flow = draft.flow_item.peek().clone();
        let plan = draft.plan_type.peek().clone();
        let flow_patch = (flow != base.flow_item()).then_some(flow);
        let plan_patch = (plan != base.plan_type()).then_some(plan);
        if title_patch.is_none() && description_patch.is_none() && objective_patch.is_none() && flow_patch.is_none() && plan_patch.is_none() {
            notice.set(Some(Notice::Message("No changes to save".to_string())));
            return;
        }
        let project_id = submit_project_id.clone();
        let work_item_id = submit_work_item_id.clone();
        busy.set(true);
        notice.set(None);
        spawn(async move {
            match save(
                &project_id,
                &work_item_id,
                base.version(),
                title_patch.as_deref(),
                description_patch.as_deref(),
                objective_patch.as_deref(),
                flow_patch.as_deref(),
                plan_patch.as_deref(),
            )
            .await
            {
                Ok(Saved::Stale(fresh)) => {
                    on_item.call(fresh.clone());
                    latest.set(Some(fresh));
                }
                Ok(Saved::Updated(item)) => {
                    let revision = item.revision;
                    on_item.call(item.clone());
                    latest.set(Some(item.clone()));
                    draft.adopt(item);
                    notice.set(Some(Notice::Message("Saved".to_string())));
                    on_saved.call(revision);
                }
                Err(error) => notice.set(Some(Notice::Error(error.to_string()))),
            }
            busy.set(false);
        });
    };

    let mut title = draft.title;
    let mut description = draft.description;
    let mut objective = draft.objective;
    let mut flow_item = draft.flow_item;
    let mut plan_type = draft.plan_type;
    let Some(revision) = draft.base.read().as_ref().map(|item| item.revision) else {
        return match &*loaded.read() {
            Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
            _ => rsx! { p { role: "status", "Loading work item…" } },
        };
    };
    let dirty = draft.is_dirty();
    let stale = stale();
    let server_revision = latest
        .read()
        .as_ref()
        .map(|item| item.revision)
        .unwrap_or(revision);
    let reload = move |_| {
        if let Some(item) = latest.peek().clone() {
            draft.adopt(item);
            notice.set(None);
        }
    };
    let review = move |_| {
        let base = draft.base.peek().clone();
        if let (Some(base), Some(server)) = (base, latest.peek().clone()) {
            if text::trim(&title.peek()) == base.title {
                title.set(server.title.clone());
            }
            if text::normalize_description(&description.peek()) == base.description {
                description.set(server.description.clone().unwrap_or_default());
            }
            if objective.peek().trim() == base.objective() {
                objective.set(server.objective().to_owned());
            }
            if flow_item.peek().as_str() == base.flow_item() {
                flow_item.set(server.flow_item().to_owned());
            }
            if plan_type.peek().as_str() == base.plan_type() {
                plan_type.set(server.plan_type().to_owned());
            }
            draft.base.set(Some(server));
            notice.set(None);
        }
    };
    let delete_project_id = save_project_id.clone();
    let delete_work_item_id = save_work_item_id.clone();
    let delete_title = latest
        .read()
        .as_ref()
        .map(|item| item.title.clone())
        .unwrap_or_else(|| "work item".to_string());
    let confirm_delete = move |_| {
        if busy() {
            return;
        }
        let project_id = delete_project_id.clone();
        let work_item_id = delete_work_item_id.clone();
        busy.set(true);
        notice.set(None);
        spawn(async move {
            match delete_work_item(&work_item_id).await {
                Ok(()) => {
                    drafts.write().remove(&(project_id, work_item_id));
                    draft.base.set(None);
                    on_deleted.call(());
                }
                Err(error) => {
                    busy.set(false);
                    notice.set(Some(Notice::Error(error.to_string())));
                }
            }
        });
    };
    rsx! {
        form { class: "card-metadata", "data-testid": "card-metadata", onsubmit: submit,
            oninput: move |_| notice.set(None),
            label { r#for: "card-title", "Title" }
            input { id: "card-title", name: "title", r#type: "text", value: "{title}", disabled: busy(),
                oninput: move |event| title.set(event.value()) }
            label { r#for: "card-description", "Description" }
            textarea { id: "card-description", name: "description", rows: 6, value: "{description}", disabled: busy(),
                oninput: move |event| description.set(event.value()) }
            label { r#for: "card-objective", "Goal" }
            select { id: "card-objective", name: "objective", value: "{objective}", disabled: busy() || !matches!(&*goals.read(), Some(Ok(_))),
                onchange: move |event| objective.set(event.value()),
                option { value: "", "No goal" }
                if let Some(Ok(report)) = &*goals.read() {
                    for goal in &report.goals {
                        option { key: "{goal.id}", value: "{goal.id}", "{goal.title}" }
                    }
                }
            }
            if let Some(Err(error)) = &*goals.read() {
                p { role: "alert", "Goals unavailable: {error}" }
            }
            label { r#for: "card-flow-item", "Work type" }
            select { id: "card-flow-item", value: "{flow_item}", disabled: busy(), onchange: move |event| flow_item.set(event.value()),
                option { value: "", "Not classified" }
                option { value: "feature", "Feature" }
                option { value: "defect", "Defect" }
                option { value: "risk", "Risk" }
                option { value: "debt", "Debt" }
                option { value: "improvement", "Improvement" }
            }
            label { r#for: "card-plan-type", "Planning" }
            select { id: "card-plan-type", value: "{plan_type}", disabled: busy(), onchange: move |event| plan_type.set(event.value()),
                option { value: "", "Not classified" }
                option { value: "planned", "Planned" }
                option { value: "unplanned", "Unplanned" }
            }
            p { class: "muted", "Revision {revision}" }
            if dirty { span { class: "dirty", "Unsaved changes" } }
            if stale {
                div { class: "warning", role: "alert",
                    p { "This work item changed on the server (now revision {server_revision}). Your edits are kept." }
                    if let Some(server) = latest.read().as_ref() {
                        p { "Server title: {server.title}" }
                        p { class: "description", "Server description: ", {server.description.as_deref().unwrap_or_default()} }
                    }
                    crate::ui::Actions {
                        button { r#type: "button", onclick: review, "Review my edits on latest version" }
                        button { r#type: "button", onclick: reload, "Load server version (discards edits)" }
                    }
                }
            }
            div { class: "card-metadata-actions",
                crate::ui::Button { primary: true, submit: true, disabled: busy() || !dirty || stale, "Save" }
                button { r#type: "button", disabled: busy() || !dirty, onclick: reload, "Discard changes" }
                button { r#type: "button", "data-testid": "card-delete", disabled: busy(), onclick: move |_| confirming_delete.set(true), "Delete work item" }
            }
            if confirming_delete() {
                section { class: "card-delete-confirm", "data-testid": "card-delete-confirm", role: "alertdialog", "aria-labelledby": "card-delete-title", "aria-describedby": "card-delete-description",
                    h2 { id: "card-delete-title", "Delete {delete_title}?" }
                    p { id: "card-delete-description", "This removes the card, its source links, and its subscriptions. Child cards are unlinked. Linked sessions, runs, and worktrees are not deleted." }
                    crate::ui::Actions {
                        button { r#type: "button", autofocus: true, "data-testid": "card-delete-cancel", disabled: busy(), onclick: move |_| confirming_delete.set(false), "Cancel" }
                        button { class: "danger", r#type: "button", "data-testid": "card-delete-submit", disabled: busy(), onclick: confirm_delete, "Confirm deletion" }
                    }
                }
            }
            if let Some(Notice::Message(message)) = notice() { p { role: "status", "{message}" } }
            if let Some(Notice::Error(message)) = notice() { ErrorNotice { message } }
        }
        CardTimeline { latest }
    }
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn create_and_edit_share_code_point_limits() {
        assert_eq!(validate(" \u{feff}\t", ""), Err("Title is required".into()));
        assert_eq!(validate(&"🚀".repeat(500), &"a".repeat(8000)), Ok(()));
        assert_eq!(
            validate(&"🚀".repeat(501), ""),
            Err("Title must be at most 500 characters".into())
        );
        assert_eq!(
            validate("a", &"b".repeat(8001)),
            Err("Description must be at most 8000 characters".into())
        );
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use serde_json::{from_value, json};
    fn item() -> serde_json::Value {
        json!({
            "id":"card", "title":"Displayed title", "description":"Text",
            "revision":4, "workItem":{"revision":5},
            "stageHistory":[
                {"stage":"A","enteredAt":"t1","by":"user","exitedAt":"t2"},
                {}, 42,
                {"stage":"B","enteredAt":"t3","by":"user"},
                {"stage":7,"enteredAt":"t4","by":"user"},
                ["C","t5",null,"user",null]
            ]
        })
    }
    #[test]
    fn mixed_history_retains_metadata_and_valid_rows() -> Result<(), serde_json::Error> {
        let list: ItemList = from_value(json!({"workItems":[item()]}))?;
        let single: ItemResponse = from_value(json!({"workItem":item()}))?;
        assert_eq!(list.work_items.as_slice(), &[single.work_item.clone()]);
        let result = single.work_item;
        assert_eq!(result.title, "Displayed title");
        assert_eq!(result.version(), (4, 5));
        assert_eq!(result.stage_history.omitted, 4);
        assert_eq!(
            result
                .stage_history
                .entries
                .iter()
                .map(|e| e.stage.as_str())
                .collect::<Vec<_>>(),
            ["A", "B"]
        );
        Ok(())
    }
    #[test]
    fn keeps_outer_metadata_and_history_container_strict() {
        for bad in [json!(null), json!({}), json!("bad")] {
            let mut value = item();
            value["stageHistory"] = bad;
            assert!(from_value::<Item>(value).is_err());
        }
        let mut missing = item();
        if let Some(object) = missing.as_object_mut() {
            object.remove("stageHistory");
        }
        assert!(from_value::<Item>(missing).is_err());
        let mut bad_title = item();
        bad_title["title"] = json!(7);
        assert!(from_value::<Item>(bad_title).is_err());
        let mut bad_revision = item();
        bad_revision["workItem"]["revision"] = json!("5");
        assert!(from_value::<Item>(bad_revision).is_err());
    }
    #[test]
    fn empty_and_entirely_invalid_are_distinct() -> Result<(), serde_json::Error> {
        let empty: StageHistory = from_value(json!([]))?;
        let invalid: StageHistory = from_value(json!([{}, null]))?;
        assert!(empty.entries.is_empty());
        assert!(invalid.entries.is_empty());
        assert_eq!(empty.omitted, 0);
        assert_eq!(invalid.omitted, 2);
        Ok(())
    }
}
