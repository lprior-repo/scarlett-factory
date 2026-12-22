use std::{
    error::Error,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use scarlett_runtime::pg::source_control_session_audit::{
    ProjectSessionsAnnouncementScope, SourceControlSessionAuditKind,
    SourceControlSessionAuditStamp, mark_first_meaningful_exec, mark_first_message,
};
use scarlett_runtime::stream::event::decode;
use scarlett_runtime::stream::first_capture::FirstCapture;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

const DATABASE: &str = "factory_open_runs_disposable";
const DDL: &str = "CREATE TABLE source_control_sessions (id uuid NOT NULL PRIMARY KEY, session_id text NOT NULL UNIQUE, project_repository_id text NOT NULL, factory_project_id text, org_id text NOT NULL, user_id text NOT NULL, branch text NOT NULL, base_branch text NOT NULL, first_message_at timestamp with time zone, first_meaningful_exec_at timestamp with time zone, created_at timestamp with time zone NOT NULL, updated_at timestamp with time zone NOT NULL)";
static NEXT_SCHEMA_ID: AtomicU64 = AtomicU64::new(0);

type TestResult = Result<(), Box<dyn Error>>;

struct PgFixture {
    pool: PgPool,
    schema: String,
}

impl PgFixture {
    async fn destroy(self) -> TestResult {
        let drop_result = sqlx::query(&format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema))
            .execute(&self.pool)
            .await;
        self.pool.close().await;
        drop_result?;
        Ok(())
    }
}

