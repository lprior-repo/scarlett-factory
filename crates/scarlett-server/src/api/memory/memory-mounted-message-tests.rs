use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::{error::Error, sync::Arc, time::Duration};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const ALIASES: [&str; 1] = [""];
const ORG: &str = "local";
const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_ORG: &str = "memory-other-org";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";
const BLOCKER_APP: &str = "raw-test-blocker";
const OBSERVER_APP: &str = "raw-test-observer";

#[path = "memory-mounted-thread-delete-tests.rs"]
mod thread_delete;

struct Fixture {
    router: Router,
    pool: PgPool,
    blocker: PgPool,
    observer: PgPool,
    _stop: watch::Sender<bool>,
    _db: ReplayDb,
}

struct Blocker {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    pid: i32,
}

impl Blocker {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let mut tx = pool.begin().await?;
        let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await?;
        Ok(Self { tx, pid })
    }

    async fn lock_thread(&mut self, thread_id: &str) -> Result<(), Box<dyn Error + Send + Sync>> {
        sqlx::query(r#"SELECT id, "resourceId" FROM scarlett_threads WHERE id = $1 FOR UPDATE"#)
            .bind(thread_id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    async fn lock_message(&mut self, id: &str) -> Result<(), Box<dyn Error + Send + Sync>> {
        sqlx::query(r#"SELECT id FROM scarlett_messages WHERE id = $1 FOR UPDATE"#)
            .bind(id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
}

async fn fixture() -> Result<Fixture, Box<dyn Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::uuid, $2, 'local', 'Memory fixture') ON CONFLICT (id) DO NOTHING")
        .bind(PROJECT)
        .bind(ORG)
        .execute(&storage.pool)
        .await?;
    let (stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
    .layer(Extension(super::scope_testing::principal(ORG, PROJECT)));
    let pool = PgPool::connect(&db.url()).await?;
    let blocker = named_pool(&db.url(), BLOCKER_APP).await?;
    let observer = named_pool(&db.url(), OBSERVER_APP).await?;
    Ok(Fixture {
        router,
        pool,
        blocker,
        observer,
        _stop: stop,
        _db: db,
    })
}

async fn named_pool(url: &str, app: &str) -> Result<PgPool, Box<dyn Error + Send + Sync>> {
    let url = format!("{url}&application_name={app}");
    Ok(PgPool::connect(&url).await?)
}

type MountedResult = Result<(StatusCode, Value), Box<dyn Error + Send + Sync>>;

struct RequestTask(tokio::task::JoinHandle<MountedResult>);

impl Drop for RequestTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn post(router: &Router, path: &str, body: Value) -> RequestTask {
    request(router, Method::POST, path, Body::from(body.to_string()))
}

fn request(router: &Router, method: Method, path: &str, body: Body) -> RequestTask {
    let router = router.clone();
    let path = path.to_owned();
    RequestTask(tokio::spawn(async move {
        let project = uuid::Uuid::parse_str(PROJECT)?;
        let request = axum::http::Request::builder()
            .extension(crate::connection_metadata::loopback())
            .extension(crate::units::contract::principal::ApiPrincipal::local(
                vec![project],
                Some(project),
            ))
            .extension(crate::units::contract::project::ProjectScope::new(ORG, project))
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-scarlett-project", PROJECT)
            .header("content-type", "application/json")
            .body(body)?;
        let response = router.oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        Ok::<(StatusCode, Value), Box<dyn Error + Send + Sync>>((status, value))
    }))
}

async fn join_bounded(mut task: RequestTask) -> MountedResult {
    match tokio::time::timeout(Duration::from_secs(15), &mut task.0).await {
        Ok(result) => result?,
        Err(_) => {
            task.0.abort();
            let _ = (&mut task.0).await;
            Err("mounted request timed out".into())
        }
    }
}

async fn wait_blocked(
    observer: &PgPool,
    query_pattern: &str,
    blocker_pid: i32,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let rows = sqlx::query(
            r#"SELECT pg_blocking_pids(pid) AS blockers FROM pg_stat_activity
               WHERE wait_event_type = 'Lock'
                 AND query ILIKE $1
                 AND application_name NOT IN ($2, $3)"#,
        )
        .bind(query_pattern)
        .bind(BLOCKER_APP)
        .bind(OBSERVER_APP)
        .fetch_all(observer)
        .await?;
        for row in rows {
            let blockers: Vec<i32> = row.try_get("blockers")?;
            if blockers.contains(&blocker_pid) {
                return Ok(());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "request never blocked by pid {blocker_pid} on pattern {query_pattern}"
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn seed_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
           VALUES ($1, $2, 'mounted fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW(), $3, $4)"#,
    )
    .bind(id)
    .bind(resource)
    .bind(ORG)
    .bind(uuid::Uuid::parse_str(PROJECT).unwrap())
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_message(
    pool: &PgPool,
    id: &str,
    thread_id: &str,
    resource: &str,
    role: &str,
    content: &str,
    created_at: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId", org_id, project_id)
           VALUES ($1, $2, $3, $4, 'v2', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(content)
    .bind(role)
    .bind(created_at)
    .bind(resource)
    .bind(ORG)
    .bind(uuid::Uuid::parse_str(PROJECT).unwrap())
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_message_on(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    id: &str,
    thread_id: &str,
    resource: &str,
    role: &str,
    content: &str,
    created_at: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId", org_id, project_id)
           VALUES ($1, $2, $3, $4, 'v2', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(content)
    .bind(role)
    .bind(created_at)
    .bind(resource)
    .bind(ORG)
    .bind(uuid::Uuid::parse_str(PROJECT).unwrap())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn thread_updated_at(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Option<String>, Box<dyn Error + Send + Sync>> {
    Ok(
        sqlx::query_scalar::<_, String>(
            r#"SELECT to_char("updatedAtZ", 'YYYY-MM-DD HH24:MI:SS.US') FROM scarlett_threads WHERE id = $1"#,
        )
        .bind(thread_id)
        .fetch_optional(pool)
        .await?,
    )
}

async fn message_row(
    pool: &PgPool,
    id: &str,
) -> Result<Option<Value>, Box<dyn Error + Send + Sync>> {
    Ok(
        sqlx::query_scalar::<_, Value>(
            r#"SELECT json_build_object(
                 'id', id, 'threadId', thread_id, 'resourceId', "resourceId",
                 'role', role, 'content', content::json,
                 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                 'type', type)
               FROM scarlett_messages WHERE id = $1"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?,
    )
}

fn save_body(messages: Value) -> Value {
    json!({"messages": messages})
}

fn delete_body(ids: Value) -> Value {
    json!({"messageIds": ids})
}

fn save_path(alias: &str) -> String {
    format!("/api/memory{alias}/save-messages?agentId=code-agent")
}

fn delete_path(alias: &str) -> String {
    format!("/api/memory{alias}/messages/delete?agentId=code-agent")
}

#[tokio::test]
async fn deleting_missing_thread_preserves_orphans_in_all_projects() -> Result<(), Box<dyn Error + Send + Sync>>
{
    let fx = fixture().await?;
    seed_message(
        &fx.pool,
        "own-orphan",
        "missing-parent",
        "local",
        "user",
        r#""remove""#,
        "2025-01-01T00:00:00Z",
    )
    .await?;
    sqlx::query(r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId", org_id, project_id) VALUES ('other-orphan', 'missing-parent', '"keep"', 'user', 'v2', NOW(), NOW(), 'local', $1, $2)"#)
        .bind(ORG)
        .bind(uuid::Uuid::parse_str(OTHER_PROJECT).unwrap())
        .execute(&fx.pool)
        .await?;
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::DELETE,
        "/api/memory/threads/missing-parent?agentId=code-agent",
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(message_row(&fx.pool, "own-orphan").await?.is_some());
    assert!(message_row(&fx.pool, "other-orphan").await?.is_some());
    Ok(())
}

#[tokio::test]
async fn delete_keeps_an_id_inserted_after_discovery() -> Result<(), Box<dyn Error + Send + Sync>> {
    for alias in ALIASES {
        let fx = fixture().await?;
        seed_thread(&fx.pool, "dl-parent-a", "local").await?;
        seed_message(
            &fx.pool,
            "dl-anchor",
            "dl-parent-a",
            "local",
            "user",
            r#"{"format":2,"parts":[{"type":"text","text":"anchor"}]}"#,
            "2025-03-01T00:00:00.000Z",
        )
        .await?;
        let before = thread_updated_at(&fx.pool, "dl-parent-a").await?;

        let mut blocker = Blocker::new(&fx.blocker).await?;
        blocker.lock_thread("dl-parent-a").await?;
        let handle = post(
            &fx.router,
            &delete_path(alias),
            delete_body(json!(["dl-anchor", "dl-late"])),
        )
        .await;
        wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
        insert_message_on(
            &mut blocker.tx,
            "dl-late",
            "dl-parent-a",
            "local",
            "user",
            r#"{"format":2,"parts":[{"type":"text","text":"late"}]}"#,
            "2025-03-02T00:00:00.000Z",
        )
        .await?;
        blocker.tx.commit().await?;
        let (status, body) = join_bounded(handle).await?;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"success": true, "message": "2 messages deleted successfully"})
        );
        assert!(message_row(&fx.pool, "dl-anchor").await?.is_none());
        let late = message_row(&fx.pool, "dl-late")
            .await?
            .expect("late row inserted after discovery must survive");
        assert_eq!(late["threadId"], json!("dl-parent-a"));
        assert_eq!(late["resourceId"], json!("local"));
        assert_eq!(late["role"], json!("user"));
        assert_eq!(late["createdAt"], json!("2025-03-02T00:00:00.000Z"));
        assert_eq!(
            late["content"],
            json!({"format":2,"parts":[{"type":"text","text":"late"}]})
        );
        assert_eq!(thread_updated_at(&fx.pool, "dl-parent-a").await?, before);
    }
    Ok(())
}

#[tokio::test]
async fn save_does_not_upsert_a_late_same_scope_winner() -> Result<(), Box<dyn Error + Send + Sync>>
{
    for alias in ALIASES {
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "sv-b", "local").await?;
            let before = thread_updated_at(&fx.pool, "sv-b").await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_thread("sv-b").await?;
            let handle = post(
                &fx.router,
                &save_path(alias),
                save_body(json!([
                    {"id": "sv-sentinel-1", "threadId": "sv-b", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"sentinel"}]}},
                    {"id": "sv-late-1", "threadId": "sv-b", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"request-late"}]}}
                ])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
            insert_message_on(
                &mut blocker.tx,
                "sv-late-1",
                "sv-b",
                "local",
                "assistant",
                r#"{"format":2,"parts":[{"type":"text","text":"winner-committed"}]}"#,
                "2025-03-03T00:00:00.000Z",
            )
            .await?;
            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            let winner = message_row(&fx.pool, "sv-late-1")
                .await?
                .expect("winner row");
            assert_eq!(winner["role"], json!("assistant"));
            assert_eq!(
                winner["content"],
                json!({"format":2,"parts":[{"type":"text","text":"winner-committed"}]})
            );
            assert!(message_row(&fx.pool, "sv-sentinel-1").await?.is_none());
            assert_eq!(thread_updated_at(&fx.pool, "sv-b").await?, before);
        }
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "sv-b2", "local").await?;
            let before = thread_updated_at(&fx.pool, "sv-b2").await?;
            let mut winner_blocker = Blocker::new(&fx.blocker).await?;
            insert_message_on(
                &mut winner_blocker.tx,
                "sv-late-2",
                "sv-b2",
                "local",
                "assistant",
                r#"{"format":2,"parts":[{"type":"text","text":"winner-uncommitted"}]}"#,
                "2025-03-04T00:00:00.000Z",
            )
            .await?;
            let mut thread_blocker = Blocker::new(&fx.blocker).await?;
            thread_blocker.lock_thread("sv-b2").await?;
            let handle = post(
                &fx.router,
                &save_path(alias),
                save_body(json!([
                    {"id": "sv-sentinel-2", "threadId": "sv-b2", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"sentinel2"}]}},
                    {"id": "sv-late-2", "threadId": "sv-b2", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"request-late2"}]}}
                ])),
            )
            .await;
            wait_blocked(
                &fx.observer,
                "%scarlett_threads%FOR UPDATE%",
                thread_blocker.pid,
            )
            .await?;
            thread_blocker.tx.commit().await?;
            wait_blocked(
                &fx.observer,
                "%INSERT INTO scarlett_messages%",
                winner_blocker.pid,
            )
            .await?;
            winner_blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            let winner = message_row(&fx.pool, "sv-late-2")
                .await?
                .expect("winner row");
            assert_eq!(
                winner["content"],
                json!({"format":2,"parts":[{"type":"text","text":"winner-uncommitted"}]})
            );
            assert!(message_row(&fx.pool, "sv-sentinel-2").await?.is_none());
            assert_eq!(thread_updated_at(&fx.pool, "sv-b2").await?, before);
        }
    }
    Ok(())
}

