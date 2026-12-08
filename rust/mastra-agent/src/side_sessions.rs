//! Port of `tools/side-sessions.js`: the pure parts (last-report summaries, newest
//! notification selection, the item label shown for a side session, and its state)
//! plus the `listSideSessions` store-read orchestration over the injected ports.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::store_error::StoreError;

/// A session notification as the side-session listing reads it.
#[derive(Debug, Clone)]
pub struct SessionNotification {
    pub kind: String,
    pub created_at: DateTime<Utc>,
    /// `attributes["from-session"]`, when present.
    pub from_session: Option<String>,
}

/// The most recent report of a side session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastReport {
    pub kind: String,
    /// ISO-8601 UTC with millisecond precision, as JavaScript `Date#toISOString` writes it.
    pub at: String,
}

/// Summarizes a notification as a last report, `None` when there is no notification.
pub fn last_report(record: Option<&SessionNotification>) -> Option<LastReport> {
    record.map(|r| LastReport {
        kind: r.kind.clone(),
        at: r.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// The newest record that matches. A later record only wins when strictly newer, so the
/// first of equal timestamps is kept.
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

/// The number a person sees on a card: the first non-null of the work item's `number`,
/// `githubIssueNumber`, `githubPullRequestNumber`, then the card's own `cardNumber`.
/// Only a numeric value counts.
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

/// The label a side session shows for its work item: `#<number>`, else the item id.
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

/// A side session's state: `parked` when parked, or when it is idle after a blocked report;
/// otherwise `running` or `idle`.
pub fn side_session_state(is_parked: bool, running: bool, last_kind: Option<&str>) -> &'static str {
    if is_parked || (!running && last_kind == Some("blocked")) {
        "parked"
    } else if running {
        "running"
    } else {
        "idle"
    }
}

/// `SIDE_SESSION_NOTIFICATION_SCAN`: the window of the scope thread's notifications
/// each side session's last report is scanned from.
pub const SIDE_SESSION_NOTIFICATION_SCAN: i64 = 100;

/// `FACTORY_SESSION_NOTIFICATION_SOURCE` (`tools/deliver.js`): the notification source
/// every Factory session notification carries.
pub const FACTORY_SESSION_NOTIFICATION_SOURCE: &str = "factory-session";

/// A `sessions.listByOrigin` row as the listing reads it: the session, its title, the
/// Factory project it belongs to, when it was muted (`originMutedAt`; `None` when
/// unmuted), and when the row last changed (`updatedAt`).
#[derive(Debug, Clone)]
pub struct OriginSessionRow {
    pub session_id: String,
    pub title: Option<String>,
    pub factory_project_id: String,
    pub origin_muted_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// The work item an active run binding points at, as `getForProject` returns it: the
/// fields the listing reads. `work_item_metadata` is `item.workItem?.metadata` (the
/// provider facts), `metadata` is the card's own metadata (the `cardNumber` key), and
/// `stages` is the item's stage list, in order.
#[derive(Debug, Clone)]
pub struct ProjectWorkItem {
    pub id: String,
    pub stages: Vec<String>,
    pub work_item_metadata: Option<Value>,
    pub metadata: Option<Value>,
}

/// An active run binding as `findActiveRunBindingForSession` reports it. The original
/// reports no binding for an absent or ambiguous match; that is this port's `None`.
#[derive(Debug, Clone)]
pub struct RunBinding {
    pub work_item_id: String,
}

/// The optional deps of the listing, as the caller wired them: the original treats
/// `deps.notifications`, `deps.isParked` and `deps.model` as optional, and each absent
/// dep takes the original's absent branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionalWiring {
    /// `deps.notifications` is wired.
    pub notifications: bool,
    /// `deps.isParked` is wired.
    pub parked: bool,
    /// `deps.model` is wired.
    pub model: bool,
}

/// The scope of a side-session listing: the org, the thread whose notifications are
/// scanned, the origin session the side sessions started from, and the Factory project
/// they must belong to.
#[derive(Debug, Clone)]
pub struct SideSessionScope {
    pub org_id: String,
    pub thread_id: String,
    pub session_id: String,
    pub factory_project_id: String,
}

/// A listed side session, in the original's key order: `sessionId`, `title`, `state`,
/// `lastReport`, `mutedAt`, `workItem`, `model`, `lastActivityAt`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SideSessionRow {
    pub session_id: String,
    pub title: String,
    /// `"parked"`, `"running"` or `"idle"`: the original's three states.
    pub state: &'static str,
    pub last_report: Option<LastReport>,
    pub muted_at: Option<String>,
    pub work_item: Option<SideSessionWorkItem>,
    pub model: Option<String>,
    pub last_activity_at: String,
}

/// The work item summary a listed side session carries.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SideSessionWorkItem {
    pub id: String,
    pub label: String,
    pub stage: String,
}

/// The ports `list_side_sessions` reads through. Each method is one call the original
/// makes into its injected `deps`; the original's optional deps are reported through
/// `optional_wiring`, so an absent dep is never called.
pub trait SideSessionPorts {
    /// The optional deps the caller wired; each absent dep takes the original's absent
    /// branch without any port call.
    fn optional_wiring(&self) -> OptionalWiring;

    /// `deps.notifications.listNotifications({ threadId, source, limit })`.
    fn list_notifications(
        &mut self,
        thread_id: &str,
        source: &str,
        limit: i64,
    ) -> Result<Vec<SessionNotification>, StoreError>;

    /// `deps.sessions.listByOrigin({ orgId, originSessionId })`.
    fn list_by_origin(
        &mut self,
        org_id: &str,
        origin_session_id: &str,
    ) -> Result<Vec<OriginSessionRow>, StoreError>;

    /// `deps.isRunning(sessionId)`.
    fn is_running(&mut self, session_id: &str) -> Result<bool, StoreError>;

    /// `deps.isParked(sessionId)`.
    fn is_parked(&mut self, session_id: &str) -> Result<bool, StoreError>;

    /// `deps.workItems.findActiveRunBindingForSession({ orgId, factoryProjectId,
    /// sessionId })`; `None` is the original's absent or ambiguous binding.
    fn find_active_run_binding(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        session_id: &str,
    ) -> Result<Option<RunBinding>, StoreError>;

    /// `deps.workItems.getForProject(orgId, factoryProjectId, workItemId)`.
    fn get_for_project(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        work_item_id: &str,
    ) -> Result<Option<ProjectWorkItem>, StoreError>;

    /// `deps.model(sessionId)`: the caller's model resolver (the original passes
    /// `sessionModel`); resolving a model is out of this port's scope, only the
    /// resolver's answer crosses here.
    fn session_model(&mut self, session_id: &str) -> Result<Option<String>, StoreError>;
}

/// A `Date#toISOString` stamp: ISO-8601 UTC with millisecond precision.
fn iso_timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `listSessionNotifications`: the scope thread's factory-session notifications, capped
/// at `SIDE_SESSION_NOTIFICATION_SCAN`; an unwired notification store reads as an empty
/// window.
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

/// `listSideSessions`: every side session the scope's session started in its Factory
/// project, newest activity first. The caller applies its own age and row caps.
/// `records` is `options.records`, the pre-read notification window; `None` reads it
/// through the ports.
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

/// One listed row, assembled exactly as the original assembles it: the state precedence,
/// the last-report summary, the active binding's work item, the wired model's answer,
/// and the last-activity stamp.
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
