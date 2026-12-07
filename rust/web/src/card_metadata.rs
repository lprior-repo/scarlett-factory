//! Work item title and description editor.
//!
//! Reads the card with `GET /web/factory/projects/:id/work-items?workItemId=` and saves with
//! `PATCH /web/factory/work-items/:id` (`workItemUpdate`). The PATCH body carries only the fields
//! the user changed; `expectedRevision` is not part of that contract (the server strips it), and
//! the server applies plain field edits without a revision guard. The component therefore reads
//! the card's current revision right before each save and refuses to overwrite a card that moved
//! on the server, keeping the draft and offering an explicit reload.
//!
//! Integration with the Activity/feed stream: the project feed emits `feed` and `move` frames
//! (there is no work-item-specific frame). The parent bumps a counter from the feed's refresh
//! callback and passes it as `refresh`; the component re-reads the card when it changes. A clean
//! form adopts the server copy; a dirty form keeps the draft and shows a stale notice.
//! `on_saved` receives the new revision after a successful PATCH so the parent can refresh its
//! board or activity views.

use dioxus::prelude::*;
use gloo_net::http::{Request, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::card_timeline::{CardTimeline, StageEntry};
use crate::{ErrorNotice, api::ApiError};

const PROJECTS: &str = "/web/factory/projects";
const WORK_ITEMS: &str = "/web/factory/work-items";
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');
const MAX_TITLE_UNITS: usize = 500;
const MAX_DESCRIPTION_UNITS: usize = 8000;

fn encode(value: &str) -> impl std::fmt::Display + '_ {
    utf8_percent_encode(value, URI_COMPONENT)
}

/// The wire card fields this editor reads and writes.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Item {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub revision: u64,
    #[serde(rename = "stageHistory")]
    pub stage_history: Vec<StageEntry>,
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

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

/// Only changed fields are sent. A blank description is sent as `""` and stored as null.
#[derive(Serialize)]
struct Patch<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    if response.ok() {
        return Ok(response.json().await?);
    }
    let status = response.status();
    let message = response
        .json::<Failure>()
        .await
        .ok()
        .and_then(|failure| failure.message.or(failure.error));
    Err(ApiError::Http { status, message })
}

async fn load(project_id: &str, work_item_id: &str) -> Result<Item, ApiError> {
    let path = format!("{PROJECTS}/{}/work-items", encode(project_id));
    let response = Request::get(&path)
        .query([("workItemId", work_item_id)])
        .header("accept", "application/json")
        .send()
        .await?;
    let list: ItemList = decode(response).await?;
    list.work_items
        .into_iter()
        .find(|item| item.id == work_item_id)
        .ok_or(ApiError::Http {
            status: 404,
            message: Some("Work item not found".to_string()),
        })
}

async fn patch(work_item_id: &str, body: &Patch<'_>) -> Result<Item, ApiError> {
    let path = format!("{WORK_ITEMS}/{}", encode(work_item_id));
    let response = Request::patch(&path)
        .header("accept", "application/json")
        .json(body)?
        .send()
        .await?;
    let saved: ItemResponse = decode(response).await?;
    Ok(saved.work_item)
}

enum Saved {
    /// The server copy moved since the draft was taken; nothing was written.
    Stale(Item),
    Updated(Item),
}

/// Re-reads the card, refuses if its revision differs from the draft's, then PATCHes.
async fn save(
    project_id: &str,
    work_item_id: &str,
    revision: u64,
    title: Option<&str>,
    description: Option<&str>,
) -> Result<Saved, ApiError> {
    let fresh = load(project_id, work_item_id).await?;
    if fresh.revision != revision {
        return Ok(Saved::Stale(fresh));
    }
    patch(work_item_id, &Patch { title, description })
        .await
        .map(Saved::Updated)
}