#[tokio::test]
async fn save_revalidates_destination_after_parent_wait() -> Result<(), Box<dyn Error + Send + Sync>>
{
    for alias in ALIASES {
        let fx = fixture().await?;
        seed_thread(&fx.pool, "sv-dest-b", "local").await?;
        let before = thread_updated_at(&fx.pool, "sv-dest-b").await?;
        let mut blocker = Blocker::new(&fx.blocker).await?;
        blocker.lock_thread("sv-dest-b").await?;
        let handle = post(
            &fx.router,
            &save_path(alias),
            save_body(json!([
                {"id": "sv-revalidate-msg", "threadId": "sv-dest-b", "resourceId": "local", "role": "user",
                 "content": {"format":2,"parts":[{"type":"text","text":"revalidate"}]}}
            ])),
        )
        .await;
        wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
        sqlx::query(r#"UPDATE scarlett_threads SET "resourceId"='moved-res' WHERE id='sv-dest-b'"#)
            .execute(&mut *blocker.tx)
            .await?;
        blocker.tx.commit().await?;
        let (status, body) = join_bounded(handle).await?;

        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Thread sv-dest-b not found"}));
        assert!(message_row(&fx.pool, "sv-revalidate-msg").await?.is_none());
        let resource: Option<String> =
            sqlx::query_scalar(r#"SELECT "resourceId" FROM scarlett_threads WHERE id='sv-dest-b'"#)
                .fetch_one(&fx.pool)
                .await?;
        assert_eq!(resource.as_deref(), Some("moved-res"));
        assert_eq!(thread_updated_at(&fx.pool, "sv-dest-b").await?, before);
    }
    Ok(())
}

#[tokio::test]
async fn save_and_delete_reject_a_stale_discovered_source()
-> Result<(), Box<dyn Error + Send + Sync>> {
    for alias in ALIASES {
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "st-a", "local").await?;
            seed_thread(&fx.pool, "st-b", "local").await?;
            seed_message(
                &fx.pool,
                "st-old",
                "st-a",
                "local",
                "user",
                r#"{"format":2,"parts":[{"type":"text","text":"old"}]}"#,
                "2025-03-05T00:00:00.000Z",
            )
            .await?;
            let a_before = thread_updated_at(&fx.pool, "st-a").await?;
            let b_before = thread_updated_at(&fx.pool, "st-b").await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_thread("st-a").await?;
            let handle = post(
                &fx.router,
                &save_path(alias),
                save_body(json!([
                    {"id": "st-sentinel", "threadId": "st-b", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"sentinel"}]}},
                    {"id": "st-old", "threadId": "st-b", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"request-old"}]}}
                ])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
            sqlx::query(r#"UPDATE scarlett_messages SET thread_id='st-b' WHERE id='st-old'"#)
                .execute(&mut *blocker.tx)
                .await?;
            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            assert!(message_row(&fx.pool, "st-sentinel").await?.is_none());
            let old = message_row(&fx.pool, "st-old").await?.expect("st-old row");
            assert_eq!(old["threadId"], json!("st-b"));
            assert_eq!(old["resourceId"], json!("local"));
            assert_eq!(
                old["content"],
                json!({"format":2,"parts":[{"type":"text","text":"old"}]})
            );
            assert_eq!(thread_updated_at(&fx.pool, "st-a").await?, a_before);
            assert_eq!(thread_updated_at(&fx.pool, "st-b").await?, b_before);
        }
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "dl-st-a", "local").await?;
            seed_thread(&fx.pool, "dl-st-b", "local").await?;
            seed_message(
                &fx.pool,
                "dl-st-old",
                "dl-st-a",
                "local",
                "user",
                r#"{"format":2,"parts":[{"type":"text","text":"old"}]}"#,
                "2025-03-06T00:00:00.000Z",
            )
            .await?;
            seed_message(
                &fx.pool,
                "dl-st-sib",
                "dl-st-a",
                "local",
                "assistant",
                r#"{"format":2,"parts":[{"type":"text","text":"sib"}]}"#,
                "2025-03-06T00:01:00.000Z",
            )
            .await?;
            let before = thread_updated_at(&fx.pool, "dl-st-a").await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_thread("dl-st-a").await?;
            let handle = post(
                &fx.router,
                &delete_path(alias),
                delete_body(json!(["dl-st-old", "dl-st-sib"])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
            sqlx::query(r#"UPDATE scarlett_messages SET thread_id='dl-st-b' WHERE id='dl-st-old'"#)
                .execute(&mut *blocker.tx)
                .await?;
            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            let old = message_row(&fx.pool, "dl-st-old")
                .await?
                .expect("stale old row");
            assert_eq!(old["threadId"], json!("dl-st-b"));
            let sib = message_row(&fx.pool, "dl-st-sib")
                .await?
                .expect("sibling row");
            assert_eq!(sib["threadId"], json!("dl-st-a"));
            assert_eq!(sib["resourceId"], json!("local"));
            assert_eq!(thread_updated_at(&fx.pool, "dl-st-a").await?, before);
        }
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "pr-a", "local").await?;
            seed_message(
                &fx.pool,
                "pr-old",
                "pr-a",
                "local",
                "user",
                r#"{"format":2,"parts":[{"type":"text","text":"parent-only"}]}"#,
                "2025-03-07T00:00:00.000Z",
            )
            .await?;
            let before = thread_updated_at(&fx.pool, "pr-a").await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_thread("pr-a").await?;
            let handle = post(
                &fx.router,
                &delete_path(alias),
                delete_body(json!(["pr-old"])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
            sqlx::query(
                r#"UPDATE scarlett_threads SET "resourceId"='res-only-changed' WHERE id='pr-a'"#,
            )
            .execute(&mut *blocker.tx)
            .await?;
            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            let row = message_row(&fx.pool, "pr-old")
                .await?
                .expect("row retained");
            assert_eq!(row["threadId"], json!("pr-a"));
            assert_eq!(row["resourceId"], json!("local"));
            assert_eq!(thread_updated_at(&fx.pool, "pr-a").await?, before);
        }
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "ps-a", "local").await?;
            seed_thread(&fx.pool, "ps-b", "local").await?;
            seed_message(
                &fx.pool,
                "ps-old",
                "ps-a",
                "local",
                "user",
                r#"{"format":2,"parts":[{"type":"text","text":"parent-only-save"}]}"#,
                "2025-03-08T00:00:00.000Z",
            )
            .await?;
            let b_before = thread_updated_at(&fx.pool, "ps-b").await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_thread("ps-a").await?;
            let handle = post(
                &fx.router,
                &save_path(alias),
                save_body(json!([
                    {"id": "ps-old", "threadId": "ps-b", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"request-save"}]}}
                ])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;
            sqlx::query(
                r#"UPDATE scarlett_threads SET "resourceId"='res-save-changed' WHERE id='ps-a'"#,
            )
            .execute(&mut *blocker.tx)
            .await?;
            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            let row = message_row(&fx.pool, "ps-old")
                .await?
                .expect("row unchanged");
            assert_eq!(row["threadId"], json!("ps-a"));
            assert_eq!(row["resourceId"], json!("local"));
            assert_eq!(thread_updated_at(&fx.pool, "ps-b").await?, b_before);
        }
    }
    Ok(())
}

