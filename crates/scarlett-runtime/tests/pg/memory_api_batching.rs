#[path = "support/mod.rs"]
mod support;

use scarlett_runtime::pg::memory_api::{
    MemoryScope, delete_messages, physical_messages, save_messages,
};
use scarlett_runtime::pg::scarlett_memory::{MemoryError, NewMessage};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT_A: &str = "00000000-0000-4000-8000-000000000021";
const PROJECT_B: &str = "00000000-0000-4000-8000-000000000022";
const BODY: &str = r#"{"format":2}"#;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn ddl() -> String {
    format!(
        "{}\nALTER TABLE public.scarlett_threads \
         ADD COLUMN org_id text, ADD COLUMN project_id uuid, \
         ADD COLUMN \"parentThreadId\" text, ADD COLUMN \"branchPointMessageId\" text, \
         ADD COLUMN \"branchPointCreatedAt\" timestamptz, ADD COLUMN \"branchCreatedAt\" timestamptz;\
         \nALTER TABLE public.scarlett_messages ADD COLUMN org_id text, ADD COLUMN project_id uuid;",
        support::MEMORY_THREADS_SCHEMA
    )
}

fn project(value: &str) -> Uuid {
    Uuid::parse_str(value).expect("test project uuid")
}

fn scope(project_id: Uuid) -> MemoryScope {
    MemoryScope::new("local", project_id)
}

fn row<'a>(id: &'a str, thread: &'a str, resource: &'a str) -> NewMessage<'a> {
    NewMessage {
        id,
        thread_id: thread,
        resource_id: resource,
        role: "assistant",
        content: BODY,
        created_at: None,
    }
}

