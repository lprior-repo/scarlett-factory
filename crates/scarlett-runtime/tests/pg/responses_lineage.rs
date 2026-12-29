#[path = "support/mod.rs"]
mod support;

use scarlett_runtime::pg::memory_threads::delete_thread_locked;
use scarlett_runtime::pg::responses_lineage::{
    LineageError, NewResponse, StoredResponse, append_in, check_turn_in, content_in, delete_in,
    ensure_schema_in, get_in, lock_in, previous_in, turn_in,
};
use scarlett_runtime::pg::scarlett_memory::{NewMessage, ensure_thread, raw};
use sqlx::PgPool;

fn ddl() -> String {
    format!(
        "{}{}",
        support::MEMORY_THREADS_SCHEMA,
        support::THREAD_STATE_DDL
    )
}
const BODY: &str = r#"{"format":2,"metadata":{"scarlett":{"response":{"agentId":"claimed"}}}}"#;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn row<'a>(id: &'a str, role: &'a str) -> NewMessage<'a> {
    NewMessage {
        id,
        thread_id: "thread",
        resource_id: "owner",
        role,
        content: BODY,
        created_at: None,
    }
}

async fn install(pool: &PgPool) -> TestResult<()> {
    let mut tx = pool.begin().await?;
    ensure_schema_in(&mut tx).await?;
    ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn schema_install_accepts_fresh_and_complete_states() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        let mut tx = pool.begin().await?;
        ensure_schema_in(&mut tx).await?;
        ensure_schema_in(&mut tx).await?;
        tx.commit().await?;
        let complete: bool = sqlx::query_scalar(
            r#"SELECT to_regclass('public.scarlett_responses') IS NOT NULL
                AND to_regclass('public.scarlett_response_members') IS NOT NULL
                AND to_regclass('public.scarlett_responses_conversation_idx') IS NOT NULL
                AND to_regprocedure('public.scarlett_retire_response_membership()') IS NOT NULL
                AND EXISTS (
                    SELECT 1 FROM pg_trigger
                    WHERE tgrelid = to_regclass('public.scarlett_messages')
                      AND tgname = 'scarlett_retire_response_membership'
                      AND NOT tgisinternal
                )"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(complete);
        Ok(())
    })
    .await?;

    support::with_scratch_database(&ddl(), |pool| async move {
        sqlx::query("CREATE TABLE public.scarlett_responses (response_id text PRIMARY KEY)")
            .execute(&pool)
            .await?;
        let mut tx = pool.begin().await?;
        let result = ensure_schema_in(&mut tx).await;
        assert!(matches!(result, Err(sqlx::Error::Protocol(_))));
        tx.rollback().await?;
        let untouched: bool = sqlx::query_scalar(
            r#"SELECT to_regclass('public.scarlett_response_members') IS NULL
                AND to_regclass('public.scarlett_responses_conversation_idx') IS NULL
                AND to_regprocedure('public.scarlett_retire_response_membership()') IS NULL
                AND NOT EXISTS (
                    SELECT 1 FROM pg_trigger
                    WHERE tgrelid = to_regclass('public.scarlett_messages')
                      AND tgname = 'scarlett_retire_response_membership'
                      AND NOT tgisinternal
                )"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(untouched);
        Ok(())
    })
    .await
}