#[tokio::test]
async fn raw_mutations_lock_parents_before_children() -> Result<(), Box<dyn Error + Send + Sync>> {
    for alias in ALIASES {
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "pa-first", "local").await?;
            seed_thread(&fx.pool, "pa-last", "local").await?;
            seed_message(
                &fx.pool,
                "pa-child-1",
                "pa-last",
                "local",
                "user",
                r#"{"format":2,"parts":[{"type":"text","text":"child"}]}"#,
                "2025-03-09T00:00:00.000Z",
            )
            .await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_thread("pa-last").await?;
            let handle = post(
                &fx.router,
                &save_path(alias),
                save_body(json!([
                    {"id": "pa-msg-1", "threadId": "pa-first", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"one"}]}},
                    {"id": "pa-child-1", "threadId": "pa-last", "resourceId": "local", "role": "user",
                     "content": {"format":2,"parts":[{"type":"text","text":"two"}]}}
                ])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_threads%FOR UPDATE%", blocker.pid).await?;

            let mut probe_conn = fx.observer.acquire().await?;
            sqlx::query(
                r#"SELECT id FROM scarlett_messages WHERE id = 'pa-child-1' FOR UPDATE NOWAIT"#,
            )
            .execute(&mut *probe_conn)
            .await?;
            drop(probe_conn);

            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["messages"].as_array().map(Vec::len), Some(2));
            assert!(message_row(&fx.pool, "pa-msg-1").await?.is_some());
            assert_eq!(
                message_row(&fx.pool, "pa-child-1")
                    .await?
                    .expect("requested existing child")["content"],
                json!({"format":2,"parts":[{"type":"text","text":"two"}]})
            );
        }
        {
            let fx = fixture().await?;
            seed_thread(&fx.pool, "pb-thread", "local").await?;
            seed_message(
                &fx.pool,
                "pb-child",
                "pb-thread",
                "local",
                "user",
                r#"{"format":2,"parts":[{"type":"text","text":"child"}]}"#,
                "2025-03-10T00:00:00.000Z",
            )
            .await?;
            seed_message(
                &fx.pool,
                "pb-sib",
                "pb-thread",
                "local",
                "assistant",
                r#"{"format":2,"parts":[{"type":"text","text":"sib"}]}"#,
                "2025-03-10T00:01:00.000Z",
            )
            .await?;
            let before = thread_updated_at(&fx.pool, "pb-thread").await?;
            let mut blocker = Blocker::new(&fx.blocker).await?;
            blocker.lock_message("pb-child").await?;
            let handle = post(
                &fx.router,
                &delete_path(alias),
                delete_body(json!(["pb-child", "pb-sib"])),
            )
            .await;
            wait_blocked(&fx.observer, "%scarlett_messages%FOR UPDATE%", blocker.pid).await?;

            let mut probe_conn = fx.observer.acquire().await?;
            let probe = sqlx::query(
                r#"SELECT id FROM scarlett_threads WHERE id = 'pb-thread' FOR UPDATE NOWAIT"#,
            )
            .execute(&mut *probe_conn)
            .await;
            match probe {
                Err(sqlx::Error::Database(db)) => {
                    assert_eq!(db.code().as_deref(), Some("55P03"));
                }
                other => {
                    return Err(
                        format!("expected 55P03 parent probe failure, got {other:?}").into(),
                    );
                }
            }
            drop(probe_conn);

            sqlx::query(
                r#"UPDATE scarlett_messages SET "resourceId"='pb-moved' WHERE id='pb-child'"#,
            )
            .execute(&mut *blocker.tx)
            .await?;
            blocker.tx.commit().await?;
            let (status, body) = join_bounded(handle).await?;

            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"error": "Session not found"}));
            let child = message_row(&fx.pool, "pb-child").await?.expect("child row");
            assert_eq!(child["resourceId"], json!("pb-moved"));
            let sib = message_row(&fx.pool, "pb-sib").await?.expect("sibling row");
            assert_eq!(sib["threadId"], json!("pb-thread"));
            assert_eq!(sib["resourceId"], json!("local"));
            assert_eq!(thread_updated_at(&fx.pool, "pb-thread").await?, before);
        }
    }
    Ok(())
}

