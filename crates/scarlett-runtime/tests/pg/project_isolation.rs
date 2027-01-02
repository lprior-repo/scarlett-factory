#[path = "support/mod.rs"]
mod support;

use scarlett_runtime::pg::memory_threads::{
    MemoryThreadError, NewMemoryThread, delete_thread_for_project, get_thread_for_project,
    save_thread_for_project, thread_exists,
};
use scarlett_runtime::pg::responses_lineage::{
    LineageError, NewResponse, StoredResponse, append_for_project, check_turn_for_project,
    content_for_project, delete_for_project, ensure_schema_in, get_for_project,
    previous_for_project, turn_for_project,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use sqlx::PgPool;
use uuid::Uuid;

fn ddl() -> String {
    format!(
        "{}\nALTER TABLE public.scarlett_threads ADD COLUMN project_id uuid;\n{}",
        support::MEMORY_THREADS_SCHEMA,
        support::THREAD_STATE_DDL
    )
}

const BODY: &str = r#"{"format":2,"metadata":{"scarlett":{"response":{"agentId":"actual"}}}}"#;

const PROJECT_A: &str = "00000000-0000-4000-8000-000000000011";
const PROJECT_B: &str = "00000000-0000-4000-8000-000000000012";

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn project(value: &str) -> Uuid {
    Uuid::parse_str(value).expect("test project uuid")
}

fn now() -> &'static str {
    "2027-01-01T00:00:00.000Z"
}

fn row<'a>(id: &'a str, thread: &'a str, resource: &'a str, role: &'a str) -> NewMessage<'a> {
    NewMessage {
        id,
        thread_id: thread,
        resource_id: resource,
        role,
        content: BODY,
        created_at: None,
    }
}

fn thread<'a>(id: &'a str, resource: &'a str) -> NewMemoryThread<'a> {
    NewMemoryThread {
        id,
        resource_id: resource,
        title: "",
        metadata: None,
        created_at: now(),
        updated_at: now(),
    }
}

