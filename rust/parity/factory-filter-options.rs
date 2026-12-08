//! Native work-item filter options: `GET …/work-items/filter-options`, the body of
//! `workItemFilterOptions(list)` (`work-items/board-filter-options.js`) over a project's shared list,
//! which `hashedBody` serializes and names with an ETag.
//!
//! Labels and people use the original's en-US collation; equal labels retain original card order.
//! Actor ids use JavaScript's default UTF-16 code-unit ordering. People retain the first spelling
//! for each lowercased provider-scoped id, even if a later card uses different casing.

use std::sync::{Arc, OnceLock};

use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use indexmap::{IndexMap, IndexSet};
use mastra_contracts::js_json::write_js_object;
use serde_json::{Map, Value};
use thiserror::Error;

use super::factory_http_snapshot::{self, Snapshot};
use super::factory_js_fault::{JsFault, field, iterate, values_of};
use super::factory_js_text::is_whitespace;

/// Why the filter options cannot be served natively. `Shape` delegates to the Node route; `Js`
/// is the TypeError the original's card read throws, a 500 with V8's message.
#[derive(Debug, Error, PartialEq, Eq)]
pub(super) enum FilterOptionsError {
    #[error("`{0}` has a shape the native filter options do not model")]
    Shape(&'static str),
    #[error("the filter collation data could not be loaded")]
    Collation,
    #[error(transparent)]
    Js(#[from] JsFault),
}

/// The actors `isHumanActorId` excludes outright; prefixed actors are excluded in `human_actor`.
const AUTOMATION_ACTORS: [&str; 5] = [
    "factory",
    "system",
    "automation",
    "factory-rule-dispatcher",
    "factory-tool-result-rule",
];

type People<'a> = IndexMap<String, (&'a str, &'static str)>;

pub(super) fn snapshot<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
) -> Result<Arc<Snapshot>, FilterOptionsError> {
    let collation = collation()?;
    let mut labels = IndexSet::new();
    let mut people = People::new();
    let mut actors = Vec::new();
    cards
        .into_iter()
        .try_for_each(|card| card_options(card, &mut labels, &mut people, &mut actors))?;
    let mut labels: Vec<_> = labels.into_iter().collect();
    let mut people: Vec<_> = people.into_iter().collect();
    labels.sort_by(|left, right| collation.compare(left, right));
    people.sort_by(|(left_id, (left, _)), (right_id, (right, _))| {
        collation
            .compare(left, right)
            .then_with(|| collation.compare(left_id, right_id))
    });
    actors.sort_unstable_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    actors.dedup();

    let mut body = Map::new();
    body.insert(
        "labels".into(),
        Value::Array(
            labels
                .into_iter()
                .map(|label| Value::String(label.into()))
                .collect(),
        ),
    );
    body.insert(
        "people".into(),
        Value::Array(
            people
                .into_iter()
                .map(|(id, (name, source))| person_json(id, name, source))
                .collect(),
        ),
    );
    body.insert(
        "actorIds".into(),
        Value::Array(
            actors
                .into_iter()
                .map(|actor| Value::String(actor.into()))
                .collect(),
        ),
    );

    let mut out = String::new();
    write_js_object(&body, &mut out);
    Ok(Arc::new(factory_http_snapshot::hashed_snapshot(out)))
}

fn collation() -> Result<&'static CollatorBorrowed<'static>, FilterOptionsError> {
    static COLLATOR: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
    COLLATOR
        .get_or_init(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok())
        .as_ref()
        .ok_or(FilterOptionsError::Collation)
}

/// One card's labels, people and human actors, plus every read the vendor's `cardFacts` makes that
/// can throw (`cardSearch` reads the work item, its sources and sessions).
fn card_options<'a>(
    card: &'a Value,
    labels: &mut IndexSet<&'a str>,
    people: &mut People<'a>,
    actors: &mut Vec<&'a str>,
) -> Result<(), FilterOptionsError> {
    let card = object(Some(card), "card")?;
    let work_item = object(card.get("workItem"), "workItem")?;
    for source in array(work_item.get("sources"), "workItem.sources")? {
        object(Some(source), "workItem.sources entry")?;
    }
    let meta = if work_item.get("provider").and_then(Value::as_str) == Some("factory") {
        Meta {
            base: card.get("metadata").and_then(Value::as_object),
            work_item: None,
        }
    } else {
        Meta {
            base: work_item.get("metadata").and_then(Value::as_object),
            work_item: Some(work_item),
        }
    };
    let board = board_source(card.get("externalSource"));
    labels_of(&meta, labels);
    people_of(board, &meta, people);
    actors_of(card, actors)
}

/// The vendor's `sourceMetadata` as a lookup. A factory work item reads its card's merged metadata;
/// any other reads its work item's metadata with `labels` and `author` taken from the work item.
struct Meta<'a> {
    base: Option<&'a Map<String, Value>>,
    work_item: Option<&'a Map<String, Value>>,
}

impl<'a> Meta<'a> {
    fn get(&self, key: &str) -> Option<&'a Value> {
        match self.work_item {
            Some(item) if key == "labels" || key == "author" => item.get(key),
            _ => self.base?.get(key),
        }
    }
}

/// `object` with the vendor's read: the value must be a JSON object, or the card read throws.
fn object<'a>(
    value: Option<&'a Value>,
    what: &'static str,
) -> Result<&'a Map<String, Value>, FilterOptionsError> {
    value
        .and_then(Value::as_object)
        .ok_or(FilterOptionsError::Shape(what))
}