#[tokio::test]
async fn responses_thread_guard_sweeps_an_unreferenced_anchor_on_both_startups()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    for (thread, anchor, ordinary) in [
        (
            "first-install",
            "msg_00000000-0000-0000-0000-000000000001",
            "first-user",
        ),
        (
            "repeat-install",
            "msg_00000000-0000-0000-0000-000000000002",
            "repeat-user",
        ),
    ] {
        if thread == "repeat-install" {
            crate::fresh_schema::ensure_public_schema(&mut *fx.pool.acquire().await?).await?;
        }
        seed_thread(&fx.pool, thread, "local").await?;
        let content = json!({
            "format": 2,
            "metadata": {"scarlett": {"response": {
                "store": true, "messageIds": [anchor], "outputItems": [{"id": anchor}]
            }}}
        });
        let created = "2025-03-10T00:00:00.000Z";
        seed_message(
            &fx.pool,
            anchor,
            thread,
            "local",
            "assistant",
            &content.to_string(),
            created,
        )
        .await?;
        seed_message(&fx.pool, ordinary, thread, "local", "user", "{}", created).await?;

        let deleted = sqlx::query("DELETE FROM scarlett_threads WHERE id = $1")
            .bind(thread)
            .execute(&fx.pool)
            .await?;
        assert_eq!(deleted.rows_affected(), 1);
        assert!(message_row(&fx.pool, anchor).await?.is_none());
        assert!(message_row(&fx.pool, ordinary).await?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn invalid_message_body_is_rejected_without_writing()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    let thread = "invalid-body-thread";
    seed_thread(&fx.pool, thread, "local").await?;
    let handle = post(
        &fx.router,
        &save_path(""),
        json!({
            "messages": [{"id":"must-not-save","threadId":thread,"resourceId":"local","role":"user","content":"ok"}],
            "extra": true
        }),
    ).await;
    let (status, body) = join_bounded(handle).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(message_row(&fx.pool, "must-not-save").await?.is_none());

    seed_message(
        &fx.pool,
        "must-not-delete",
        thread,
        "local",
        "user",
        r#""saved""#,
        "2025-01-01T00:00:00Z",
    )
    .await?;
    let handle = post(
        &fx.router,
        &delete_path(""),
        json!({"messageIds":[{"id":"must-not-delete"}],"extra":true}),
    )
    .await;
    let (status, body) = join_bounded(handle).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(message_row(&fx.pool, "must-not-delete").await?.is_some());
    Ok(())
}

#[tokio::test]
async fn ordinary_existing_messages_are_saved_and_deleted()
-> Result<(), Box<dyn Error + Send + Sync>> {
    for alias in ALIASES {
        let fx = fixture().await?;
        seed_thread(&fx.pool, "om-thread", "local").await?;
        seed_message(
            &fx.pool,
            "om-message",
            "om-thread",
            "local",
            "user",
            r#"{"format":2,"parts":[{"type":"text","text":"mutation"}]}"#,
            "2025-02-01T00:00:00.000Z",
        )
        .await?;
        let seeded = message_row(&fx.pool, "om-message")
            .await?
            .expect("committed seed row");
        assert_eq!(seeded["role"], json!("user"));
        assert_eq!(seeded["createdAt"], json!("2025-02-01T00:00:00.000Z"));

        let handle = post(
            &fx.router,
            &save_path(alias),
            save_body(json!([
                {"id": "om-message", "threadId": "om-thread", "resourceId": "local", "role": "assistant", "extraClientField": "retained",
                 "content": {"format":2,"parts":[{"type":"text","text":"updated"}]}}
            ])),
        )
        .await;
        let (status, body) = join_bounded(handle).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["messages"][0]["id"], json!("om-message"));
        assert_eq!(body["messages"][0]["extraClientField"], json!("retained"));

        let saved = message_row(&fx.pool, "om-message")
            .await?
            .expect("saved row");
        assert_eq!(saved["role"], json!("assistant"));
        assert_eq!(
            saved["content"],
            json!({"format":2,"parts":[{"type":"text","text":"updated"}]})
        );
        assert_eq!(saved["createdAt"], json!("2025-02-01T00:00:00.000Z"));
        assert_eq!(saved["threadId"], json!("om-thread"));
        assert_eq!(saved["resourceId"], json!("local"));
        assert_eq!(saved["type"], json!("v2"));

        let thread_before_delete = thread_updated_at(&fx.pool, "om-thread").await?;
        let handle = post(
            &fx.router,
            &delete_path(alias),
            delete_body(json!(["om-message"])),
        )
        .await;
        let (status, body) = join_bounded(handle).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"success": true, "message": "1 message deleted successfully"})
        );
        assert!(message_row(&fx.pool, "om-message").await?.is_none());
        assert_eq!(
            thread_updated_at(&fx.pool, "om-thread").await?,
            thread_before_delete
        );

        seed_thread(&fx.pool, "mem-thread-a", "local").await?;
        seed_message(
            &fx.pool,
            "mem-msg-a1",
            "mem-thread-a",
            "local",
            "user",
            r#"{"format":2,"parts":[{"type":"text","text":"first"}]}"#,
            "2025-01-01T00:01:00.000Z",
        )
        .await?;
        let a_before = thread_updated_at(&fx.pool, "mem-thread-a").await?;
        let handle = post(
            &fx.router,
            &save_path(alias),
            save_body(json!([
                {"id": "invalid-resource-message", "threadId": "mem-thread-a", "resourceId": "other-resource",
                 "role": "user", "content": {"format":2,"parts":[]}}
            ])),
        )
        .await;
        let (status, body) = join_bounded(handle).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Thread mem-thread-a not found"}));
        assert!(
            message_row(&fx.pool, "invalid-resource-message")
                .await?
                .is_none()
        );
        assert_eq!(thread_updated_at(&fx.pool, "mem-thread-a").await?, a_before);

        seed_thread(&fx.pool, "mem-thread-b", "local").await?;
        let b_before = thread_updated_at(&fx.pool, "mem-thread-b").await?;
        let handle = post(
            &fx.router,
            &save_path(alias),
            save_body(json!([
                {"id": "rollback-first-message", "threadId": "mem-thread-b", "resourceId": "local",
                 "role": "user", "content": {"format":2,"parts":[]}},
                {"id": "mem-msg-a1", "threadId": "mem-thread-b", "resourceId": "local",
                 "role": "assistant", "content": {"format":2,"parts":[]}}
            ])),
        )
        .await;
        let (status, body) = join_bounded(handle).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Session not found"}));
        assert!(
            message_row(&fx.pool, "rollback-first-message")
                .await?
                .is_none()
        );
        let a1 = message_row(&fx.pool, "mem-msg-a1")
            .await?
            .expect("a1 row retained");
        assert_eq!(a1["threadId"], json!("mem-thread-a"));
        assert_eq!(a1["role"], json!("user"));
        assert_eq!(thread_updated_at(&fx.pool, "mem-thread-a").await?, a_before);
        assert_eq!(thread_updated_at(&fx.pool, "mem-thread-b").await?, b_before);

        let handle = post(&fx.router, &delete_path(alias), delete_body(json!([]))).await;
        let (status, body) = join_bounded(handle).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"success": true, "message": "0 messages deleted successfully"})
        );
        let handle = post(&fx.router, &save_path(alias), save_body(json!([]))).await;
        let (status, body) = join_bounded(handle).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"messages": []}));
    }
    Ok(())
}

