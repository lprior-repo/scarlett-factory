//! Storage-side due delivery for `mastra_notifications`: plans due rows into per-thread groups,
//! applies the summary and active-thread hold rules, hands each send to the production
//! [`NotificationSender`], and records the outcome durably. A row leaves `pending` only after the
//! sender accepts it; a refusal or error is recorded as a failed attempt and the row stays due.
//!
//! Port of `dispatchRecords` / `sendNotificationRecord` / `sendNotificationSummary` in the shipped
//! core (`run-registry-CCh16a_c.js`). The thread's session, user and scopes come from
//! [`DispatchRoutes`]; this module owns no registry and no turn runner.

use std::collections::BTreeMap;
use std::future::Future;

use factory_integration_core::Failure;
use factory_integration_core::notification_sender::{
    Acceptance, ActiveBehavior, IdleBehavior, NotificationInput, NotificationSender,
    NotificationTarget, Priority,
};
use factory_integration_core::subscription_session::RequestUser;
use mastra_pg::notifications::{
    DueQuery, NotificationRow, NotificationStatus, NotificationStoreError, list_due,
    mark_delivered, mark_summary_sent, record_delivery_failure,
};
use sqlx::PgPool;

/// Delivery attempts allowed before a row is marked `failed`. Matches the shipped
/// `MAX_NOTIFICATION_DELIVERY_ATTEMPTS`.
pub const MAX_DELIVERY_ATTEMPTS: i32 = 5;

/// Where one thread's due rows are delivered, resolved once per thread group per pass.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub session_id: String,
    pub user: RequestUser,
    pub scopes: Vec<String>,
    pub require_claimed_owner: bool,
    /// Whether the thread has an active run right now. Drives the summary hold rule only; the
    /// sender re-checks activity itself when it routes the signal.
    pub thread_active: bool,
}

/// Resolves the live session for a thread. Implemented by the live runtime adapter.
pub trait DispatchRoutes: Sync {
    fn route(
        &self,
        agent_id: &str,
        resource_id: &str,
        thread_id: &str,
    ) -> impl Future<Output = Result<Route, Failure>> + Send;
}

/// One planned send inside a thread group.
#[derive(Clone, Debug, PartialEq)]
pub enum DueItem<'a> {
    Individual(&'a NotificationRow),
    Summary(Vec<&'a NotificationRow>),
}

/// Due rows sharing one agent, resource and thread, in shipped dispatch order.
#[derive(Clone, Debug, PartialEq)]
pub struct DueGroup<'a> {
    pub agent_id: &'a str,
    pub resource_id: &'a str,
    pub thread_id: &'a str,
    pub items: Vec<DueItem<'a>>,
}

/// The planned dispatch for one batch of due rows.
#[derive(Clone, Debug, PartialEq)]
pub struct DuePlan<'a> {
    pub groups: Vec<DueGroup<'a>>,
    /// Rows missing an agent, resource or thread; each is a failed attempt.
    pub ungrouped: Vec<&'a NotificationRow>,
}

/// What one dispatch pass did. Ids are notification row ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DispatchReport {
    pub delivered: Vec<String>,
    pub summarized: Vec<String>,
    pub failed: Vec<String>,
}

fn priority_rank(priority: &str) -> u8 {
    match priority {
        "urgent" => 0,
        "high" => 1,
        "medium" => 2,
        _ => 3,
    }
}

fn parse_priority(raw: &str) -> Option<Priority> {
    match raw {
        "low" => Some(Priority::Low),
        "medium" => Some(Priority::Medium),
        "high" => Some(Priority::High),
        "urgent" => Some(Priority::Urgent),
        _ => None,
    }
}

