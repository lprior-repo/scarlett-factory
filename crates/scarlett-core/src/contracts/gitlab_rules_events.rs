use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::board_engine::board_events::{UpdateEvent, list_change, update_event_facts};

/// What a GitLab delivery says was edited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Delivery {
    pub edited: bool,
    pub note_edited: bool,
}

#[derive(Deserialize)]
struct ActivityContext<'a> {
    event: &'a str,
    /// Required: a delivery with no card is not activity on one.
    #[serde(rename = "item")]
    _item: Map<String, Value>,
    #[serde(borrow)]
    actor: Actor<'a>,
    #[serde(borrow)]
    ingress: Ingress<'a>,
    #[serde(borrow)]
    repository: Repository<'a>,
    #[serde(borrow)]
    issue: Issue<'a>,
    #[serde(borrow, default)]
    note: Option<Note<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Actor<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(default)]
    factory_authored: bool,
    #[serde(default)]
    username: Option<&'a str>,
    #[serde(default)]
    trusted: Option<bool>,
}

#[derive(Deserialize)]
struct Ingress<'a> {
    id: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository<'a> {
    full_name: &'a str,
}

#[derive(Deserialize)]
struct Issue<'a> {
    number: u64,
    url: &'a str,
}

#[derive(Deserialize)]
struct Note<'a> {
    #[serde(default)]
    url: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActivitySignal<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    idempotency_key: String,
    event: &'static str,
    reference: String,
    url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a str>,
    author_trusted: Option<bool>,
    idle_behavior: &'static str,
}

/// The decision that keeps a card's session informed of a comment or an edit.
pub fn activity_signal_for(context: &Value, delivery: Delivery) -> Option<Value> {
    let context = ActivityContext::deserialize(context).ok()?;
    let event = match context.event {
        "issueCommented" if !delivery.note_edited => "work_item.commented",
        "issueUpdated" if delivery.edited => "work_item.edited",
        _ => return None,
    };
    let actor = context.actor;
    if actor.kind != "gitlab" || actor.factory_authored {
        return None;
    }
    let note_url = context
        .note
        .and_then(|note| note.url)
        .filter(|_| event == "work_item.commented");
    serde_json::to_value(ActivitySignal {
        kind: "signalActivity",
        idempotency_key: format!("{}:activity", context.ingress.id),
        event,
        reference: format!("{}#{}", context.repository.full_name, context.issue.number),
        url: note_url.unwrap_or(context.issue.url),
        author: actor.username.filter(|username| !username.is_empty()),
        author_trusted: actor.trusted,
        idle_behavior: "persist",
    })
    .ok()
}

/// One side-by-side list from a GitLab `changes` block.
#[derive(Deserialize)]
struct ListDelta<T> {
    previous: Option<Vec<T>>,
    current: Option<Vec<T>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Label {
    Name(String),
    Titled {
        title: Option<String>,
        name: Option<String>,
    },
}

impl Label {
    fn into_name(self) -> Option<String> {
        match self {
            Self::Name(name) => Some(name),
            Self::Titled { title, name } => title.filter(|title| !title.is_empty()).or(name),
        }
        .filter(|name| !name.is_empty())
    }
}

#[derive(Deserialize)]
struct Assignee {
    username: Option<String>,
}

impl Assignee {
    fn into_name(self) -> Option<String> {
        self.username.filter(|username| !username.is_empty())
    }
}

fn delta<'a, T: Deserialize<'a>>(changes: Option<&'a Value>, key: &str) -> Option<ListDelta<T>> {
    ListDelta::deserialize(changes?.get(key)?).ok()
}

fn names<T>(entries: Option<Vec<T>>, name: fn(T) -> Option<String>) -> Vec<String> {
    entries.into_iter().flatten().filter_map(name).collect()
}

/// The board event for an issue or merge request whose labels or assignees changed.
pub fn update_event_for(event: &str, changes: Option<&Value>) -> Option<UpdateEvent> {
    let kind = match event {
        "issueUpdated" => "work_item.updated",
        "mergeRequestUpdated" => "pull_request.updated",
        _ => return None,
    };
    let labels = delta::<Label>(changes, "labels").map(|delta| {
        list_change(
            &names(delta.previous, Label::into_name),
            &names(delta.current, Label::into_name),
        )
    });
    let assignees = delta::<Assignee>(changes, "assignees").map(|delta| {
        list_change(
            &names(delta.previous, Assignee::into_name),
            &names(delta.current, Assignee::into_name),
        )
    });
    update_event_facts(kind, labels, assignees)
}

#[cfg(test)]
mod tests {
    use super::{Delivery, activity_signal_for, update_event_for};
    use crate::board_engine::board_events::{Change, UpdateEvent};
    use serde_json::json;