#[tokio::test]
async fn mounted_older_and_saved_message_content_is_searchable_and_readable()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    let thread_id = "mounted-message-content-thread";
    let resource_id = "mounted-message-content-resource";
    seed_thread(&fx.pool, thread_id, resource_id).await?;
    seed_message(
        &fx.pool,
        "mounted-message-content-legacy",
        thread_id,
        resource_id,
        "user",
        "legacy raw needle text",
        "2025-01-01T00:00:00.000Z",
    )
    .await?;
    let foreign_thread = "mounted-message-content-foreign";
    seed_thread(&fx.pool, foreign_thread, resource_id).await?;
    seed_message(
        &fx.pool,
        "mounted-message-content-foreign-message",
        foreign_thread,
        resource_id,
        "assistant",
        "legacy raw needle from another thread",
        "2025-01-01T00:00:00.000Z",
    )
    .await?;

    let saved = json!([
        {
            "id": "mounted-message-content-string",
            "threadId": thread_id,
            "resourceId": resource_id,
            "role": "assistant",
            "content": "fresh saved string needle"
        },
        {
            "id": "mounted-message-content-structured",
            "threadId": thread_id,
            "resourceId": resource_id,
            "role": "assistant",
            "content": {
                "format": 2,
                "parts": [{"type": "text", "text": "fresh structured needle"}]
            }
        },
        {
            "id": "mounted-message-content-looking-json",
            "threadId": thread_id,
            "resourceId": resource_id,
            "role": "assistant",
            "content": "null"
        }
    ]);
    let (status, body) =
        join_bounded(post(&fx.router, &save_path(""), save_body(saved.clone())).await).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"messages": saved}));
    for expected in saved.as_array().ok_or("expected saved message array")? {
        let id = expected["id"]
            .as_str()
            .ok_or("fixture requires message id")?;
        let stored = message_row(&fx.pool, id)
            .await?
            .ok_or("saved message missing")?;
        assert_eq!(stored["content"], expected["content"], "{id}");
    }

    let thread_path = format!("/api/memory/threads/{thread_id}/messages");
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        &thread_path,
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 4);
    let messages = body["messages"]
        .as_array()
        .ok_or("mounted thread read omitted messages array")?;
    for (id, expected_content) in [
        (
            "mounted-message-content-legacy",
            json!("legacy raw needle text"),
        ),
        (
            "mounted-message-content-string",
            json!("fresh saved string needle"),
        ),
        (
            "mounted-message-content-structured",
            saved[1]["content"].clone(),
        ),
        ("mounted-message-content-looking-json", json!("null")),
    ] {
        let message = messages
            .iter()
            .find(|message| message["id"] == id)
            .ok_or_else(|| format!("mounted thread read omitted {id}"))?;
        assert_eq!(message["content"], expected_content, "{id}");
    }

    for (needle, id, expected_content) in [
        (
            "legacy raw needle",
            "mounted-message-content-legacy",
            "legacy raw needle text",
        ),
        (
            "fresh saved string needle",
            "mounted-message-content-string",
            "fresh saved string needle",
        ),
        (
            "fresh structured needle",
            "mounted-message-content-structured",
            "fresh structured needle",
        ),
    ] {
        let search_path = format!(
            "/api/memory/search?agentId=code-agent&searchQuery={}&resourceId={resource_id}&threadId={thread_id}",
            needle.replace(' ', "%20")
        );
        let (status, body) = join_bounded(request(
            &fx.router,
            Method::GET,
            &search_path,
            Body::empty(),
        ))
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["count"], 1, "{needle}: {body}");
        assert_eq!(body["results"][0]["id"], id, "{needle}");
        assert_eq!(body["results"][0]["content"], expected_content, "{needle}");
    }

    let missing = json!([{
        "id": "mounted-message-content-missing",
        "threadId": "missing-thread",
        "resourceId": resource_id,
        "role": "user",
        "content": "must not persist"
    }]);
    let (status, body) =
        join_bounded(post(&fx.router, &save_path(""), save_body(missing)).await).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        message_row(&fx.pool, "mounted-message-content-missing")
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn thread_listing_clamps_page_size_before_querying()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    for (query, expected) in [("perPage=0", 1), ("perPage=501", 500)] {
        let (status, body) = join_bounded(request(
            &fx.router,
            Method::GET,
            &format!("/api/memory/threads?{query}"),
            Body::empty(),
        ))
        .await?;
        assert_eq!(status, StatusCode::OK, "{query}");
        assert_eq!(body["perPage"], expected, "{query}");
    }
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        "/api/memory/threads?perPage=bad",
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], "perPage");
    Ok(())
}

