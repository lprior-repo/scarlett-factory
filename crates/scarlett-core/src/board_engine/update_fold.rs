use std::error::Error;
use std::fmt;

use chrono::DateTime;
use serde_json::Value;

use crate::board_engine::board_events::{UpdateEvent, combine_updates};

pub const FOLDABLE_UPDATE_STATUSES: [&str; 4] = ["pending", "retry", "leased", "superseded"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PersistedDecisionId<'a>(&'a str);
#[derive(Debug, Clone, Copy)]
struct CachedUpdate<'a> {
    created_at_millis: i64,
    id: PersistedDecisionId<'a>,
    record: &'a Value,
}

#[derive(Debug)]
pub struct UpdateGroup<'a> {
    records: Vec<CachedUpdate<'a>>,
}

impl<'a> UpdateGroup<'a> {
    #[must_use]
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &'a Value> + ExactSizeIterator + '_ {
        self.records.iter().map(|record| record.record)
    }
}

pub trait UpdateRecordView {
    fn records(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator + Send;
}

impl UpdateRecordView for [Value] {
    fn records(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator + Send {
        self.iter()
    }
}

impl UpdateRecordView for [&Value] {
    fn records(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator + Send {
        self.iter().copied()
    }
}
impl UpdateRecordView for Vec<Value> {
    fn records(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator + Send {
        self.iter()
    }
}

impl UpdateRecordView for Vec<&Value> {
    fn records(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator + Send {
        self.iter().copied()
    }
}

impl UpdateRecordView for UpdateGroup<'_> {
    fn records(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator + Send {
        self.iter()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateFoldError {
    MissingUpdate(String),
    InvalidInput(String),
}

impl fmt::Display for UpdateFoldError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingUpdate(id) => write!(formatter, "Update {id} is not in its group."),
            Self::InvalidInput(message) => formatter.write_str(message),
        }
    }
}

impl Error for UpdateFoldError {}

#[derive(Debug)]
pub enum FoldUpdateFailure<E> {
    Update(UpdateFoldError),
    MoveCommitted(E),
}

impl<E: fmt::Display> fmt::Display for FoldUpdateFailure<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Update(error) => fmt::Display::fmt(error, formatter),
            Self::MoveCommitted(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl<E: Error + 'static> Error for FoldUpdateFailure<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Update(error) => Some(error),
            Self::MoveCommitted(error) => Some(error),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoldedUpdate<'a> {
    pub superseded: bool,
    pub since: Vec<&'a Value>,
    pub event: Option<UpdateEvent>,
}

pub fn event_route_ingress(idempotency_key: &str) -> String {
    format!("event-route:{idempotency_key}")
}

pub fn folds_with(stored: &Value, decision: &Value) -> Result<bool, UpdateFoldError> {
    folds_with_optional(Some(stored), decision)
}

fn folds_with_optional(stored: Option<&Value>, decision: &Value) -> Result<bool, UpdateFoldError> {
    let stored_type = direct_member(stored, "type")?;
    if stored_type.and_then(Value::as_str) != Some("routeEvent") {
        return Ok(false);
    }
    let stored_event = optional_member(stored, "event");
    let decision_event = direct_member(Some(decision), "event")?;
    let stored_event_type = optional_member(stored_event, "type");
    let decision_event_type = direct_member(decision_event, "type")?;
    if !strict_equal(stored_event_type, decision_event_type) {
        return Ok(false);
    }
    let stored_pull_request = direct_member(stored_event, "pullRequest")?;
    let decision_pull_request = direct_member(decision_event, "pullRequest")?;
    if !strict_equal(stored_pull_request, decision_pull_request) {
        return Ok(false);
    }
    let stored_session = direct_member(stored, "fromCardSession")?;
    let decision_session = direct_member(Some(decision), "fromCardSession")?;
    Ok(stored_session.is_some_and(is_true) == decision_session.is_some_and(is_true))
}

pub fn update_group<'a>(
    records: &'a [Value],
    decision: &Value,
) -> Result<UpdateGroup<'a>, UpdateFoldError> {
    let mut matching =
        records
            .iter()
            .try_fold(Vec::with_capacity(records.len()), |mut matching, record| {
                let stored = direct_member(Some(record), "decision")?;
                if folds_with_optional(stored, decision)? {
                    matching.push(CachedUpdate {
                        created_at_millis: record_timestamp_millis(record)?,
                        id: persisted_decision_id(record)?,
                        record,
                    });
                }
                Ok::<_, UpdateFoldError>(matching)
            })?;
    matching.sort_unstable_by_key(|record| (record.created_at_millis, record.id));
    Ok(UpdateGroup { records: matching })
}

pub fn update_superseded<G>(group: &G, id: &str) -> Result<bool, UpdateFoldError>
where
    G: UpdateRecordView + ?Sized,
{
    let index = record_position(group, id)?.map(|(index, _)| index);
    update_superseded_after(group, index)
}

fn update_superseded_after<G>(group: &G, index: Option<usize>) -> Result<bool, UpdateFoldError>
where
    G: UpdateRecordView + ?Sized,
{
    let start = index.map_or(0, |found| found + 1);
    let later = group.records().skip(start).find_map(|record| {
        match direct_member(Some(record), "status") {
            Ok(Some(Value::String(status))) if status == "failed" || status == "dismissed" => None,
            Ok(_) => Some(Ok(true)),
            Err(error) => Some(Err(error)),
        }
    });
    match later.transpose()? {
        Some(superseded) => Ok(superseded),
        None => Ok(false),
    }
}

pub async fn fold_update<'a, E, F, Fut, G>(
    group: &'a G,
    id: &str,
    mut move_committed: F,
) -> Result<FoldedUpdate<'a>, FoldUpdateFailure<E>>
where
    G: UpdateRecordView + Sync + ?Sized,
    F: FnMut(&'a Value) -> Fut + Send,
    Fut: Future<Output = Result<bool, E>> + Send,
{
    let position = record_position(group, id).map_err(FoldUpdateFailure::Update)?;
    let Some((index, own)) = position else {
        return Err(FoldUpdateFailure::Update(UpdateFoldError::MissingUpdate(
            id.to_owned(),
        )));
    };
    if update_superseded_after(group, Some(index)).map_err(FoldUpdateFailure::Update)? {
        return Ok(FoldedUpdate {
            superseded: true,
            since: Vec::new(),
            event: None,
        });
    }
    let since_start = fold_since(group, index, &mut move_committed).await?;
    let since_count = index - since_start;
    let mut events = group
        .records()
        .skip(since_start)
        .take(since_count)
        .try_fold(Vec::new(), |mut events, record| {
            let status = direct_member(Some(record), "status")?;
            if status.is_some_and(is_foldable_status) {
                events.push(decision_event(record)?);
            }
            Ok::<_, UpdateFoldError>(events)
        })
        .map_err(FoldUpdateFailure::Update)?;
    events.push(decision_event(own).map_err(FoldUpdateFailure::Update)?);
    let event = combine_decision_events(&events).map_err(FoldUpdateFailure::Update)?;
    let since = group
        .records()
        .skip(since_start)
        .take(since_count)
        .collect();
    Ok(FoldedUpdate {
        superseded: false,
        since,
        event,
    })
}

async fn fold_since<'group, E, F, Fut, G>(
    group: &'group G,
    earlier_count: usize,
    move_committed: &mut F,
) -> Result<usize, FoldUpdateFailure<E>>
where
    G: UpdateRecordView + Sync + ?Sized,
    F: FnMut(&'group Value) -> Fut + Send,
    Fut: Future<Output = Result<bool, E>> + Send,
{
    let last_succeeded =
        last_succeeded_index(group, earlier_count).map_err(FoldUpdateFailure::Update)?;
    let scan_start = last_succeeded.map_or(0, |found| found + 1);
    let mut committed = None;
    for (at, record) in group
        .records()
        .take(earlier_count)
        .enumerate()
        .skip(scan_start)
        .rev()
    {
        if move_committed(record)
            .await
            .map_err(FoldUpdateFailure::MoveCommitted)?
        {
            committed = Some(at);
            break;
        }
    }
    let last = committed.or(last_succeeded);
    Ok(last.map_or(0, |found| found + 1))
}

fn record_position<'a, G>(
    group: &'a G,
    id: &str,
) -> Result<Option<(usize, &'a Value)>, UpdateFoldError>
where
    G: UpdateRecordView + ?Sized,
{
    group
        .records()
        .enumerate()
        .find_map(|(index, record)| match direct_member(Some(record), "id") {
            Ok(Some(Value::String(record_id))) if record_id == id => Some(Ok((index, record))),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .transpose()
}

fn last_succeeded_index<G>(group: &G, end: usize) -> Result<Option<usize>, UpdateFoldError>
where
    G: UpdateRecordView + ?Sized,
{
    group
        .records()
        .take(end)
        .enumerate()
        .rev()
        .find_map(
            |(index, record)| match direct_member(Some(record), "status") {
                Ok(Some(Value::String(status))) if status == "succeeded" => Some(Ok(index)),
                Ok(_) => None,
                Err(error) => Some(Err(error)),
            },
        )
        .transpose()
}

fn persisted_decision_id(record: &Value) -> Result<PersistedDecisionId<'_>, UpdateFoldError> {
    let id = direct_member(Some(record), "id")?
        .and_then(Value::as_str)
        .ok_or_else(|| UpdateFoldError::InvalidInput("record.id must be a string".into()))?;
    if is_canonical_uuid(id) {
        Ok(PersistedDecisionId(id))
    } else {
        Err(UpdateFoldError::InvalidInput(
            "record.id must be a canonical persisted UUID".into(),
        ))
    }
}

fn is_canonical_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        })
}
fn record_timestamp_millis(record: &Value) -> Result<i64, UpdateFoldError> {
    let created_at = direct_member(Some(record), "createdAt")?
        .and_then(Value::as_str)
        .ok_or_else(|| {
            UpdateFoldError::InvalidInput("record.createdAt must be an RFC 3339 string".into())
        })?;
    DateTime::parse_from_rfc3339(created_at)
        .map(|timestamp| timestamp.timestamp_millis())
        .map_err(|error| UpdateFoldError::InvalidInput(error.to_string()))
}