/// Blank or whitespace-only descriptions normalize to `None`, matching the server.
fn normalize(description: &str) -> Option<String> {
    let trimmed = description.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

#[derive(Clone, PartialEq)]
enum Notice {
    Message(String),
    Error(String),
}

/// Draft state. `base` is the server copy the draft was taken from.
#[derive(Clone, Copy)]
struct Draft {
    base: Signal<Option<Item>>,
    title: Signal<String>,
    description: Signal<String>,
    stale: Signal<bool>,
}

impl Draft {
    fn is_dirty(self) -> bool {
        let base = self.base.read();
        let Some(base) = base.as_ref() else {
            return false;
        };
        self.title.read().trim() != base.title
            || normalize(&self.description.read()) != base.description
    }

    fn adopt(self, item: Item) {
        let mut base = self.base;
        let mut title = self.title;
        let mut description = self.description;
        let mut stale = self.stale;
        title.set(item.title.clone());
        description.set(item.description.clone().unwrap_or_default());
        stale.set(false);
        base.set(Some(item));
    }

    fn revert(self) {
        let base = self.base.peek().clone();
        if let Some(item) = base {
            let mut title = self.title;
            let mut description = self.description;
            title.set(item.title.clone());
            description.set(item.description.clone().unwrap_or_default());
        }
    }
}

/// Edits a work item's title and description.
///
/// `refresh` is a counter the parent bumps on feed frames; `on_saved` receives the new revision.
/// `on_item` receives each server copy the editor adopts (load, save, or a stale save's refresh).
#[component]
pub(super) fn CardMetadataEditor(
    project_id: String,
    work_item_id: String,
    refresh: u64,
    on_saved: EventHandler<u64>,
    on_item: EventHandler<Item>,
) -> Element {
    let draft = Draft {
        base: use_signal(|| None),
        title: use_signal(String::new),
        description: use_signal(String::new),
        stale: use_signal(|| false),
    };
    let mut latest = use_signal(|| None::<Item>);
    let mut notice = use_signal(|| None::<Notice>);
    let mut busy = use_signal(|| false);
    let loaded = use_resource(use_reactive!(
        |project_id, work_item_id, refresh| async move {
            let _ = refresh;
            load(&project_id, &work_item_id).await
        }
    ));

    // Adopt the server copy: take it when the draft is clean or the card changed identity;
    // otherwise keep the draft and mark it stale.
    use_effect(move || {
        let item = match &*loaded.read() {
            Some(Ok(item)) => item.clone(),
            _ => return,
        };
        latest.set(Some(item.clone()));
        on_item.call(item.clone());
        let adopted = draft
            .base
            .peek()
            .as_ref()
            .map(|base| (base.id.clone(), base.revision));
        let same_card = adopted.as_ref().is_some_and(|(id, _)| *id == item.id);
        // A slower feed read can finish after our save has adopted a newer copy.
        if same_card && adopted.is_some_and(|(_, revision)| revision >= item.revision) {
            return;
        }
        if same_card && draft.is_dirty() {
            let mut stale = draft.stale;
            stale.set(true);
        } else {
            draft.adopt(item);
        }
    });

    let submit = move |event: FormEvent| {
        event.prevent_default();
        if busy() || *draft.stale.peek() {
            return;
        }
        let Some(base) = draft.base.peek().clone() else {
            return;
        };
        let raw_title = draft.title.peek().clone();
        let raw_description = draft.description.peek().clone();
        if raw_title.trim().is_empty() {
            notice.set(Some(Notice::Error("Title is required".to_string())));
            return;
        }
        if utf16_len(&raw_title) > MAX_TITLE_UNITS {
            notice.set(Some(Notice::Error(format!(
                "Title must be at most {MAX_TITLE_UNITS} characters"
            ))));
            return;
        }
        if utf16_len(&raw_description) > MAX_DESCRIPTION_UNITS {
            notice.set(Some(Notice::Error(format!(
                "Description must be at most {MAX_DESCRIPTION_UNITS} characters"
            ))));
            return;
        }
        let title_patch = Some(raw_title.trim().to_string()).filter(|title| *title != base.title);
        let new_description = normalize(&raw_description);
        let description_patch =
            (new_description != base.description).then(|| new_description.unwrap_or_default());
        if title_patch.is_none() && description_patch.is_none() {
            notice.set(Some(Notice::Message("No changes to save".to_string())));
            return;
        }
        let project_id = project_id.clone();
        let work_item_id = work_item_id.clone();
        busy.set(true);
        notice.set(None);
        spawn(async move {
            match save(
                &project_id,
                &work_item_id,
                base.revision,
                title_patch.as_deref(),
                description_patch.as_deref(),
            )
            .await
            {
                Ok(Saved::Stale(fresh)) => {
                    on_item.call(fresh.clone());
                    latest.set(Some(fresh));
                    let mut stale = draft.stale;
                    stale.set(true);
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
    let ready = draft.base.read().is_some();
    if !ready {
        return match &*loaded.read() {
            Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
            _ => rsx! { p { role: "status", "Loading work item…" } },
        };
    }
    let dirty = draft.is_dirty();
    let stale = (draft.stale)();
    let revision = draft
        .base
        .read()
        .as_ref()
        .map(|item| item.revision)
        .unwrap_or_default();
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
    rsx! {
        form { class: "card-metadata", "data-testid": "card-metadata", onsubmit: submit,
            label { r#for: "card-title", "Title" }
            input { id: "card-title", name: "title", r#type: "text", value: "{title}", disabled: busy(),
                oninput: move |event| title.set(event.value()) }
            label { r#for: "card-description", "Description" }
            textarea { id: "card-description", name: "description", rows: 6, value: "{description}", disabled: busy(),
                oninput: move |event| description.set(event.value()) }
            p { class: "muted", "Revision {revision}" }
            if dirty { span { class: "dirty", "Unsaved changes" } }
            if stale {
                div { class: "warning", role: "alert",
                    p { "This work item changed on the server (now revision {server_revision}). Your edits are kept." }
                    button { r#type: "button", onclick: reload, "Load server version (discards edits)" }
                }
            }
            div { class: "card-metadata-actions",
                button { r#type: "submit", disabled: busy() || !dirty || stale, "Save" }
                button { r#type: "button", disabled: busy() || !dirty, onclick: move |_| draft.revert(), "Discard changes" }
            }
            if let Some(Notice::Message(message)) = notice() { p { role: "status", "{message}" } }
            if let Some(Notice::Error(message)) = notice() { ErrorNotice { message } }
        }
        CardTimeline { latest }
    }
}