/// A row whose summary time has passed is sent inside its thread's summary; any other due row
/// is sent individually. Mirrors shipped `dispatchRecords` grouping and ordering.
pub fn plan_due(rows: &[NotificationRow], now_ms: i64) -> DuePlan<'_> {
    let mut groups: Vec<(DueGroup<'_>, Vec<&NotificationRow>, Vec<&NotificationRow>)> = Vec::new();
    let mut index: BTreeMap<(&str, &str, &str), usize> = BTreeMap::new();
    let mut ungrouped = Vec::new();
    for row in rows {
        let (Some(agent_id), Some(resource_id)) = (row.agent_id.as_deref(), row.resource_id.as_deref())
        else {
            ungrouped.push(row);
            continue;
        };
        if row.thread_id.is_empty() {
            ungrouped.push(row);
            continue;
        }
        let key = (agent_id, resource_id, row.thread_id.as_str());
        let slot = *index.entry(key).or_insert_with(|| {
            groups.push((
                DueGroup {
                    agent_id,
                    resource_id,
                    thread_id: row.thread_id.as_str(),
                    items: Vec::new(),
                },
                Vec::new(),
                Vec::new(),
            ));
            groups.len() - 1
        });
        let (_, summary, individual) = &mut groups[slot];
        if row.summary_at_ms.is_some_and(|at| at <= now_ms) {
            summary.push(row);
        } else {
            individual.push(row);
        }
    }
    let groups = groups
        .into_iter()
        .map(|(mut group, summary, individual)| {
            let mut items: Vec<(u8, i64, DueItem<'_>)> = individual
                .into_iter()
                .map(|row| {
                    (
                        priority_rank(&row.priority),
                        row.created_at_ms,
                        DueItem::Individual(row),
                    )
                })
                .collect();
            if !summary.is_empty() {
                let rank = summary
                    .iter()
                    .map(|row| priority_rank(&row.priority))
                    .min()
                    .unwrap_or(3);
                let created = summary.iter().map(|row| row.created_at_ms).min().unwrap_or(0);
                items.push((rank, created, DueItem::Summary(summary)));
            }
            items.sort_by_key(|(rank, created, _)| (*rank, *created));
            group.items = items.into_iter().map(|(_, _, item)| item).collect();
            group
        })
        .collect();
    let mut ungrouped = ungrouped;
    ungrouped.sort_by_key(|row| (priority_rank(&row.priority), row.created_at_ms));
    DuePlan { groups, ungrouped }
}

/// Whether an individual row waits this pass. Shipped rule: a row that is not pending, or already
/// delivered, is skipped; a high-priority row whose summary was already sent waits while its
/// thread is active.
pub fn individual_is_held(row: &NotificationRow, thread_active: bool) -> bool {
    if row.status != NotificationStatus::Pending || row.delivered_signal_id.is_some() {
        return true;
    }
    row.priority == "high" && row.summary_signal_id.is_some() && thread_active
}

fn individual_input(row: &NotificationRow) -> Result<NotificationInput, String> {
    let priority = parse_priority(&row.priority)
        .ok_or_else(|| format!("Notification {} has unknown priority {}", row.id, row.priority))?;
    let created_at_ms = u64::try_from(row.created_at_ms)
        .map_err(|_| format!("Notification {} has a negative createdAt", row.id))?;
    Ok(NotificationInput {
        id: row.id.clone(),
        source: row.source.clone(),
        kind: row.kind.clone(),
        priority,
        content: row.summary.clone(),
        metadata: row.metadata.clone().unwrap_or(serde_json::Value::Null),
        created_at_ms,
        dedupe_key: row.dedupe_key.clone(),
        coalesce_key: row.coalesce_key.clone(),
        source_id: row.source_id.clone(),
    })
}

fn summary_input(rows: &[&NotificationRow], now_ms: i64) -> Result<NotificationInput, String> {
    let thread = rows.first().map_or("", |row| row.thread_id.as_str());
    let priority = rows
        .iter()
        .min_by_key(|row| priority_rank(&row.priority))
        .and_then(|row| parse_priority(&row.priority))
        .unwrap_or(Priority::Low);
    let created_at_ms = u64::try_from(now_ms).map_err(|_| "dispatch time is negative".to_owned())?;
    let content = rows
        .iter()
        .map(|row| row.summary.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    Ok(NotificationInput {
        id: format!("notification-summary:{thread}:{now_ms}"),
        source: "notification-summary".to_owned(),
        kind: "summary".to_owned(),
        priority,
        content,
        metadata: serde_json::json!({ "notificationIds": ids, "pending": rows.len() }),
        created_at_ms,
        dedupe_key: None,
        coalesce_key: None,
        source_id: None,
    })
}

/// Runs one dispatch pass over the rows due at `query.now_ms`. Storage errors stop the pass; send,
/// refusal and route errors are recorded as failed attempts on the affected rows and the pass
/// continues. Only accepted sends change a row's state.
pub async fn dispatch_due<S, R>(
    pool: &PgPool,
    sender: &S,
    routes: &R,
    query: DueQuery<'_>,
) -> Result<DispatchReport, NotificationStoreError>
where
    S: NotificationSender,
    R: DispatchRoutes,
{
    let now_ms = query.now_ms;
    let rows = list_due(pool, query).await?;
    let plan = plan_due(&rows, now_ms);
    let mut report = DispatchReport::default();

    for group in &plan.groups {
        let route = match routes
            .route(group.agent_id, group.resource_id, group.thread_id)
            .await
        {
            Ok(route) => route,
            Err(error) => {
                let message = error.to_string();
                for item in &group.items {
                    for row in item_rows(item) {
                        fail(pool, row, now_ms, &message, &mut report).await?;
                    }
                }
                continue;
            }
        };
        for item in &group.items {
            match item {
                DueItem::Individual(row) => {
                    if individual_is_held(row, route.thread_active) {
                        continue;
                    }
                    let input = match individual_input(row) {
                        Ok(input) => input,
                        Err(error) => {
                            fail(pool, row, now_ms, &error, &mut report).await?;
                            continue;
                        }
                    };
                    let signal_id = format!("notification:{}", row.id);
                    match send(sender, &route, group, &input).await {
                        Ok(acceptance) => match settle(&acceptance) {
                            Settled::Accepted => {
                                mark_delivered(pool, &row.thread_id, &row.id, &signal_id, now_ms)
                                    .await?;
                                report.delivered.push(row.id.clone());
                            }
                            Settled::Pending => {}
                            Settled::Refused(error) => {
                                fail(pool, row, now_ms, &error, &mut report).await?
                            }
                        },
                        Err(error) => fail(pool, row, now_ms, &error, &mut report).await?,
                    }
                }
                DueItem::Summary(rows) => {
                    let input = match summary_input(rows, now_ms) {
                        Ok(input) => input,
                        Err(error) => {
                            for row in rows {
                                fail(pool, row, now_ms, &error, &mut report).await?;
                            }
                            continue;
                        }
                    };
                    let signal_id = input.id.clone();
                    match send(sender, &route, group, &input).await {
                        Ok(acceptance) => match settle(&acceptance) {
                            Settled::Accepted => {
                                for row in rows {
                                    mark_summary_sent(
                                        pool,
                                        &row.thread_id,
                                        &row.id,
                                        &signal_id,
                                        now_ms,
                                    )
                                    .await?;
                                    report.summarized.push(row.id.clone());
                                }
                            }
                            Settled::Pending => {}
                            Settled::Refused(error) => {
                                for row in rows {
                                    fail(pool, row, now_ms, &error, &mut report).await?;
                                }
                            }
                        },
                        Err(error) => {
                            for row in rows {
                                fail(pool, row, now_ms, &error, &mut report).await?;
                            }
                        }
                    }
                }
            }
        }
    }

    for row in &plan.ungrouped {
        let error = if row.agent_id.is_none() {
            format!("Notification {} is missing agentId", row.id)
        } else if row.resource_id.is_none() {
            format!("Notification {} is missing resourceId", row.id)
        } else {
            format!(
                "Notification {} cannot be summarized without agentId, resourceId, and threadId",
                row.id
            )
        };
        fail(pool, row, now_ms, &error, &mut report).await?;
    }
    Ok(report)
}

/// Dispatch uses the shipped default policy: join an active run, otherwise wake the thread.
async fn send<S: NotificationSender>(
    sender: &S,
    route: &Route,
    group: &DueGroup<'_>,
    input: &NotificationInput,
) -> Result<Acceptance, String> {
    let target = NotificationTarget {
        session_id: &route.session_id,
        thread_id: group.thread_id,
        resource_id: group.resource_id,
        user: &route.user,
        scopes: &route.scopes,
        require_claimed_owner: route.require_claimed_owner,
        active: ActiveBehavior::Deliver,
        idle: IdleBehavior::Wake,
    };
    sender
        .send_notification(input, &target)
        .await
        .map_err(|failure| failure.to_string())
}

/// How an acceptance settles a row, mirroring `sendNotificationRecord` and
/// `sendNotificationSummary` in the shipped core: any resolved acceptance counts,
/// except a refusal raised before the record is persisted (the row fails and retries)
/// and a deferral (the row stays pending with nothing written).
enum Settled {
    Accepted,
    Pending,
    Refused(String),
}

/// Refusals the sender returns before anything is persisted.
const REFUSED_BEFORE_PERSIST: [&str; 2] = ["owner-not-claimed", "missing-organization"];

fn settle(acceptance: &Acceptance) -> Settled {
    match acceptance {
        Acceptance::Delivered { .. } | Acceptance::Persisted | Acceptance::Discarded { .. } => {
            Settled::Accepted
        }
        Acceptance::Blocked { reason } if REFUSED_BEFORE_PERSIST.contains(&reason.as_str()) => {
            Settled::Refused(format!("Notification was refused: {reason}"))
        }
        Acceptance::Blocked { .. } => Settled::Accepted,
        Acceptance::Deferred { .. } => Settled::Pending,
    }
}

fn item_rows<'a>(item: &'a DueItem<'a>) -> Vec<&'a NotificationRow> {
    match item {
        DueItem::Individual(row) => vec![*row],
        DueItem::Summary(rows) => rows.clone(),
    }
}

async fn fail(
    pool: &PgPool,
    row: &NotificationRow,
    now_ms: i64,
    error: &str,
    report: &mut DispatchReport,
) -> Result<(), NotificationStoreError> {
    record_delivery_failure(pool, &row.thread_id, &row.id, now_ms, error, MAX_DELIVERY_ATTEMPTS)
        .await?;
    report.failed.push(row.id.clone());
    Ok(())
}