fn decision_event(record: &Value) -> Result<Option<&Value>, UpdateFoldError> {
    let decision = direct_member(Some(record), "decision")?;
    direct_member(decision, "event")
}

fn combine_decision_events(
    events: &[Option<&Value>],
) -> Result<Option<UpdateEvent>, UpdateFoldError> {
    let Some(Some(first)) = events.first() else {
        return Ok(None);
    };
    let Some(kind) = optional_member(Some(first), "type").and_then(Value::as_str) else {
        return Ok(None);
    };
    if kind != "work_item.updated" && kind != "pull_request.updated" {
        return Ok(None);
    }
    let updates = events
        .iter()
        .map(|event| update_event(event.as_ref().copied(), kind))
        .collect::<Result<Vec<_>, _>>()?;
    let Some(mut combined) = combine_updates(&updates) else {
        return Ok(None);
    };
    combined.actor_trusted = trust_projection(events, "actorTrusted");
    combined.pull_request_trusted = trust_projection(events, "pullRequestTrusted");
    Ok(Some(combined))
}

fn update_event(event: Option<&Value>, kind: &str) -> Result<UpdateEvent, UpdateFoldError> {
    let Some(event) = event else {
        return Err(UpdateFoldError::InvalidInput(
            "Cannot read properties of undefined (reading 'labels')".into(),
        ));
    };
    let Some(object) = event.as_object() else {
        return Err(UpdateFoldError::InvalidInput(if event.is_null() {
            "Cannot read properties of null (reading 'labels')".into()
        } else {
            "event must be an object".into()
        }));
    };
    let mut normalized = object.clone();
    normalized.insert("type".into(), Value::String(kind.into()));
    serde_json::from_value(Value::Object(normalized))
        .map_err(|error| UpdateFoldError::InvalidInput(error.to_string()))
}

