use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::agents::store_error::StoreError;

#[derive(Debug, Clone)]
pub struct SessionNotification {
    pub kind: String,
    pub created_at: DateTime<Utc>,
    pub from_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastReport {
    pub kind: String,
    pub at: String,
}

pub fn last_report(record: Option<&SessionNotification>) -> Option<LastReport> {
    record.map(|r| LastReport {
        kind: r.kind.clone(),
        at: r.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

pub fn newest_notification(
    records: &[SessionNotification],
    mut matches: impl FnMut(&SessionNotification) -> bool,
) -> Option<&SessionNotification> {
    let mut found: Option<&SessionNotification> = None;
    for record in records {
        if matches(record) && found.is_none_or(|f| record.created_at > f.created_at) {
            found = Some(record);
        }
    }
    found
}

pub fn work_item_number(
    work_item_metadata: Option<&Value>,
    card_metadata: Option<&Value>,
) -> Option<f64> {
    let candidates = [
        work_item_metadata.and_then(|m| m.get("number")),
        work_item_metadata.and_then(|m| m.get("githubIssueNumber")),
        work_item_metadata.and_then(|m| m.get("githubPullRequestNumber")),
        card_metadata.and_then(|m| m.get("cardNumber")),
    ];
    let chosen = candidates
        .into_iter()
        .flatten()
        .find(|value| !value.is_null())?;
    chosen.as_f64()
}

pub fn item_label(
    id: &str,
    work_item_metadata: Option<&Value>,
    card_metadata: Option<&Value>,
) -> String {
    match work_item_number(work_item_metadata, card_metadata) {
        Some(number) => format!("#{}", ryu_js::Buffer::new().format(number)),
        None => id.to_owned(),
    }
}

pub fn side_session_state(is_parked: bool, running: bool, last_kind: Option<&str>) -> &'static str {
    if is_parked || (!running && last_kind == Some("blocked")) {
        "parked"
    } else if running {
        "running"
    } else {
        "idle"
    }
}

pub const SIDE_SESSION_NOTIFICATION_SCAN: i64 = 100;

pub const FACTORY_SESSION_NOTIFICATION_SOURCE: &str = "factory-session";

#[derive(Debug, Clone)]
pub struct OriginSessionRow {
    pub session_id: String,
    pub title: Option<String>,
    pub factory_project_id: String,
    pub origin_muted_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ProjectWorkItem {
    pub id: String,
    pub stages: Vec<String>,
    pub work_item_metadata: Option<Value>,
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct RunBinding {
    pub work_item_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionalWiring {
    pub notifications: bool,
    pub parked: bool,
    pub model: bool,
}

#[derive(Debug, Clone)]
pub struct SideSessionScope {
    pub org_id: String,
    pub thread_id: String,
    pub session_id: String,
    pub factory_project_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SideSessionRow {
    pub session_id: String,
    pub title: String,
    pub state: &'static str,
    pub last_report: Option<LastReport>,
    pub muted_at: Option<String>,
    pub work_item: Option<SideSessionWorkItem>,
    pub model: Option<String>,
    pub last_activity_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SideSessionWorkItem {
    pub id: String,
    pub label: String,
    pub stage: String,
}

pub trait SideSessionPorts {
    fn optional_wiring(&self) -> OptionalWiring;

    fn list_notifications(
        &mut self,
        thread_id: &str,
        source: &str,
        limit: i64,
    ) -> Result<Vec<SessionNotification>, StoreError>;

    fn list_by_origin(
        &mut self,
        org_id: &str,
        origin_session_id: &str,
    ) -> Result<Vec<OriginSessionRow>, StoreError>;

    fn is_running(&mut self, session_id: &str) -> Result<bool, StoreError>;

    fn is_parked(&mut self, session_id: &str) -> Result<bool, StoreError>;

    fn find_active_run_binding(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        session_id: &str,
    ) -> Result<Option<RunBinding>, StoreError>;

    fn get_for_project(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        work_item_id: &str,
    ) -> Result<Option<ProjectWorkItem>, StoreError>;

    fn session_model(&mut self, session_id: &str) -> Result<Option<String>, StoreError>;
}

fn iso_timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn list_session_notifications(
    ports: &mut impl SideSessionPorts,
    thread_id: &str,
) -> Result<Vec<SessionNotification>, StoreError> {
    if !ports.optional_wiring().notifications {
        return Ok(Vec::new());
    }
    ports.list_notifications(
        thread_id,
        FACTORY_SESSION_NOTIFICATION_SOURCE,
        SIDE_SESSION_NOTIFICATION_SCAN,
    )
}

pub fn list_side_sessions(
    ports: &mut impl SideSessionPorts,
    scope: &SideSessionScope,
    records: Option<Vec<SessionNotification>>,
) -> Result<Vec<SideSessionRow>, StoreError> {
    let records = match records {
        Some(records) => records,
        None => list_session_notifications(ports, &scope.thread_id)?,
    };
    let wiring = ports.optional_wiring();
    let rows = ports.list_by_origin(&scope.org_id, &scope.session_id)?;
    let mut side_sessions: Vec<SideSessionRow> = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.factory_project_id != scope.factory_project_id {
            continue;
        }
        side_sessions.push(listed_side_session(ports, &wiring, scope, &records, row)?);
    }
    side_sessions.sort_by(|left, right| right.last_activity_at.cmp(&left.last_activity_at));
    Ok(side_sessions)
}

fn listed_side_session(
    ports: &mut impl SideSessionPorts,
    wiring: &OptionalWiring,
    scope: &SideSessionScope,
    records: &[SessionNotification],
    row: &OriginSessionRow,
) -> Result<SideSessionRow, StoreError> {
    let last = newest_notification(records, |record| {
        record.from_session.as_deref() == Some(row.session_id.as_str())
    });
    let running = ports.is_running(&row.session_id)?;
    let parked = wiring.parked && ports.is_parked(&row.session_id)?;
    let state = side_session_state(parked, running, last.map(|record| record.kind.as_str()));
    let binding =
        ports.find_active_run_binding(&scope.org_id, &scope.factory_project_id, &row.session_id)?;
    let item = match binding {
        Some(binding) => ports.get_for_project(
            &scope.org_id,
            &scope.factory_project_id,
            &binding.work_item_id,
        )?,
        None => None,
    };
    let model = if wiring.model {
        ports.session_model(&row.session_id)?
    } else {
        None
    };
    let last_activity = match last {
        Some(record) => record.created_at,
        None => row.updated_at,
    };
    Ok(SideSessionRow {
        session_id: row.session_id.clone(),
        title: row.title.clone().unwrap_or_else(|| row.session_id.clone()),
        state,
        last_report: last_report(last),
        muted_at: row.origin_muted_at.map(iso_timestamp),
        work_item: item.map(|item| SideSessionWorkItem {
            id: item.id.clone(),
            label: item_label(
                &item.id,
                item.work_item_metadata.as_ref(),
                item.metadata.as_ref(),
            ),
            stage: item
                .stages
                .first()
                .map(String::as_str)
                .unwrap_or("unknown")
                .to_owned(),
        }),
        model,
        last_activity_at: iso_timestamp(last_activity),
    })
}