struct StoredAudit {
    first_message_at: Option<String>,
    first_meaningful_exec_at: Option<String>,
    updated_at: String,
    message_matches_updated: bool,
    exec_matches_updated: bool,
    updated_after_seed: bool,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_linked_session_when_first_message_is_marked_then_it_stamps_once() -> TestResult {
    let fixture = fresh_pool().await?;
    let replay = verify_first_message(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_user_message_event_when_audit_is_consumed_then_it_stamps_the_session() -> TestResult
{
    let fixture = fresh_pool().await?;
    let exercise = async {
        seed_session(
            &fixture.pool,
            "00000000-0000-4000-8000-000000000001",
            "session-runtime-first-message",
            Some("project-1"),
        )
        .await?;

        let mut capture = FirstCapture::default();
        let event = decode(&serde_json::json!({
            "type": "message_start",
            "message": {"id": "message-1", "role": "user"}
        }))?;
        assert_eq!(
            capture
                .on_event_persisting_first_message(
                    &event,
                    &fixture.pool,
                    Some("session-runtime-first-message"),
                )
                .await,
            None,
            "the consumer must persist the first-message effect instead of returning it",
        );

        let stamped = sqlx::query_scalar::<_, bool>(
            "SELECT first_message_at IS NOT NULL FROM source_control_sessions WHERE session_id = $1",
        )
        .bind("session-runtime-first-message")
        .fetch_one(&fixture.pool)
        .await?;
        assert!(stamped, "user MessageStart must persist first_message_at");
        assert_eq!(
            mark_first_message(&fixture.pool, Some("session-runtime-first-message")).await?,
            None,
            "the event path must stamp before any direct mark call"
        );
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = fixture.destroy().await;
    exercise?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_linked_session_when_both_audit_kinds_are_marked_then_they_are_independent()
-> TestResult {
    let fixture = fresh_pool().await?;
    let replay = verify_stamp_independence(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_unlinked_session_when_both_kinds_are_marked_then_no_project_announcement_is_returned()
-> TestResult {
    let fixture = fresh_pool().await?;
    let replay = verify_unlinked_session(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_two_concurrent_first_message_calls_then_only_one_commit_returns_scope() -> TestResult
{
    let fixture = fresh_pool().await?;
    let replay = verify_concurrent_message_stamp(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_two_concurrent_first_exec_calls_then_only_one_commit_returns_scope() -> TestResult {
    let fixture = fresh_pool().await?;
    let replay = verify_concurrent_exec_stamp(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_scope_lookup_fails_before_commit_then_the_stamp_rolls_back() -> TestResult {
    let fixture = fresh_pool().await?;
    let replay = verify_scope_lookup_failure_rolls_back(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn given_missing_session_identity_or_unknown_session_then_no_stamp_is_written() -> TestResult
{
    let fixture = fresh_pool().await?;
    let replay = verify_missing_session(&fixture.pool).await;
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

async fn fresh_pool() -> Result<PgFixture, Box<dyn Error>> {
    let options = socket_options()?;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let sequence = NEXT_SCHEMA_ID.fetch_add(1, Ordering::Relaxed);
    let schema = format!(
        "session_audit_{}_{}_{}",
        std::process::id(),
        nonce,
        sequence
    );
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(move |connection, _metadata| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(PgFixture { pool, schema })
}

fn socket_options() -> Result<PgConnectOptions, Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_TEST_DISPOSABLE")?.as_str() != "yes" {
        return Err("SCARLETT_PG_TEST_DISPOSABLE must be yes".into());
    }
    let socket_dir = std::env::var("SCARLETT_PG_TEST_SOCKET_DIR")?;
    let path = Path::new(&socket_dir);
    if !path.is_absolute() || !path.is_dir() {
        return Err(
            "SCARLETT_PG_TEST_SOCKET_DIR must be an existing absolute Unix socket directory".into(),
        );
    }
    let port = match std::env::var("SCARLETT_PG_TEST_PORT") {
        Ok(port) => port.parse()?,
        Err(std::env::VarError::NotPresent) => 5432,
        Err(error) => return Err(Box::new(error)),
    };
    let username = std::env::var("SCARLETT_PG_TEST_USER")?;
    let password = std::env::var("SCARLETT_PG_TEST_PASSWORD")?;
    Ok(PgConnectOptions::new()
        .port(port)
        .host(&socket_dir)
        .database(DATABASE)
        .username(&username)
        .password(&password))
}

async fn verify_first_message(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000001",
        "session-linked",
        Some("project-1"),
    )
    .await?;
    let mut committed_reader = pool.acquire().await?;
    let when_first_message = mark_first_message(pool, Some("session-linked")).await?;
    let committed_from_other_connection = sqlx::query_scalar::<_, bool>(
        "SELECT first_message_at IS NOT NULL FROM source_control_sessions WHERE session_id = $1",
    )
    .bind("session-linked")
    .fetch_one(&mut *committed_reader)
    .await?;
    assert!(committed_from_other_connection);
    assert_eq!(
        when_first_message.as_ref().map(|stamp| stamp.kind),
        Some(SourceControlSessionAuditKind::FirstMessage)
    );
    assert_scope(
        when_first_message.as_ref(),
        Some("org-1"),
        Some("project-1"),
    );
    let then_first_state = stored_audit(pool, "session-linked").await?;
    assert!(then_first_state.first_message_at.is_some());
    assert!(then_first_state.first_meaningful_exec_at.is_none());
    assert!(then_first_state.message_matches_updated);
    assert!(then_first_state.updated_after_seed);

    let when_duplicate = mark_first_message(pool, Some("session-linked")).await?;
    assert_eq!(when_duplicate, None);
    let then_duplicate_state = stored_audit(pool, "session-linked").await?;
    assert_eq!(
        then_duplicate_state.first_message_at,
        then_first_state.first_message_at
    );
    assert_eq!(then_duplicate_state.updated_at, then_first_state.updated_at);
    Ok(())
}

async fn verify_stamp_independence(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000001",
        "session-linked",
        Some("project-1"),
    )
    .await?;
    let when_message = mark_first_message(pool, Some("session-linked")).await?;
    let then_message = stored_audit(pool, "session-linked").await?;
    reset_updated_at(pool, "session-linked").await?;

    let when_exec = mark_first_meaningful_exec(pool, Some("session-linked")).await?;
    assert_eq!(
        when_exec.as_ref().map(|stamp| stamp.kind),
        Some(SourceControlSessionAuditKind::FirstMeaningfulExec)
    );
    assert_scope(when_exec.as_ref(), Some("org-1"), Some("project-1"));
    let then_exec = stored_audit(pool, "session-linked").await?;
    assert_eq!(then_exec.first_message_at, then_message.first_message_at);
    assert!(then_exec.first_meaningful_exec_at.is_some());
    assert!(then_exec.exec_matches_updated);
    assert!(then_exec.updated_after_seed);
    let when_duplicate_exec = mark_first_meaningful_exec(pool, Some("session-linked")).await?;
    assert_eq!(when_duplicate_exec, None);
    let then_duplicate_exec = stored_audit(pool, "session-linked").await?;
    assert_eq!(
        then_duplicate_exec.first_meaningful_exec_at,
        then_exec.first_meaningful_exec_at
    );
    assert_eq!(then_duplicate_exec.updated_at, then_exec.updated_at);
    assert_scope(when_message.as_ref(), Some("org-1"), Some("project-1"));
    Ok(())
}

async fn verify_unlinked_session(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000002",
        "session-unlinked",
        None,
    )
    .await?;
    let when_exec = mark_first_meaningful_exec(pool, Some("session-unlinked")).await?;
    assert_scope(when_exec.as_ref(), Some("org-1"), None);
    let then_exec = stored_audit(pool, "session-unlinked").await?;
    reset_updated_at(pool, "session-unlinked").await?;

    let when_message = mark_first_message(pool, Some("session-unlinked")).await?;
    assert_scope(when_message.as_ref(), Some("org-1"), None);
    let then_message = stored_audit(pool, "session-unlinked").await?;
    assert_eq!(
        then_message.first_meaningful_exec_at,
        then_exec.first_meaningful_exec_at
    );
    assert!(then_message.first_message_at.is_some());
    assert!(then_message.message_matches_updated);
    assert!(then_message.updated_after_seed);
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000005",
        "session-empty-project",
        Some(""),
    )
    .await?;
    let when_empty_project = mark_first_message(pool, Some("session-empty-project")).await?;
    assert_eq!(
        when_empty_project.as_ref().map(|stamp| stamp.kind),
        Some(SourceControlSessionAuditKind::FirstMessage)
    );
    assert_scope(when_empty_project.as_ref(), Some("org-1"), None);
    let then_empty_project = stored_audit(pool, "session-empty-project").await?;
    assert!(then_empty_project.first_message_at.is_some());
    Ok(())
}

async fn verify_concurrent_message_stamp(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000003",
        "session-message-race",
        Some("project-1"),
    )
    .await?;
    let (left, right) = tokio::join!(
        mark_first_message(pool, Some("session-message-race")),
        mark_first_message(pool, Some("session-message-race")),
    );
    let changed = match (left?, right?) {
        (Some(stamp), None) | (None, Some(stamp)) => stamp,
        _ => return Err("concurrent first-message stamps must return one scope".into()),
    };
    assert_eq!(changed.kind, SourceControlSessionAuditKind::FirstMessage);
    assert_eq!(
        changed.post_commit_announcement,
        Some(ProjectSessionsAnnouncementScope {
            org_id: "org-1".to_owned(),
            factory_project_id: "project-1".to_owned(),
        })
    );
    let then_state = stored_audit(pool, "session-message-race").await?;
    assert!(then_state.message_matches_updated);
    assert!(then_state.first_message_at.is_some());
    Ok(())
}

async fn verify_concurrent_exec_stamp(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000006",
        "session-exec-race",
        Some("project-1"),
    )
    .await?;
    let (left, right) = tokio::join!(
        mark_first_meaningful_exec(pool, Some("session-exec-race")),
        mark_first_meaningful_exec(pool, Some("session-exec-race")),
    );
    let changed = match (left?, right?) {
        (Some(stamp), None) | (None, Some(stamp)) => stamp,
        _ => return Err("concurrent first-exec stamps must return one scope".into()),
    };
    assert_eq!(
        changed.kind,
        SourceControlSessionAuditKind::FirstMeaningfulExec
    );
    assert_eq!(
        changed.post_commit_announcement,
        Some(ProjectSessionsAnnouncementScope {
            org_id: "org-1".to_owned(),
            factory_project_id: "project-1".to_owned(),
        })
    );
    let then_state = stored_audit(pool, "session-exec-race").await?;
    assert!(then_state.exec_matches_updated);
    assert!(then_state.first_meaningful_exec_at.is_some());
    Ok(())
}

async fn verify_scope_lookup_failure_rolls_back(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000007",
        "session-scope-failure",
        Some("project-1"),
    )
    .await?;
    let before = stored_audit(pool, "session-scope-failure").await?;
    sqlx::query(
        "ALTER TABLE source_control_sessions RENAME COLUMN factory_project_id TO unavailable_project_id",
    )
    .execute(pool)
    .await?;
    let failed = mark_first_message(pool, Some("session-scope-failure")).await;
    sqlx::query(
        "ALTER TABLE source_control_sessions RENAME COLUMN unavailable_project_id TO factory_project_id",
    )
    .execute(pool)
    .await?;
    assert!(matches!(
        failed,
        Err(scarlett_runtime::pg::source_control_session_audit::SourceControlSessionAuditError::Database(_))
    ));
    let after_failure = stored_audit(pool, "session-scope-failure").await?;
    assert!(after_failure.first_message_at.is_none());
    assert_eq!(after_failure.updated_at, before.updated_at);
    let retry = mark_first_message(pool, Some("session-scope-failure")).await?;
    assert_scope(retry.as_ref(), Some("org-1"), Some("project-1"));
    assert_eq!(
        mark_first_message(pool, Some("session-scope-failure")).await?,
        None
    );
    Ok(())
}

async fn verify_missing_session(pool: &PgPool) -> TestResult {
    seed_session(
        pool,
        "00000000-0000-4000-8000-000000000004",
        "session-known",
        Some("project-1"),
    )
    .await?;
    let given_state = stored_audit(pool, "session-known").await?;
    assert_eq!(mark_first_message(pool, None).await?, None);
    assert_eq!(
        mark_first_message(pool, Some("session-missing")).await?,
        None
    );
    assert_eq!(
        mark_first_meaningful_exec(pool, Some("session-missing")).await?,
        None
    );
    let then_state = stored_audit(pool, "session-known").await?;
    assert_eq!(then_state.first_message_at, given_state.first_message_at);
    assert_eq!(
        then_state.first_meaningful_exec_at,
        given_state.first_meaningful_exec_at
    );
    assert_eq!(then_state.updated_at, given_state.updated_at);
    assert_eq!(session_count(pool).await?, 1);
    Ok(())
}

async fn seed_session(
    pool: &PgPool,
    id: &str,
    session_id: &str,
    factory_project_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, created_at, updated_at) VALUES ($1::uuid, $2, 'repository-1', $3, 'org-1', 'user-1', 'branch-1', 'main', TIMESTAMPTZ '2000-01-01 00:00:00+00', TIMESTAMPTZ '2000-01-01 00:00:00+00')")
        .bind(id)
        .bind(session_id)
        .bind(factory_project_id)
        .execute(pool)
        .await
        .map(|_| ())
}

async fn reset_updated_at(pool: &PgPool, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE source_control_sessions SET updated_at = TIMESTAMPTZ '2001-01-01 00:00:00+00' WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await
        .map(|_| ())
}

async fn stored_audit(pool: &PgPool, session_id: &str) -> Result<StoredAudit, sqlx::Error> {
    let row = sqlx::query_as::<
        _,
        (
            Option<String>,
            Option<String>,
            String,
            bool,
            bool,
            bool,
        ),
    >("SELECT first_message_at::text AS first_message_at, first_meaningful_exec_at::text AS first_meaningful_exec_at, updated_at::text AS updated_at, COALESCE(first_message_at = updated_at, FALSE) AS message_matches_updated, COALESCE(first_meaningful_exec_at = updated_at, FALSE) AS exec_matches_updated, updated_at > TIMESTAMPTZ '2001-01-01 00:00:00+00' AS updated_after_seed FROM source_control_sessions WHERE session_id = $1")
    .bind(session_id)
    .fetch_one(pool)
    .await?;
    Ok(StoredAudit {
        first_message_at: row.0,
        first_meaningful_exec_at: row.1,
        updated_at: row.2,
        message_matches_updated: row.3,
        exec_matches_updated: row.4,
        updated_after_seed: row.5,
    })
}

async fn session_count(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM source_control_sessions")
        .fetch_one(pool)
        .await
}

fn assert_scope(
    stamp: Option<&SourceControlSessionAuditStamp>,
    org_id: Option<&str>,
    factory_project_id: Option<&str>,
) {
    let expected = match (org_id, factory_project_id) {
        (Some(org_id), Some(factory_project_id)) => Some(ProjectSessionsAnnouncementScope {
            org_id: org_id.to_owned(),
            factory_project_id: factory_project_id.to_owned(),
        }),
        _ => None,
    };
    assert_eq!(
        stamp.and_then(|change| change.post_commit_announcement.as_ref()),
        expected.as_ref()
    );
}