fn trust_projection(events: &[Option<&Value>], field: &str) -> Option<bool> {
    if events
        .iter()
        .any(|event| optional_member(*event, field).is_none())
    {
        None
    } else {
        Some(events.iter().all(|event| {
            optional_member(*event, field).is_some_and(|value| value.as_bool() == Some(true))
        }))
    }
}

fn is_foldable_status(status: &Value) -> bool {
    status
        .as_str()
        .is_some_and(|status| FOLDABLE_UPDATE_STATUSES.contains(&status))
}

fn is_true(value: &Value) -> bool {
    value.as_bool() == Some(true)
}

fn optional_member<'a>(value: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    value
        .filter(|value| !value.is_null())
        .and_then(Value::as_object)
        .and_then(|object| object.get(name))
}

fn direct_member<'a>(
    value: Option<&'a Value>,
    name: &str,
) -> Result<Option<&'a Value>, UpdateFoldError> {
    match value {
        None => Err(UpdateFoldError::InvalidInput(format!(
            "Cannot read properties of undefined (reading '{name}')"
        ))),
        Some(Value::Null) => Err(UpdateFoldError::InvalidInput(format!(
            "Cannot read properties of null (reading '{name}')"
        ))),
        Some(value) => Ok(value.as_object().and_then(|object| object.get(name))),
    }
}

fn strict_equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) if left.is_object() || left.is_array() => {
            std::ptr::eq(left, right)
        }
        (Some(Value::Number(left)), Some(Value::Number(right))) => left
            .as_f64()
            .zip(right.as_f64())
            .is_some_and(|(left, right)| left == right),
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}