async fn store(
    pool: &PgPool,
    messages: &[NewMessage<'_>],
    previous: Option<&StoredResponse>,
) -> TestResult<StoredResponse> {
    let mut tx = pool.begin().await?;
    append_in(
        &mut tx,
        NewResponse {
            agent_id: "actual",
            previous,
        },
        messages,
    )
    .await?;
    let saved = get_in(&mut tx, messages.last().ok_or("empty test turn")?.id)
        .await?
        .ok_or("missing stored response")?;
    tx.commit().await?;
    Ok(saved)
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn deletion_does_not_reattach_reused_members_or_reparent_descendants() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        assert!(ensure_thread(&pool, "thread", "owner").await?);
        let unrelated = row("unrelated", "assistant");
        raw::save_messages(&pool, &[unrelated]).await?;
        install(&pool).await?;
        let mut read = pool.begin().await?;
        assert!(get_in(&mut read, unrelated.id).await?.is_none());
        read.commit().await?;

        let reused = row("reused", "user");
        let owned = NewMessage {
            content: r#"{"text":"only root owns this"}"#,
            ..row("owned", "user")
        };
        let root = store(&pool, &[reused, owned, row("root", "assistant")], None).await?;
        let child = store(
            &pool,
            &[row("child-input", "user"), row("child", "assistant")],
            Some(&root),
        )
        .await?;
        let sibling = store(&pool, &[row("sibling", "assistant")], Some(&root)).await?;
        let mut tx = pool.begin().await?;
        assert_eq!(previous_in(&mut tx, &child).await?, Some(root.clone()));
        assert_eq!(previous_in(&mut tx, &sibling).await?, Some(root.clone()));
        let bytes = i64::try_from(BODY.len() * 2 + owned.content.len())?;
        assert!(matches!(
            turn_in(&mut tx, &root, 2, bytes).await,
            Err(LineageError::HistoryLimit)
        ));
        assert!(matches!(
            turn_in(&mut tx, &root, 3, bytes - 1).await,
            Err(LineageError::HistoryLimit)
        ));
        assert_eq!(
            turn_in(&mut tx, &root, 3, bytes).await?,
            [
                ("user".to_owned(), BODY.to_owned()),
                ("user".to_owned(), owned.content.to_owned()),
                ("assistant".to_owned(), BODY.to_owned()),
            ]
        );
        tx.commit().await?;

        raw::delete_messages(&pool, &[reused.id.to_owned()]).await?;
        raw::save_messages(&pool, &[reused]).await?;
        let mut tx = pool.begin().await?;
        assert!(matches!(
            turn_in(&mut tx, &root, 3, bytes).await,
            Err(LineageError::Changed)
        ));
        delete_in(&mut tx, &root).await?;
        let surviving: Vec<String> =
            sqlx::query_scalar("SELECT id FROM public.scarlett_messages ORDER BY id")
                .fetch_all(&mut *tx)
                .await?;
        assert_eq!(
            surviving,
            [
                "child",
                "child-input",
                "owned",
                "reused",
                "sibling",
                "unrelated"
            ]
        );
        assert_eq!(get_in(&mut tx, "child").await?, Some(child.clone()));
        assert_eq!(child.previous_response_id.as_deref(), Some("root"));
        tx.commit().await?;

        raw::save_messages(&pool, &[row("root", "assistant")]).await?;
        let mut tx = pool.begin().await?;
        assert!(get_in(&mut tx, "root").await?.is_none());
        assert!(matches!(
            previous_in(&mut tx, &child).await,
            Err(LineageError::Changed)
        ));
        tx.commit().await?;
        raw::delete_messages(&pool, &["root".to_owned()]).await?;
        let replacement = store(&pool, &[row("root", "assistant")], None).await?;
        assert_ne!(replacement, root);
        let mut tx = pool.begin().await?;
        assert!(matches!(
            previous_in(&mut tx, &child).await,
            Err(LineageError::Changed)
        ));
        assert!(matches!(
            delete_in(&mut tx, &root).await,
            Err(LineageError::Changed)
        ));
        assert_eq!(get_in(&mut tx, "root").await?, Some(replacement));
        tx.commit().await?;

        raw::delete_messages(&pool, &["child".to_owned()]).await?;
        raw::save_messages(&pool, &[row("child", "assistant")]).await?;
        let mut tx = pool.begin().await?;
        assert!(get_in(&mut tx, "child").await?.is_none());
        let child_input: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_messages WHERE id = 'child-input')",
        )
        .fetch_one(&mut *tx)
        .await?;
        assert!(child_input);
        tx.commit().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn transfer_changes_authority_without_rewriting_native_content() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        assert!(ensure_thread(&pool, "thread", "owner").await?);
        install(&pool).await?;
        let root = store(
            &pool,
            &[row("input", "user"), row("root", "assistant")],
            None,
        )
        .await?;
        let mut locked = pool.begin().await?;
        assert_eq!(lock_in(&mut locked, "root").await?, Some(root.clone()));
        let mut concurrent = pool.begin().await?;
        let try_lock = sqlx::query(
            "SELECT id FROM public.scarlett_threads WHERE id = 'thread' FOR UPDATE NOWAIT",
        )
        .execute(&mut *concurrent)
        .await;
        let lock_error = try_lock.err().and_then(|error| {
            error
                .as_database_error()?
                .code()
                .map(|code| code.into_owned())
        });
        assert_eq!(lock_error.as_deref(), Some("55P03"));
        concurrent.rollback().await?;
        locked.commit().await?;
        let edited = NewMessage {
            content: r#"{"other":"generic edit"}"#,
            ..row("root", "assistant")
        };
        raw::save_messages(&pool, &[edited]).await?;
        sqlx::raw_sql(
            r#"UPDATE public.scarlett_threads SET "resourceId" = 'other' WHERE id = 'thread';
               UPDATE public.scarlett_messages SET "resourceId" = 'other' WHERE thread_id = 'thread'"#,
        )
        .execute(&pool)
        .await?;

        let mut tx = pool.begin().await?;
        assert!(matches!(
            delete_in(&mut tx, &root).await,
            Err(LineageError::Changed)
        ));
        let current = get_in(&mut tx, "root")
            .await?
            .ok_or("transfer retired response")?;
        assert_eq!(current.agent_id, "actual");
        assert_eq!(current.resource_id, "other");
        let cap = i64::try_from(BODY.len())?;
        assert!(matches!(
            content_in(&mut tx, &current, cap - 1).await,
            Err(LineageError::HistoryLimit)
        ));
        assert_eq!(content_in(&mut tx, &current, cap).await?, BODY);
        check_turn_in(&mut tx, &current).await?;
        let transcript: (String, String) = sqlx::query_as(
            r#"SELECT "resourceId", content FROM public.scarlett_messages WHERE id = 'root'"#,
        )
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(transcript, ("other".to_owned(), edited.content.to_owned()));
        tx.commit().await?;

        assert!(delete_thread_locked(&pool, "thread", Some("other")).await?);
        assert!(ensure_thread(&pool, "thread", "owner").await?);
        raw::save_messages(&pool, &[row("root", "assistant")]).await?;
        let mut tx = pool.begin().await?;
        assert!(get_in(&mut tx, "root").await?.is_none());
        tx.commit().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn a_generic_rehome_cannot_reattach_a_member_and_failed_append_is_atomic() -> TestResult<()> {
    support::with_scratch_database(&ddl(), |pool| async move {
        for thread in ["thread", "different"] {
            assert!(ensure_thread(&pool, thread, "owner").await?);
        }
        install(&pool).await?;
        let root = store(
            &pool,
            &[row("input", "user"), row("root", "assistant")],
            None,
        )
        .await?;
        let mut tx = pool.begin().await?;
        let rejected = append_in(
            &mut tx,
            NewResponse {
                agent_id: "actual",
                previous: Some(&root),
            },
            &[row("not-saved", "user"), row("input", "assistant")],
        )
        .await;
        assert!(matches!(rejected, Err(LineageError::Transcript(_))));
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM public.scarlett_messages ORDER BY id")
                .fetch_all(&mut *tx)
                .await?;
        assert_eq!(ids, ["input", "root"]);
        tx.commit().await?;

        for thread in ["different", "thread"] {
            sqlx::query("UPDATE public.scarlett_messages SET thread_id = $1 WHERE id = 'input'")
                .bind(thread)
                .execute(&pool)
                .await?;
        }
        let mut tx = pool.begin().await?;
        assert!(matches!(
            check_turn_in(&mut tx, &root).await,
            Err(LineageError::Changed)
        ));
        delete_in(&mut tx, &root).await?;
        let id: String = sqlx::query_scalar("SELECT id FROM public.scarlett_messages")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(id, "input");
        tx.commit().await?;
        Ok(())
    })
    .await
}