#[tokio::test]
async fn thread_and_message_lifecycle_persists_through_mounted_routes()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    let threads = "/api/memory/threads";
    let id = "memory-lifecycle-thread";
    let agent = "?agentId=code-agent";
    let (status, created) = join_bounded(
        post(
            &fx.router,
            &format!("{threads}{agent}"),
            json!({
                "resourceId":"local", "threadId":id, "title":"Gamma", "metadata":{"rank":3}
            }),
        )
        .await,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["id"], id);
    let thread = format!("{threads}/{id}");
    let (status, read) =
        join_bounded(request(&fx.router, Method::GET, &thread, Body::empty())).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read["metadata"]["rank"], 3);
    let (status, patched) = join_bounded(request(
        &fx.router,
        Method::PATCH,
        &format!("{thread}{agent}"),
        Body::from(json!({"title":"Gamma renamed","metadata":{"rank":4}}).to_string()),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched["title"], "Gamma renamed");
    assert_eq!(patched["metadata"]["rank"], 4);
    let (status, reread) =
        join_bounded(request(&fx.router, Method::GET, &thread, Body::empty())).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reread["title"], "Gamma renamed");
    assert_eq!(reread["metadata"]["rank"], 4);
    let message = "memory-lifecycle-message";
    let (status, saved) = join_bounded(post(&fx.router, &format!("/api/memory/save-messages{agent}"), json!({"messages":[{"id":message,"threadId":id,"resourceId":"local","role":"user","content":{"format":2,"parts":[{"type":"text","text":"third"}]}}]})).await).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["messages"][0]["id"], message);
    let (status, listed) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("{thread}/messages"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["total"], 1);
    assert_eq!(
        listed["messages"][0]["content"]["parts"][0]["text"],
        "third"
    );
    let (status, deleted) = join_bounded(
        post(
            &fx.router,
            &format!("/api/memory/messages/delete{agent}"),
            json!({"messageIds":[message]}),
        )
        .await,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["success"], true);
    let (status, empty) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("{thread}/messages"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["messages"], json!([]));
    let (status, gone) = join_bounded(request(
        &fx.router,
        Method::DELETE,
        &format!("{thread}{agent}"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(gone["result"], "Thread deleted");
    assert_eq!(
        join_bounded(request(&fx.router, Method::GET, &thread, Body::empty()))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

async fn seed_other_project_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
           VALUES ($1, $2, 'other project fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW(), $3, $4)"#,
    )
    .bind(id)
    .bind(resource)
    .bind(OTHER_ORG)
    .bind(uuid::Uuid::parse_str(OTHER_PROJECT).unwrap())
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_other_project_message(
    pool: &PgPool,
    id: &str,
    thread_id: &str,
    resource: &str,
    role: &str,
    content: &str,
    created_at: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId", org_id, project_id)
           VALUES ($1, $2, $3, $4, 'v2', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(content)
    .bind(role)
    .bind(created_at)
    .bind(resource)
    .bind(OTHER_ORG)
    .bind(uuid::Uuid::parse_str(OTHER_PROJECT).unwrap())
    .execute(pool)
    .await?;
    Ok(())
}

fn url_encode(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            c => format!("%{:02X}", c as u32),
        })
        .collect()
}

#[tokio::test]
async fn messages_include_pulls_neighbours_deduplicated_and_in_order()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "include-thread", "local").await?;
    for (id, at) in [
        ("inc-1", "2026-01-01T00:00:00Z"),
        ("inc-2", "2026-01-02T00:00:00Z"),
        ("inc-3", "2026-01-03T00:00:00Z"),
        ("inc-4", "2026-01-04T00:00:00Z"),
    ] {
        seed_message(
            &fx.pool,
            id,
            "include-thread",
            "local",
            "user",
            r#""hello""#,
            at,
        )
        .await?;
    }
    let include = url_encode(
        r#"[{"id":"inc-2","withPreviousMessages":1,"withNextMessages":2},{"id":"inc-3"}]"#,
    );
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("/api/memory/threads/include-thread/messages?perPage=1&include={include}"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 4);
    let ids: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["inc-1", "inc-2", "inc-3", "inc-4"]);
    Ok(())
}

