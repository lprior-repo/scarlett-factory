//! Due-notification dispatch against a real PostgreSQL store: sender ordering, the summary hold
//! rule, failed-attempt bookkeeping, and a pending retry surviving a pool restart. The sender and
//! route resolver are in-process fakes; no session, workflow or provider runs.
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test --test notification_dispatch_pg -- --ignored`.
//! The variable must name a disposable database; each test uses its own schema.

use std::collections::VecDeque;
use std::error::Error;
use std::sync::{Mutex, MutexGuard, PoisonError};

use dev::session_runtime::notification_dispatch::{
    DispatchReport, DispatchRoutes, MAX_DELIVERY_ATTEMPTS, Route, dispatch_due,
};
use factory_integration_core::Failure;
use factory_integration_core::notification_sender::{
    Acceptance, NotificationInput, NotificationSender, NotificationTarget,
};
use factory_integration_core::subscription_session::RequestUser;
use mastra_pg::notifications::{
    DueQuery, NewNotification, NotificationRow, NotificationStatus, NotificationStoreError,
    create_or_coalesce, get, list_due, mark_summary_sent,
};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

type TestResult = Result<(), Box<dyn Error>>;

const DDL: &str = include_str!("../../mastra-pg/tests/fixtures/mastra_notifications.sql");
const NOW: i64 = 1_700_000_000_000;
const DUE_AT: i64 = NOW - 1_000;
const AGENT: &str = "agent-1";
const RESOURCE: &str = "res-1";
const THREAD: &str = "thread-1";

fn database_url() -> Result<String, Box<dyn Error>> {
    std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database".into())
}

async fn pool_for(schema: &str, max_connections: u32) -> Result<PgPool, Box<dyn Error>> {
    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&database_url()?)
        .await?;
    Ok(pool)
}

async fn fresh_pool(schema: &str, max_connections: u32) -> Result<PgPool, Box<dyn Error>> {
    let admin = PgPool::connect(&database_url()?).await?;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;
    let pool = pool_for(schema, max_connections).await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(pool)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store_failure(error: NotificationStoreError) -> Failure {
    Failure(error.to_string())
}

async fn insert_at(
    pool: &PgPool,
    id: &str,
    priority: Option<&str>,
    summary_at_ms: Option<i64>,
) -> Result<NotificationRow, Box<dyn Error>> {
    let row = create_or_coalesce(
        pool,
        &NewNotification {
            id,
            thread_id: THREAD,
            source: "gitlab",
            kind: "mention",
            priority,
            summary: "summary",
            payload: None,
            resource_id: Some(RESOURCE),
            agent_id: Some(AGENT),
            source_id: Some("src-1"),
            dedupe_key: None,
            coalesce_key: None,
            attributes: None,
            metadata: None,
            deliver_at_ms: Some(DUE_AT),
            summary_at_ms,
            delivery_reason: None,
            now_ms: NOW,
        },
    )
    .await?;
    Ok(row)
}

async fn insert(
    pool: &PgPool,
    id: &str,
    priority: Option<&str>,
) -> Result<NotificationRow, Box<dyn Error>> {
    insert_at(pool, id, priority, None).await
}

async fn pass<S: NotificationSender, R: DispatchRoutes>(
    pool: &PgPool,
    sender: &S,
    routes: &R,
) -> Result<DispatchReport, Box<dyn Error>> {
    let query = DueQuery {
        now_ms: NOW,
        agent_id: None,
        resource_id: None,
        limit: None,
    };
    Ok(dispatch_due(pool, sender, routes, query).await?)
}

#[derive(Clone)]
enum Step {
    Accept,
    Reply(Acceptance),
    Fail(&'static str),
}

struct Observed {
    row: Option<NotificationRow>,
}

/// Scripted sender. Each call reads the stored row before answering, so tests can see the state
/// the sender observed. Steps run out into `Accept`.
struct FakeSender {
    pool: PgPool,
    steps: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Observed>>,
}

impl FakeSender {
    fn new(pool: &PgPool, steps: Vec<Step>) -> Self {
        Self {
            pool: pool.clone(),
            steps: Mutex::new(steps.into()),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        lock(&self.seen).len()
    }
}

impl NotificationSender for FakeSender {
    async fn send_notification(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> Result<Acceptance, Failure> {
        let row = get(&self.pool, target.thread_id, &notification.id)
            .await
            .map_err(store_failure)?;
        lock(&self.seen).push(Observed { row });
        let step = lock(&self.steps).pop_front().unwrap_or(Step::Accept);
        match step {
            Step::Accept => Ok(Acceptance::Delivered { run_id: None }),
            Step::Reply(acceptance) => Ok(acceptance),
            Step::Fail(message) => Err(Failure(message.to_owned())),
        }
    }
}

struct FakeRoutes {
    thread_active: bool,
}

impl DispatchRoutes for FakeRoutes {
    async fn route(
        &self,
        _agent_id: &str,
        _resource_id: &str,
        _thread_id: &str,
    ) -> Result<Route, Failure> {
        Ok(Route {
            session_id: "session-1".to_owned(),
            user: RequestUser {
                workos_id: Some("workos-1".to_owned()),
                organization_id: "org-1".to_owned(),
            },
            scopes: Vec::new(),
            require_claimed_owner: false,
            thread_active: self.thread_active,
        })
    }
}

async fn stored(pool: &PgPool, id: &str) -> Result<NotificationRow, Box<dyn Error>> {
    Ok(get(pool, THREAD, id)
        .await?
        .ok_or("notification row missing")?)
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn row_is_pending_while_sender_runs_and_delivered_only_after_acceptance() -> TestResult {
    let pool = fresh_pool("disp_accept", 2).await?;
    insert(&pool, "n-accept", Some("medium")).await?;
    let sender = FakeSender::new(&pool, vec![]);

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert_eq!(report.delivered, vec!["n-accept".to_owned()]);
    assert!(report.failed.is_empty());
    {
        let seen = lock(&sender.seen);
        assert_eq!(seen.len(), 1);
        let during = seen[0].row.as_ref().ok_or("row missing during send")?;
        assert_eq!(during.status, NotificationStatus::Pending);
        assert_eq!(during.delivered_signal_id, None);
    }
    let after = stored(&pool, "n-accept").await?;
    assert_eq!(after.status, NotificationStatus::Delivered);
    assert_eq!(
        after.delivered_signal_id.as_deref(),
        Some("notification:n-accept")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn high_priority_row_with_sent_summary_waits_while_thread_is_active() -> TestResult {
    let pool = fresh_pool("disp_hold", 2).await?;
    insert(&pool, "n-hold", Some("high")).await?;
    mark_summary_sent(&pool, THREAD, "n-hold", "summary-sig-1", NOW).await?;
    let sender = FakeSender::new(&pool, vec![]);

    let held = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: true,
        },
    )
    .await?;
    assert!(held.delivered.is_empty());
    assert!(held.failed.is_empty());
    assert_eq!(sender.calls(), 0);
    assert_eq!(
        stored(&pool, "n-hold").await?.status,
        NotificationStatus::Pending
    );

    let sent = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;
    assert_eq!(sent.delivered, vec!["n-hold".to_owned()]);
    assert_eq!(sender.calls(), 1);
    assert_eq!(
        stored(&pool, "n-hold").await?.status,
        NotificationStatus::Delivered
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn failed_send_keeps_row_pending_and_records_the_attempt() -> TestResult {
    let pool = fresh_pool("disp_fail", 2).await?;
    insert(&pool, "n-fail", Some("medium")).await?;
    let sender = FakeSender::new(&pool, vec![Step::Fail("boom")]);

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert!(report.delivered.is_empty());
    assert_eq!(report.failed, vec!["n-fail".to_owned()]);
    let row = stored(&pool, "n-fail").await?;
    assert_eq!(row.status, NotificationStatus::Pending);
    assert_eq!(row.delivery_attempts, 1);
    assert_eq!(row.last_delivery_error.as_deref(), Some("boom"));
    assert_eq!(row.delivered_signal_id, None);
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn row_is_marked_failed_after_max_delivery_attempts() -> TestResult {
    let pool = fresh_pool("disp_max", 2).await?;
    insert(&pool, "n-max", Some("medium")).await?;
    let steps = vec![Step::Fail("boom"); MAX_DELIVERY_ATTEMPTS as usize];
    let sender = FakeSender::new(&pool, steps);
    let routes = FakeRoutes {
        thread_active: false,
    };

    for attempt in 1..MAX_DELIVERY_ATTEMPTS {
        pass(&pool, &sender, &routes).await?;
        let row = stored(&pool, "n-max").await?;
        assert_eq!(row.status, NotificationStatus::Pending);
        assert_eq!(row.delivery_attempts, attempt);
    }

    let last = pass(&pool, &sender, &routes).await?;
    assert_eq!(last.failed, vec!["n-max".to_owned()]);
    let row = stored(&pool, "n-max").await?;
    assert_eq!(row.status, NotificationStatus::Failed);
    assert_eq!(row.delivery_attempts, MAX_DELIVERY_ATTEMPTS);

    let after = pass(&pool, &sender, &routes).await?;
    assert!(after.delivered.is_empty());
    assert!(after.failed.is_empty());
    assert_eq!(sender.calls(), MAX_DELIVERY_ATTEMPTS as usize);
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn pending_retry_survives_pool_restart_and_delivers_on_next_pass() -> TestResult {
    let pool = fresh_pool("disp_restart", 2).await?;
    insert(&pool, "n-restart", Some("medium")).await?;
    {
        let failing = FakeSender::new(&pool, vec![Step::Fail("boom")]);
        let report = pass(
            &pool,
            &failing,
            &FakeRoutes {
                thread_active: false,
            },
        )
        .await?;
        assert_eq!(report.failed, vec!["n-restart".to_owned()]);
    }
    pool.close().await;

    let pool = pool_for("disp_restart", 2).await?;
    let row = stored(&pool, "n-restart").await?;
    assert_eq!(row.status, NotificationStatus::Pending);
    assert_eq!(row.delivery_attempts, 1);
    assert_eq!(row.last_delivery_error.as_deref(), Some("boom"));
    let due = list_due(
        &pool,
        DueQuery {
            now_ms: NOW,
            agent_id: None,
            resource_id: None,
            limit: None,
        },
    )
    .await?;
    assert_eq!(
        due.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        vec!["n-restart"]
    );

    let retry = FakeSender::new(&pool, vec![]);
    let report = pass(
        &pool,
        &retry,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;
    assert_eq!(report.delivered, vec!["n-restart".to_owned()]);
    assert_eq!(retry.calls(), 1);
    let row = stored(&pool, "n-restart").await?;
    assert_eq!(row.status, NotificationStatus::Delivered);
    assert_eq!(
        row.delivered_signal_id.as_deref(),
        Some("notification:n-restart")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn persisted_individual_acceptance_marks_row_delivered() -> TestResult {
    let pool = fresh_pool("disp_persist", 2).await?;
    insert(&pool, "n-persist", Some("medium")).await?;
    let sender = FakeSender::new(&pool, vec![Step::Reply(Acceptance::Persisted)]);

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert_eq!(report.delivered, vec!["n-persist".to_owned()]);
    assert!(report.failed.is_empty());
    let row = stored(&pool, "n-persist").await?;
    assert_eq!(row.status, NotificationStatus::Delivered);
    assert_eq!(
        row.delivered_signal_id.as_deref(),
        Some("notification:n-persist")
    );
    assert_eq!(row.last_delivery_error, None);
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn persist_only_all_low_summary_stays_pending_until_next_pass_delivers_it() -> TestResult {
    let pool = fresh_pool("disp_summary", 2).await?;
    insert_at(&pool, "n-low-a", Some("low"), Some(DUE_AT)).await?;
    insert_at(&pool, "n-low-b", Some("low"), Some(DUE_AT)).await?;
    let sender = FakeSender::new(&pool, vec![Step::Reply(Acceptance::Persisted)]);

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert!(report.delivered.is_empty());
    assert!(report.failed.is_empty());
    let mut summarized = report.summarized.clone();
    summarized.sort();
    assert_eq!(summarized, vec!["n-low-a".to_owned(), "n-low-b".to_owned()]);
    assert_eq!(sender.calls(), 1);
    let mut signal_ids = Vec::new();
    for id in ["n-low-a", "n-low-b"] {
        let row = stored(&pool, id).await?;
        assert_eq!(row.status, NotificationStatus::Pending);
        assert_eq!(row.delivered_signal_id, None);
        assert_eq!(row.summary_at_ms, None);
        let signal = row.summary_signal_id.ok_or("summarySignalId missing")?;
        assert!(
            signal.starts_with("notification-summary:thread-1:"),
            "unexpected summary signal {signal}"
        );
        signal_ids.push(signal);
    }
    assert_eq!(signal_ids[0], signal_ids[1]);

    let next = FakeSender::new(&pool, vec![]);
    let report = pass(
        &pool,
        &next,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;
    let mut delivered = report.delivered.clone();
    delivered.sort();
    assert_eq!(delivered, vec!["n-low-a".to_owned(), "n-low-b".to_owned()]);
    assert!(report.summarized.is_empty());
    assert_eq!(next.calls(), 2);
    for id in ["n-low-a", "n-low-b"] {
        let row = stored(&pool, id).await?;
        assert_eq!(row.status, NotificationStatus::Delivered);
        assert_eq!(
            row.delivered_signal_id.as_deref(),
            Some(format!("notification:{id}").as_str())
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn discarded_acceptance_marks_row_delivered() -> TestResult {
    let pool = fresh_pool("disp_discard", 2).await?;
    insert(&pool, "n-discard", Some("medium")).await?;
    let sender = FakeSender::new(
        &pool,
        vec![Step::Reply(Acceptance::Discarded {
            reason: "idle-discard".to_owned(),
        })],
    );

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert_eq!(report.delivered, vec!["n-discard".to_owned()]);
    assert!(report.failed.is_empty());
    let row = stored(&pool, "n-discard").await?;
    assert_eq!(row.status, NotificationStatus::Delivered);
    assert_eq!(
        row.delivered_signal_id.as_deref(),
        Some("notification:n-discard")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn owner_and_organization_refusals_fail_the_attempt_and_stay_due() -> TestResult {
    let pool = fresh_pool("disp_refused", 2).await?;
    insert(&pool, "n-refused", Some("medium")).await?;
    let sender = FakeSender::new(
        &pool,
        vec![
            Step::Reply(Acceptance::Blocked {
                reason: "owner-not-claimed".to_owned(),
            }),
            Step::Reply(Acceptance::Blocked {
                reason: "missing-organization".to_owned(),
            }),
        ],
    );
    let routes = FakeRoutes {
        thread_active: false,
    };

    let first = pass(&pool, &sender, &routes).await?;
    assert_eq!(first.failed, vec!["n-refused".to_owned()]);
    let row = stored(&pool, "n-refused").await?;
    assert_eq!(row.status, NotificationStatus::Pending);
    assert_eq!(row.delivery_attempts, 1);
    assert_eq!(
        row.last_delivery_error.as_deref(),
        Some("Notification was refused: owner-not-claimed")
    );
    assert_eq!(row.delivered_signal_id, None);

    let second = pass(&pool, &sender, &routes).await?;
    assert_eq!(second.failed, vec!["n-refused".to_owned()]);
    let row = stored(&pool, "n-refused").await?;
    assert_eq!(row.status, NotificationStatus::Pending);
    assert_eq!(row.delivery_attempts, 2);
    assert_eq!(
        row.last_delivery_error.as_deref(),
        Some("Notification was refused: missing-organization")
    );

    let third = pass(&pool, &sender, &routes).await?;
    assert_eq!(third.delivered, vec!["n-refused".to_owned()]);
    assert_eq!(
        stored(&pool, "n-refused").await?.status,
        NotificationStatus::Delivered
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn other_blocked_acceptance_settles_as_delivered() -> TestResult {
    let pool = fresh_pool("disp_other_block", 2).await?;
    insert(&pool, "n-other", Some("medium")).await?;
    let sender = FakeSender::new(
        &pool,
        vec![Step::Reply(Acceptance::Blocked {
            reason: "thread-busy".to_owned(),
        })],
    );

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert_eq!(report.delivered, vec!["n-other".to_owned()]);
    assert!(report.failed.is_empty());
    assert_eq!(
        stored(&pool, "n-other").await?.status,
        NotificationStatus::Delivered
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs SCARLETT_PG_TEST_URL"]
async fn deferred_acceptance_leaves_row_unwritten() -> TestResult {
    // Native internal state only: no shipped JS producer of Deferred was found, so this pins the
    // Rust dispatcher's choice and does not claim JS parity.
    let pool = fresh_pool("disp_defer", 2).await?;
    insert(&pool, "n-defer", Some("medium")).await?;
    let before = stored(&pool, "n-defer").await?;
    let sender = FakeSender::new(
        &pool,
        vec![Step::Reply(Acceptance::Deferred {
            deliver_at_ms: (NOW + 60_000) as u64,
        })],
    );

    let report = pass(
        &pool,
        &sender,
        &FakeRoutes {
            thread_active: false,
        },
    )
    .await?;

    assert_eq!(report, DispatchReport::default());
    assert_eq!(sender.calls(), 1);
    assert_eq!(stored(&pool, "n-defer").await?, before);
    Ok(())
}