/// `array` with the vendor's read: the value must be a JSON array, or iterating it throws.
fn array<'a>(
    value: Option<&'a Value>,
    what: &'static str,
) -> Result<&'a [Value], FilterOptionsError> {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(FilterOptionsError::Shape(what))
}

/// `workItemBoardSource`: the source a card shows under, from its external source. A non-object
/// external source reads as no source at all, which is `manual`.
fn board_source(external: Option<&Value>) -> &'static str {
    let Some(source) = external.and_then(Value::as_object) else {
        return "manual";
    };
    let text = |key: &str| source.get(key).and_then(Value::as_str);
    match text("integrationId") {
        Some("slack") => "slack-thread",
        Some("linear") => "linear-issue",
        Some("gitlab") if text("type") == Some("pull-request") => "gitlab-pr",
        Some("gitlab") => "gitlab-issue",
        Some("jira") => "jira-issue",
        Some("incidentio") => "incidentio-follow-up",
        Some("vanta") => "vanta-vulnerability",
        Some("detail") => "detail-finding",
        Some("github") => match text("type") {
            Some("dependabot-alert") => "github-dependabot-alert",
            Some("pull-request") => "github-pr",
            _ => "github-issue",
        },
        _ => "manual",
    }
}

/// `personSource`: the provider whose people a board source names; none for a card no provider filed.
fn person_source(board: &str) -> Option<&'static str> {
    match board {
        "github-issue" | "github-pr" => Some("github"),
        "gitlab-issue" | "gitlab-pr" => Some("gitlab"),
        "linear-issue" => Some("linear"),
        "jira-issue" => Some("jira"),
        "incidentio-follow-up" => Some("incidentio"),
        _ => None,
    }
}

fn labels_of<'a>(meta: &Meta<'a>, labels: &mut IndexSet<&'a str>) {
    if let Some(entries) = meta.get("labels").and_then(Value::as_array) {
        labels.extend(entries.iter().filter_map(Value::as_str));
    }
}

/// `metadataString`: a string whose trim is nonempty, trimmed.
fn string_of(value: Option<&Value>) -> Option<&str> {
    value?
        .as_str()
        .map(|text| text.trim_matches(is_whitespace))
        .filter(|text| !text.is_empty())
}

/// `metadataStrings`: the trimmed, nonempty string entries of an array.
fn strings_of(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| string_of(Some(entry)))
        .collect()
}

/// Collect authored, assigned, and review-requested people, keeping the first display spelling.
fn people_of<'a>(board: &'static str, meta: &Meta<'a>, people: &mut People<'a>) {
    let Some(source) = person_source(board) else {
        return;
    };
    let github_like = source == "github" || source == "gitlab";
    let authored = if github_like {
        string_of(meta.get("author"))
    } else {
        string_of(meta.get("creator"))
            .or_else(|| string_of(meta.get("linearCreator")))
            .or_else(|| string_of(meta.get("author")))
    };
    let assigned: Vec<&'a str> = if github_like {
        let mut names = strings_of(meta.get("assignees"));
        names.extend(string_of(meta.get("assignee")));
        names
    } else {
        string_of(meta.get("assignee"))
            .or_else(|| string_of(meta.get("linearAssignee")))
            .into_iter()
            .collect()
    };
    let requested = if board == "github-pr" || board == "gitlab-pr" {
        strings_of(meta.get("requestedReviewers"))
    } else {
        Vec::new()
    };
    authored
        .into_iter()
        .chain(assigned)
        .chain(requested)
        .for_each(|name| {
            let id = format!("{source}:{}", name.to_lowercase());
            people.entry(id).or_insert((name, source));
        });
}

/// `humanActorIds` for one card, plus the session reads `cardSearch` makes on the same card.
fn actors_of<'a>(
    card: &'a Map<String, Value>,
    actors: &mut Vec<&'a str>,
) -> Result<(), FilterOptionsError> {
    if let Some(actor) = human_actor(card.get("createdBy"))? {
        actors.push(actor);
    }
    for entry in iterate(card.get("stageHistory"), "card.stageHistory")? {
        for name in ["by", "exitedBy"] {
            if let Some(actor) = human_actor(field(Some(entry), name)?)? {
                actors.push(actor);
            }
        }
    }
    for session in values_of(card.get("sessions"))? {
        if let Some(actor) = human_actor(field(Some(session), "startedBy")?)? {
            actors.push(actor);
        }
    }
    Ok(())
}

/// `isHumanActorId`. Falsy values are skipped; a truthy non-string fails `actorId.startsWith` in the vendor, a 500.
fn human_actor(value: Option<&Value>) -> Result<Option<&str>, FilterOptionsError> {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Ok(None),
        Some(Value::String(actor)) if actor.is_empty() => Ok(None),
        Some(Value::String(actor)) => {
            let automation = AUTOMATION_ACTORS.contains(&actor.as_str());
            let prefixed = ["agent:", "github:", "factory-project:"]
                .iter()
                .any(|prefix| actor.starts_with(*prefix));
            Ok((!automation && !prefixed).then_some(actor.as_str()))
        }
        Some(_) => Err(JsFault::NotAFunction("actorId.startsWith").into()),
    }
}

/// `{id, name, source}` for one person.
fn person_json(id: String, name: &str, source: &str) -> Value {
    let mut person = Map::new();
    person.insert("id".into(), Value::String(id));
    person.insert("name".into(), Value::String(name.into()));
    person.insert("source".into(), Value::String(source.into()));
    Value::Object(person)
}