#[tokio::test]
async fn messages_include_from_other_project_returns_nothing()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "include-main-thread", "local").await?;
    seed_other_project_thread(&fx.pool, "include-other-thread", "local").await?;
    seed_message(
        &fx.pool,
        "main-1",
        "include-main-thread",
        "local",
        "user",
        r#""main""#,
        "2026-01-01T00:00:00Z",
    )
    .await?;
    seed_other_project_message(
        &fx.pool,
        "other-1",
        "include-other-thread",
        "local",
        "user",
        r#""other""#,
        "2026-01-02T00:00:00Z",
    )
    .await?;
    let include = url_encode(r#"[{"id":"other-1"}]"#);
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("/api/memory/threads/include-main-thread/messages?include={include}"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["main-1"]);
    Ok(())
}

#[tokio::test]
async fn messages_filter_applies_exclusive_date_range() -> Result<(), Box<dyn Error + Send + Sync>>
{
    let fx = fixture().await?;
    seed_thread(&fx.pool, "filter-thread", "local").await?;
    for (id, at) in [
        ("flt-1", "2026-01-01T00:00:00Z"),
        ("flt-2", "2026-01-02T00:00:00Z"),
        ("flt-3", "2026-01-03T00:00:00Z"),
    ] {
        seed_message(
            &fx.pool,
            id,
            "filter-thread",
            "local",
            "user",
            r#""hello""#,
            at,
        )
        .await?;
    }
    let filter = url_encode(
        r#"{"dateRange":{"start":"2026-01-01T00:00:00Z","startExclusive":true,"end":"2026-01-03T00:00:00Z","endExclusive":true}}"#,
    );
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("/api/memory/threads/filter-thread/messages?filter={filter}"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["flt-2"]);
    Ok(())
}