async fn create_thread(pool: &PgPool, scope: &MemoryScope, id: &str, resource: &str) -> TestResult<()> {
    sqlx::query(
        "INSERT INTO public.scarlett_threads \
         (id,\"resourceId\",title,\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\",org_id,project_id) \
         VALUES ($1,$2,'',NOW(),NOW(),NOW(),NOW(),$3,$4)",
    )
    .bind(id)
    .bind(resource)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn batched_saves_updates_and_deletes_preserve_scope_and_results() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let a = scope(project(PROJECT_A));
        let b = scope(project(PROJECT_B));
        for (scope, thread, resource) in [
            (&a, "thread-a", "owner-a"),
            (&a, "thread-b", "owner-b"),
            (&b, "thread-c", "owner-c"),
        ] {
            create_thread(&pool, scope, thread, resource).await?;
        }

        save_messages(
            &pool,
            &a,
            &[row("a-1", "thread-a", "owner-a"), row("a-2", "thread-b", "owner-b")],
        )
        .await?;
        save_messages(&pool, &b, &[row("b-1", "thread-c", "owner-c")]).await?;

        let edited = NewMessage {
            content: r#"{"format":2,"edited":true}"#,
            ..row("a-2", "thread-b", "owner-b")
        };
        save_messages(&pool, &a, &[edited, row("a-3", "thread-a", "owner-a")]).await?;
        let foreign_edit = save_messages(
            &pool,
            &b,
            &[NewMessage {
                content: r#"{"format":2,"foreign":true}"#,
                ..row("a-1", "thread-a", "owner-a")
            }],
        )
        .await;
        assert!(matches!(foreign_edit, Err(MemoryError::ThreadNotFound(_))));

        let missing = save_messages(
            &pool,
            &a,
            &[row("new-valid", "thread-a", "owner-a"), row("missing", "absent", "owner-x")],
        )
        .await;
        assert!(matches!(missing, Err(MemoryError::ThreadNotFound(id)) if id == "absent"));
        let leaked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_messages WHERE id = 'new-valid')",
        )
        .fetch_one(&pool)
        .await?;
        assert!(!leaked);

        let physical = physical_messages(&pool, &a, "thread-a", "owner-a").await?;
        assert_eq!(
            physical
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["a-1", "a-3"]
        );
        delete_messages(&pool, &a, &["a-1".to_owned(), "a-2".to_owned()]).await?;
        let remaining: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM public.scarlett_messages ORDER BY id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(remaining, ["a-3", "b-1"]);

        let foreign_delete = delete_messages(&pool, &b, &["a-3".to_owned()]).await?;
        assert_eq!(foreign_delete, ());
        let remaining: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_messages WHERE id = 'a-3'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn batched_branch_checks_reject_conflicts_across_multiple_messages() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let scope = scope(project(PROJECT_A));
        create_thread(&pool, &scope, "parent", "owner").await?;
        create_thread(&pool, &scope, "child", "owner").await?;
        save_messages(
            &pool,
            &scope,
            &[
                NewMessage {
                    created_at: Some("2027-01-01T00:00:00Z"),
                    ..row("m-a", "parent", "owner")
                },
                NewMessage {
                    created_at: Some("2027-01-03T00:00:00Z"),
                    ..row("m-c", "parent", "owner")
                },
            ],
        )
        .await?;
        sqlx::query(
            "UPDATE public.scarlett_threads SET \"parentThreadId\"='parent', \
             \"branchPointMessageId\"='m-b', \"branchPointCreatedAt\"='2027-01-02T00:00:00Z' \
             WHERE id='child'",
        )
        .execute(&pool)
        .await?;

        let conflict = save_messages(
            &pool,
            &scope,
            &[NewMessage {
                created_at: Some("2027-01-01T12:00:00Z"),
                ..row("m-b", "child", "owner")
            }],
        )
        .await;
        assert!(matches!(conflict, Err(MemoryError::BranchConflict)));

        let conflict = delete_messages(&pool, &scope, &["m-a".to_owned(), "m-c".to_owned()]).await;
        assert!(matches!(conflict, Err(MemoryError::BranchConflict)));
        let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_messages")
            .fetch_one(&pool)
            .await?;
        assert_eq!(remaining, 2);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn saves_new_repeated_and_legacy_text_messages() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let scope = scope(project(PROJECT_A));
        create_thread(&pool, &scope, "thread", "owner").await?;
        let message = row("message", "thread", "owner");
        save_messages(&pool, &scope, &[message]).await?;
        save_messages(&pool, &scope, &[message]).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_messages \
             (id,thread_id,content,role,type,\"createdAt\",\"createdAtZ\",\"resourceId\",org_id,project_id) \
             VALUES ('legacy','thread','legacy plain text','assistant','v2',NOW(),NOW(),'owner','local',$1)",
        )
        .bind(scope.project_id())
        .execute(&pool)
        .await?;
        save_messages(
            &pool,
            &scope,
            &[NewMessage {
                content: BODY,
                ..row("legacy", "thread", "owner")
            }],
        )
        .await?;
        let contents: Vec<String> = sqlx::query_scalar(
            "SELECT content FROM public.scarlett_messages WHERE id = ANY($1) ORDER BY id",
        )
        .bind(vec!["legacy".to_owned(), "message".to_owned()])
        .fetch_all(&pool)
        .await?;
        assert_eq!(contents, [BODY, BODY]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn physical_messages_break_equal_timestamp_ties_by_id() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let scope = scope(project(PROJECT_A));
        create_thread(&pool, &scope, "thread", "owner").await?;
        for id in ["b", "a"] {
            sqlx::query(
                "INSERT INTO public.scarlett_messages \
                 (id,thread_id,content,role,type,\"createdAt\",\"createdAtZ\",\"resourceId\",org_id,project_id) \
                 VALUES ($1,'thread',$2,'assistant','v2','2027-01-01 00:00:00', \
                 '2027-01-01T00:00:00Z','owner','local',$3)",
            )
            .bind(id)
            .bind(BODY)
            .bind(scope.project_id())
            .execute(&pool)
            .await?;
        }
        let messages = physical_messages(&pool, &scope, "thread", "owner").await?;
        assert_eq!(
            messages
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        Ok(())
    })
    .await
}