async fn install(pool: &PgPool) -> TestResult<()> {
    let mut tx = pool.begin().await?;
    ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn store(
    pool: &PgPool,
    messages: &[NewMessage<'_>],
    previous: Option<&StoredResponse>,
    project_id: Uuid,
) -> TestResult<StoredResponse> {
    let mut tx = pool.begin().await?;
    append_for_project(
        &mut tx,
        NewResponse {
            agent_id: "actual",
            previous,
        },
        messages,
        project_id,
    )
    .await?;
    let saved = get_for_project(
        &mut tx,
        messages.last().ok_or("empty test turn")?.id,
        project_id,
    )
    .await?
    .ok_or("missing stored response")?;
    tx.commit().await?;
    Ok(saved)
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn project_scope_separates_threads_responses_and_deletes() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let a = project(PROJECT_A);
        let b = project(PROJECT_B);
        save_thread_for_project(&pool, thread(PROJECT_A, "owner-a"), a).await?;
        save_thread_for_project(&pool, thread(PROJECT_B, "owner-b"), b).await?;
        install(&pool).await?;

        assert!(thread_exists(&pool, PROJECT_A).await?);
        assert!(thread_exists(&pool, PROJECT_B).await?);
        assert!(!thread_exists(&pool, "missing").await?);
        assert_eq!(
            get_thread_for_project(&pool, PROJECT_A, a)
                .await?
                .map(|t| t.id),
            Some(PROJECT_A.to_owned())
        );
        assert!(get_thread_for_project(&pool, PROJECT_A, b).await?.is_none());

        let mismatch = save_thread_for_project(&pool, thread(PROJECT_A, "owner-a"), b).await;
        assert!(matches!(
            mismatch,
            Err(MemoryThreadError::ResourceMismatch { .. })
        ));

        assert!(!delete_thread_for_project(&pool, PROJECT_A, Some("owner-a"), b).await?);
        assert!(get_thread_for_project(&pool, PROJECT_A, a).await?.is_some());
        assert!(!delete_thread_for_project(&pool, "missing", None, a).await?);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn foreign_project_cannot_read_or_mutate_a_response_lineage() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let a = project(PROJECT_A);
        let b = project(PROJECT_B);
        save_thread_for_project(&pool, thread(PROJECT_A, "owner-a"), a).await?;
        save_thread_for_project(&pool, thread(PROJECT_B, "owner-b"), b).await?;
        install(&pool).await?;

        let root = store(
            &pool,
            &[row("input", PROJECT_A, "owner-a", "user"), row("root", PROJECT_A, "owner-a", "assistant")],
            None,
            a,
        )
        .await?;

        let mut read = pool.begin().await?;
        assert_eq!(get_for_project(&mut read, "root", a).await?, Some(root.clone()));
        assert!(get_for_project(&mut read, "root", b).await?.is_none());
        assert_eq!(previous_for_project(&mut read, &root, a).await?, None);
        assert!(matches!(
            turn_for_project(&mut read, &root, 4, i64::try_from(BODY.len() * 3)?, b).await,
            Err(LineageError::Changed)
        ));
        assert!(matches!(
            content_for_project(&mut read, &root, i64::try_from(BODY.len())?, b).await,
            Err(LineageError::Changed)
        ));
        assert!(matches!(
            check_turn_for_project(&mut read, &root, b).await,
            Err(LineageError::Changed)
        ));
        assert!(matches!(
            delete_for_project(&mut read, &root, b).await,
            Err(LineageError::Changed)
        ));
        read.commit().await?;

        let rejected = store(
            &pool,
            &[row("foreign-input", PROJECT_A, "owner-a", "user"), row("foreign", PROJECT_A, "owner-a", "assistant")],
            Some(&root),
            b,
        )
        .await;
        assert!(
            matches!(
                rejected.as_ref().map_err(|error| error.downcast_ref::<LineageError>()),
                Err(Some(LineageError::Changed))
            ),
            "unexpected rejection: {rejected:?}"
        );
        let leaked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_messages WHERE id IN ('foreign-input','foreign'))",
        )
        .fetch_one(&pool)
        .await?;
        assert!(!leaked);

        let child = store(
            &pool,
            &[row("child-input", PROJECT_A, "owner-a", "user"), row("child", PROJECT_A, "owner-a", "assistant")],
            Some(&root),
            a,
        )
        .await?;
        let mut read = pool.begin().await?;
        assert_eq!(previous_for_project(&mut read, &child, a).await?, Some(root.clone()));
        assert!(matches!(
            previous_for_project(&mut read, &child, b).await,
            Err(LineageError::Changed)
        ));
        assert!(matches!(
            delete_for_project(&mut read, &root, a).await,
            Ok(())
        ));
        assert!(get_for_project(&mut read, "root", a).await?.is_none());
        assert!(get_for_project(&mut read, "child", a).await?.is_some());
        read.commit().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn deleting_a_thread_only_removes_its_own_project_scope() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let a = project(PROJECT_A);
        let b = project(PROJECT_B);
        save_thread_for_project(&pool, thread(PROJECT_A, "owner-a"), a).await?;
        save_thread_for_project(&pool, thread(PROJECT_B, "owner-b"), b).await?;
        install(&pool).await?;
        let _ = store(
            &pool,
            &[row("root", PROJECT_A, "owner-a", "assistant")],
            None,
            a,
        )
        .await?;

        let denied = delete_thread_for_project(&pool, PROJECT_A, Some("owner-b"), a).await;
        assert!(matches!(denied, Err(MemoryThreadError::ResourceDenied)));
        assert!(get_thread_for_project(&pool, PROJECT_A, a).await?.is_some());

        assert!(delete_thread_for_project(&pool, PROJECT_A, Some("owner-a"), a).await?);
        assert!(get_thread_for_project(&pool, PROJECT_A, a).await?.is_none());
        assert!(get_thread_for_project(&pool, PROJECT_B, b).await?.is_some());
        let messages: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_messages WHERE thread_id = $1",
        )
        .bind(PROJECT_A)
        .fetch_one(&pool)
        .await?;
        assert_eq!(messages, 0);
        Ok(())
    })
    .await
}