    fn activity_context(event: &str) -> serde_json::Value {
        json!({
            "event": event,
            "item": {},
            "actor": {"type": "gitlab", "username": "maintainer", "trusted": true, "factoryAuthored": false},
            "ingress": {"id": "delivery-7"},
            "repository": {"fullName": "team/project"},
            "issue": {"number": 12, "url": "https://gitlab.example/team/project/-/issues/12"},
            "note": {"url": "https://gitlab.example/team/project/-/issues/12#note_8"}
        })
    }

    const COMMENT: Delivery = Delivery {
        edited: false,
        note_edited: false,
    };
    const EDIT: Delivery = Delivery {
        edited: true,
        note_edited: false,
    };
    const NOTE_EDIT: Delivery = Delivery {
        edited: false,
        note_edited: true,
    };

    fn change(added: &[&str]) -> Change {
        Change {
            added: added.iter().map(|name| (*name).to_owned()).collect(),
            removed: Vec::new(),
        }
    }

    #[test]
    fn activity_signal_selects_comment_url_and_keeps_persistent_signal_fields() {
        let signal = activity_signal_for(
            &activity_context("issueCommented"),
            COMMENT,
        );
        assert_eq!(
            signal,
            Some(json!({
                "type": "signalActivity",
                "idempotencyKey": "delivery-7:activity",
                "event": "work_item.commented",
                "reference": "team/project#12",
                "url": "https://gitlab.example/team/project/-/issues/12#note_8",
                "author": "maintainer",
                "authorTrusted": true,
                "idleBehavior": "persist"
            }))
        );
    }

    #[test]
    fn activity_signal_obeys_edit_and_eligibility_ordering() {
        assert_eq!(
            activity_signal_for(&activity_context("issueCommented"), NOTE_EDIT),
            None
        );
        assert_eq!(
            activity_signal_for(&activity_context("issueUpdated"), EDIT)
                .and_then(|v| v.get("event").cloned()),
            Some(json!("work_item.edited"))
        );
        assert_eq!(
            activity_signal_for(&activity_context("issueUpdated"), COMMENT),
            None
        );
        let mut missing_item = activity_context("issueCommented");
        if let Some(context) = missing_item.as_object_mut() {
            let removed = context.remove("item");
            assert!(removed.is_some());
        }
        assert_eq!(activity_signal_for(&missing_item, COMMENT), None);
        let mut factory_actor = activity_context("issueCommented");
        factory_actor["actor"]["factoryAuthored"] = json!(true);
        assert_eq!(activity_signal_for(&factory_actor, COMMENT), None);
    }

    #[test]
    fn update_events_ignore_unchanged_and_managed_labels_but_keep_real_changes() {
        let changes = json!({
            "labels": {
                "previous": [{"title": "Keep", "color": "red"}, {"name": "status: needs approval"}],
                "current": [{"title": "KEEP", "color": "blue"}, {"title": "New"}, {"title": "STATUS: AUTO-TRIAGED"}]
            },
            "assignees": {
                "previous": [{"username": "Alice"}],
                "current": [{"username": "ALICE"}, {"username": "Bob"}]
            }
        });
        assert_eq!(
            update_event_for("issueUpdated", Some(&changes)),
            Some(UpdateEvent {
                kind: "work_item.updated".to_owned(),
                labels: Some(change(&["New"])),
                assignees: Some(change(&["Bob"])),
                ..UpdateEvent::default()
            })
        );
        let unchanged = json!({"labels": {"previous": ["status: needs approval"], "current": ["STATUS: NEEDS APPROVAL"]}});
        assert_eq!(update_event_for("issueUpdated", Some(&unchanged)), None);
    }

    #[test]
    fn update_event_type_depends_on_hook_and_absent_change_suppresses_it() {
        let changes = json!({"assignees": {"previous": [], "current": [{"username": "new"}]}});
        assert_eq!(
            update_event_for("mergeRequestUpdated", Some(&changes)).map(|event| event.kind),
            Some("pull_request.updated".to_owned())
        );
        assert_eq!(update_event_for("issueOpened", Some(&changes)), None);
        assert_eq!(update_event_for("issueUpdated", None), None);
    }
}
