use std::error::Error;
use std::fmt;

use chrono::DateTime;
use serde_json::Value;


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