#[tokio::test]
async fn messages_include_invalid_shape_is_400() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "include-bad-thread", "local").await?;
    let include = url_encode(r#"{"id":"x"}"#);
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("/api/memory/threads/include-bad-thread/messages?include={include}"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], "include");
    Ok(())
}

#[tokio::test]
async fn transfer_of_pending_branch_answers_404() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "branch-parent", "local").await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", "parentThreadId", "branchPointMessageId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
           VALUES ('branch-child', 'local', 'branch-parent', 'branch-point', 'branch', '{}'::jsonb, NOW(), NOW(), NOW(), NOW(), $1, $2)"#,
    )
    .bind(ORG)
    .bind(uuid::Uuid::parse_str(PROJECT).unwrap())
    .execute(&fx.pool)
    .await?;
    let (status, body) = join_bounded(
        post(
            &fx.router,
            "/api/memory/threads/branch-child/transfer",
            json!({"resourceId":"other-resource"}),
        )
        .await,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Thread not found");
    Ok(())
}

#[tokio::test]
async fn messages_include_across_resources_keeps_only_the_owning_resource()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "res-main-thread", "local").await?;
    seed_thread(&fx.pool, "res-other-thread", "other-resource").await?;
    seed_message(
        &fx.pool,
        "res-main-1",
        "res-main-thread",
        "local",
        "user",
        r#""main""#,
        "2026-01-01T00:00:00Z",
    )
    .await?;
    seed_message(
        &fx.pool,
        "res-other-1",
        "res-other-thread",
        "other-resource",
        "user",
        r#""other""#,
        "2026-01-02T00:00:00Z",
    )
    .await?;
    seed_thread(&fx.pool, "res-sibling-thread", "local").await?;
    for (id, at) in [
        ("res-sib-1", "2026-01-03T00:00:00Z"),
        ("res-sib-2", "2026-01-04T00:00:00Z"),
        ("res-sib-3", "2026-01-05T00:00:00Z"),
        ("res-sib-4", "2026-01-06T00:00:00Z"),
    ] {
        seed_message(
            &fx.pool,
            id,
            "res-sibling-thread",
            "local",
            "user",
            r#""sibling""#,
            at,
        )
        .await?;
    }
    let include = url_encode(
        r#"[{"id":"res-other-1","withPreviousMessages":5},{"id":"res-sib-3","threadId":"res-sibling-thread","withPreviousMessages":1,"withNextMessages":1}]"#,
    );
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::GET,
        &format!("/api/memory/threads/res-main-thread/messages?include={include}"),
        Body::empty(),
    ))
    .await?;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["res-main-1", "res-sib-2", "res-sib-3", "res-sib-4"]
    );
    Ok(())
}

#[tokio::test]
async fn transfer_of_completed_branch_keeps_conflict() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "full-parent", "local").await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", "parentThreadId", "branchPointMessageId", "branchPointCreatedAt", "branchCreatedAt", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
           VALUES ('full-branch-child', 'local', 'full-parent', 'branch-point', '2026-01-01T00:00:00Z'::timestamptz, '2026-01-01T00:00:00Z'::timestamptz, 'branch', '{}'::jsonb, NOW(), NOW(), NOW(), NOW(), $1, $2)"#,
    )
    .bind(ORG)
    .bind(uuid::Uuid::parse_str(PROJECT).unwrap())
    .execute(&fx.pool)
    .await?;
    let (status, body) = join_bounded(
        post(
            &fx.router,
            "/api/memory/threads/full-branch-child/transfer",
            json!({"resourceId":"other-resource"}),
        )
        .await,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "BRANCH_MUTATION_CONFLICT");
    Ok(())
}
