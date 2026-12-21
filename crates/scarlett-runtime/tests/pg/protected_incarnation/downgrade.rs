use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    AdmissionReceipt, AdmissionRequest, QueueAdmissionError, admit_turn,
};
use scarlett_runtime::pg::scarlett_memory::{self, MemoryError, NewMessage};
use scarlett_runtime::pg::protected_incarnation::check_protected_incarnation_scope;
use serde_json::json;
use sqlx::{Postgres, Transaction};

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn protected_writes_refuse_downgrade_while_ordinary_writes_work() -> TestResult {
    with_scratch(|pool, _| async move {
        let id = seed_protected(&pool).await?;
        sqlx::query(INSERT_PARENT).bind("ordinary").bind("resource").execute(&pool).await?;
        assert_parent_guards(&pool, &id).await?;
        assert_child_guards(&pool, &id).await?;
        assert_admission_fence(&pool, &id).await?;
        let message = NewMessage {
            id: "ordinary-message", thread_id: "ordinary", resource_id: "resource",
            role: "user", content: r#"{"stored":true}"#, created_at: None,
        };
        scarlett_memory::save_messages(&pool, &[message]).await?;
        let mixed = [
            NewMessage { content: r#"{"shouldRollBack":true}"#, ..message },
            NewMessage { id: "reserved-message", thread_id: &id, ..message },
        ];
        match scarlett_memory::save_messages(&pool, &mixed).await {
            Err(MemoryError::Database(error)) => {
                assert_eq!(GuardRefusal::from_sqlx(&error), Some(GuardRefusal::ChildScopeReserved));
            }
            other => return Err(io::Error::other(format!("reserved save must refuse: {other:?}")).into()),
        }
        let saved: (String, String, String) = sqlx::query_as(
            r#"SELECT thread_id, "resourceId", content FROM public.scarlett_messages WHERE id = 'ordinary-message'"#,
        ).fetch_one(&pool).await?;
        assert_eq!(saved, ("ordinary".to_owned(), "resource".to_owned(), message.content.to_owned()));
        let parent: (String, String, bool) = sqlx::query_as(
            r#"SELECT "resourceId", title, metadata IS NULL FROM public.scarlett_threads WHERE id = $1"#,
        ).bind(&id).fetch_one(&pool).await?;
        assert_eq!(parent, ("resource".to_owned(), String::new(), true));
        assert_terminal_receipt_does_not_reopen_parent(&pool, &id).await
    }).await
}

async fn seed_grant(tx: &mut Transaction<'_, Postgres>) -> TestResult<String> {
    sqlx::query("LOCK TABLE public.scarlett_threads IN ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await?;
    sqlx::query(DISABLE_MINT_REFUSAL).execute(&mut **tx).await?;
    Ok(sqlx::query_scalar(INSERT_GRANT)
        .fetch_one(&mut **tx)
        .await?)
}

async fn seed_protected(pool: &PgPool) -> TestResult<String> {
    let mut tx = pool.begin().await?;
    let id = seed_grant(&mut tx).await?;
    sqlx::query(INSERT_PARENT)
        .bind(&id)
        .bind("resource")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
        .execute(&mut *tx)
        .await?;
    sqlx::query(ENABLE_MINT_REFUSAL).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(id)
}

async fn assert_parent_guards(pool: &PgPool, id: &str) -> TestResult {
    use GuardRefusal::*;
    for reserved in ["scarlett-queue:", "scarlett-queue:bad-id"] {
        refused(
            sqlx::query(INSERT_PARENT)
                .bind(reserved)
                .bind("resource")
                .execute(pool)
                .await,
            NamespaceWithoutGrant,
        );
    }
    for (statement, reason) in [
        (
            "DELETE FROM public.scarlett_threads WHERE id = $1",
            DeleteRefused,
        ),
        (
            r#"UPDATE public.scarlett_threads SET "resourceId" = 'second' WHERE id = $1"#,
            RewriteRefused,
        ),
        (
            r#"UPDATE public.scarlett_threads SET metadata = '{"ownerId":"second"}' WHERE id = $1"#,
            RewriteRefused,
        ),
        (
            r#"UPDATE public.scarlett_threads SET "createdAt" = '-infinity' WHERE id = $1"#,
            RewriteRefused,
        ),
        (
            "UPDATE public.scarlett_threads SET id = 'ordinary-swap' WHERE id = $1",
            RewriteRefused,
        ),
        (
            "UPDATE public.scarlett_threads SET id = public.scarlett_threads.id || 'a' WHERE id = $1",
            RewriteRefused,
        ),
        (
            "UPDATE public.scarlett_threads SET id = $1 WHERE id = 'ordinary'",
            RewriteRefused,
        ),
        (
            "UPDATE public.scarlett_protected_incarnations SET profile_revision = 43 WHERE thread_id = $1",
            GrantImmutable,
        ),
        (
            "DELETE FROM public.scarlett_protected_incarnations WHERE thread_id = $1",
            GrantImmutable,
        ),
    ] {
        refused(sqlx::query(statement).bind(id).execute(pool).await, reason);
    }
    refused(
        sqlx::query(INSERT_PARENT)
            .bind(id)
            .bind("resource")
            .execute(pool)
            .await,
        RewriteRefused,
    );
    refused(
        sqlx::query("TRUNCATE public.scarlett_threads CASCADE")
            .execute(pool)
            .await,
        DeleteRefused,
    );
    refused(
        sqlx::query("TRUNCATE public.scarlett_protected_incarnations")
            .execute(pool)
            .await,
        GrantImmutable,
    );
    let touched = sqlx::query(r#"UPDATE public.scarlett_threads SET "updatedAt" = 'infinity', "updatedAtZ" = 'infinity' WHERE id = $1"#)
        .bind(id).execute(pool).await?;
    assert_eq!(touched.rows_affected(), 1);
    let touched_persisted: bool = sqlx::query_scalar(
        r#"SELECT "updatedAt" = 'infinity' AND "updatedAtZ" = 'infinity' FROM public.scarlett_threads WHERE id = $1"#,
    ).bind(id).fetch_one(pool).await?;
    assert!(touched_persisted);
    let title: String = sqlx::query_scalar(
        "UPDATE public.scarlett_threads SET title = 'ordinary rename' WHERE id = 'ordinary' RETURNING title",
    ).fetch_one(pool).await?;
    assert_eq!(title, "ordinary rename");
    Ok(())
}

async fn assert_child_guards(pool: &PgPool, id: &str) -> TestResult {
    let statements = [
        r#"INSERT INTO public.scarlett_messages (id, thread_id, content, role, type, "createdAt") VALUES ('message', $1, 'body', 'user', 'text', now())"#,
        r#"INSERT INTO public.scarlett_thread_state ("threadId", type, value) VALUES ($1, 'state', '{}')"#,
        "INSERT INTO public.memory_messages_384 (id, metadata) VALUES ('message', jsonb_build_object('thread_id', $1::text))",
        "INSERT INTO public.memory_observations_384 (id, metadata) VALUES ('vector', jsonb_build_object('thread_id', $1::text))",
    ];
    for statement in statements {
        for thread in [id, "scarlett-queue:nonexistent"] {
            refused(
                sqlx::query(statement).bind(thread).execute(pool).await,
                GuardRefusal::ChildScopeReserved,
            );
        }
        sqlx::query(statement)
            .bind("ordinary")
            .execute(pool)
            .await?;
    }
    for statement in [
        "UPDATE public.scarlett_messages SET thread_id = $1 WHERE id = 'message'",
        r#"UPDATE public.scarlett_thread_state SET "threadId" = $1 WHERE "threadId" = 'ordinary'"#,
        "UPDATE public.memory_messages_384 SET metadata = jsonb_build_object('thread_id', $1::text) WHERE id = 'message'",
        "UPDATE public.memory_observations_384 SET metadata = jsonb_build_object('thread_id', $1::text) WHERE id = 'vector'",
    ] {
        refused(
            sqlx::query(statement).bind(id).execute(pool).await,
            GuardRefusal::ChildScopeReserved,
        );
    }
    assert_old_child_scope(pool).await
}

async fn assert_old_child_scope(pool: &PgPool) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(r#"
        ALTER TABLE public.scarlett_messages DISABLE TRIGGER scarlett_protected_incarnation_child_guard;
        INSERT INTO public.scarlett_messages (id, thread_id, content, role, type, "createdAt")
            VALUES ('dirty', 'scarlett-queue:orphan', 'previous', 'user', 'text', now());
        ALTER TABLE public.scarlett_messages ENABLE ALWAYS TRIGGER scarlett_protected_incarnation_child_guard;
    "#).execute(&mut *tx).await?;
    tx.commit().await?;
    for statement in [
        "DELETE FROM public.scarlett_messages WHERE id = 'dirty'",
        "UPDATE public.scarlett_messages SET thread_id = 'ordinary' WHERE id = 'dirty'",
        "TRUNCATE public.scarlett_messages",
    ] {
        refused(
            sqlx::query(statement).execute(pool).await,
            GuardRefusal::ChildScopeReserved,
        );
    }
    let remaining: (String, String) =
        sqlx::query_as("SELECT thread_id, content FROM public.scarlett_messages WHERE id = 'dirty'")
            .fetch_one(pool)
            .await?;
    assert_eq!(
        remaining,
        ("scarlett-queue:orphan".to_owned(), "previous".to_owned())
    );
    Ok(())
}

async fn assert_admission_fence(pool: &PgPool, id: &str) -> TestResult {
    let request = AdmissionRequest {
        thread_id: id,
        resource_id: "resource",
        payload: json!({"turn":1}),
        retry_key: Some("retry"),
    };
    match admit_turn(pool, &request).await {
        Err(QueueAdmissionError::Sql { source, .. }) => {
            assert_eq!(
                GuardRefusal::from_sqlx(&source),
                Some(GuardRefusal::ChildScopeReserved)
            );
        }
        other => {
            return Err(
                io::Error::other(format!("protected admission must refuse: {other:?}")).into(),
            );
        }
    }
    let ordinary = AdmissionRequest {
        thread_id: "ordinary",
        ..request
    };
    assert!(matches!(
        admit_turn(pool, &ordinary).await?,
        AdmissionReceipt::Admitted(_)
    ));
    assert!(matches!(
        admit_turn(pool, &ordinary).await?,
        AdmissionReceipt::Replayed(_)
    ));
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT thread_id FROM public.scarlett_agent_turn_admissions")
            .fetch_all(pool)
            .await?;
    assert_eq!(rows, ["ordinary"]);
    Ok(())
}

async fn assert_terminal_receipt_does_not_reopen_parent(pool: &PgPool, id: &str) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_threads IN ROW SHARE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::query("ALTER TABLE public.scarlett_agent_turn_admissions DISABLE TRIGGER scarlett_protected_incarnation_child_guard")
        .execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_agent_turn_admissions \
        (admission_id, thread_id, resource_id, seq, state, payload, created_at, updated_at) \
        VALUES ('legacy-admission', $1, 'resource', 1, 'queued', '{}', 1, 2)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("ALTER TABLE public.scarlett_agent_turn_admissions ENABLE ALWAYS TRIGGER scarlett_protected_incarnation_child_guard")
        .execute(&mut *tx).await?;
    tx.commit().await?;
    let delete_parent = "DELETE FROM public.scarlett_threads WHERE id = $1";
    assert_sqlstate(
        sqlx::query(delete_parent).bind(id).execute(pool).await,
        "P0001",
    );
    let terminal = "UPDATE public.scarlett_agent_turn_admissions SET state = 'completed' \
        WHERE admission_id = 'legacy-admission'";
    refused(
        sqlx::query(terminal).execute(pool).await,
        GuardRefusal::ChildScopeReserved,
    );
    sqlx::raw_sql(&format!("ALTER TABLE public.scarlett_agent_turn_admissions \
        DISABLE TRIGGER scarlett_protected_incarnation_child_guard; {terminal}; \
        ALTER TABLE public.scarlett_agent_turn_admissions ENABLE ALWAYS TRIGGER scarlett_protected_incarnation_child_guard"))
        .execute(pool).await?;
    refused(
        sqlx::query(delete_parent).bind(id).execute(pool).await,
        GuardRefusal::DeleteRefused,
    );
    let remaining: (String, String) = sqlx::query_as("SELECT a.thread_id, a.state \
        FROM public.scarlett_agent_turn_admissions a JOIN public.scarlett_threads t ON t.id = a.thread_id \
        WHERE a.admission_id = 'legacy-admission'").fetch_one(pool).await?;
    assert_eq!(remaining, (id.to_owned(), "completed".to_owned()));
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn missing_grant_evidence_never_reopens_reserved_parent() -> TestResult {
    with_scratch(|pool, _| async move {
        let mut tx = pool.begin().await?;
        let id: String = sqlx::query_scalar("SELECT 'scarlett-queue:' || pg_catalog.gen_random_uuid()::text")
            .fetch_one(&mut *tx).await?;
        sqlx::query("ALTER TABLE public.scarlett_threads DISABLE TRIGGER scarlett_protected_incarnation_thread_guard")
            .execute(&mut *tx).await?;
        sqlx::query(INSERT_PARENT).bind(&id).bind("resource").execute(&mut *tx).await?;
        sqlx::query("ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_protected_incarnation_thread_guard")
            .execute(&mut *tx).await?;
        tx.commit().await?;
        let mut tx = pool.begin().await?;
        sqlx::query("LOCK TABLE public.scarlett_threads IN ROW EXCLUSIVE MODE").execute(&mut *tx).await?;
        sqlx::query(DISABLE_MINT_REFUSAL).execute(&mut *tx).await?;
        refused(sqlx::query("INSERT INTO public.scarlett_protected_incarnations \
            (thread_id, resource_id, org_id, user_id, profile_revision, created_at) \
            VALUES ($1, 'resource', 'org', 'user', 42, 0)")
            .bind(&id).execute(&mut *tx).await, GuardRefusal::RewriteRefused);
        tx.rollback().await?;
        for (drop_table, reason) in [(false, GuardRefusal::NamespaceWithoutGrant), (true, GuardRefusal::SchemaMissing)] {
            if drop_table {
                sqlx::query("DROP TABLE public.scarlett_protected_incarnations").execute(&pool).await?;
            }
            refused(sqlx::query(r#"UPDATE public.scarlett_threads SET "updatedAt" = now() WHERE id = $1"#)
                .bind(&id).execute(&pool).await, reason);
            refused(sqlx::query("DELETE FROM public.scarlett_threads WHERE id = $1")
                .bind(&id).execute(&pool).await, reason);
        }
        sqlx::query(INSERT_PARENT).bind("Scarlett-queue:ordinary").bind("resource").execute(&pool).await?;
        assert_eq!(sqlx::query("DELETE FROM public.scarlett_threads WHERE id = 'Scarlett-queue:ordinary'").execute(&pool).await?.rows_affected(), 1);
        let still_reserved: String = sqlx::query_scalar("SELECT id FROM public.scarlett_threads")
            .fetch_one(&pool).await?;
        assert_eq!(still_reserved, id);
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn scope_matches_all_fields_under_the_parent_lock() -> TestResult {
    with_scratch(|pool, _| async move {
        let id = seed_protected(&pool).await?;
        let missing_id: String =
            sqlx::query_scalar("SELECT 'scarlett-queue:' || pg_catalog.gen_random_uuid()::text")
                .fetch_one(&pool)
                .await?;
        let mut tx = pool.begin().await?;
        for malformed in [
            "scarlett-queue:",
            "scarlett-queue:34a10b3f-c7d1-4320-A79d-7bb390fb9dba",
            "scarlett-queue:34a10b3f-c7d1-1320-a79d-7bb390fb9dba",
            "scarlett-queue:34a10b3f-c7d1-4320-179d-7bb390fb9dba",
        ] {
            assert!(matches!(
                check_protected_incarnation_scope(
                    &mut tx, malformed, "resource", "org", "user", 42
                )
                .await,
                Err(ProtectedIncarnationError::InvalidScope)
            ));
        }
        for (candidate, resource, org, user, revision) in [
            (id.as_str(), "wrong", "org", "user", 42),
            (&id, "resource", "ORG", "user", 42),
            (&id, "resource", "org", "wrong", 42),
            (&id, "resource", "org", "user", 41),
            (&missing_id, "resource", "org", "user", 42),
        ] {
            assert!(matches!(
                check_protected_incarnation_scope(
                    &mut tx, candidate, resource, org, user, revision
                )
                .await,
                Err(ProtectedIncarnationError::ScopeRefused)
            ));
        }
        for bad_identity in ["", &"é".repeat(129)] {
            assert!(matches!(
                check_protected_incarnation_scope(
                    &mut tx,
                    &id,
                    "resource",
                    "org",
                    bad_identity,
                    42
                )
                .await,
                Err(ProtectedIncarnationError::InvalidScope)
            ));
        }
        tx.rollback().await?;
        let mut tx = pool.begin().await?;
        check_protected_incarnation_scope(&mut tx, &id, "resource", "org", "user", 42).await?;
        let nowait =
            sqlx::query("SELECT id FROM public.scarlett_threads WHERE id = $1 FOR UPDATE NOWAIT")
                .bind(&id)
                .fetch_one(&pool)
                .await;
        assert_sqlstate(nowait, "55P03");
        tx.rollback().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn production_mint_is_disabled_and_fixture_pair_is_atomic() -> TestResult {
    with_scratch(|pool, _| async move {
        let mut tx = pool.begin().await?;
        sqlx::raw_sql("SET LOCAL scarlett.queue_provisioner = 'true'; SET LOCAL scarlett.org_id = 'org'")
            .execute(&mut *tx).await?;
        refused(sqlx::query(INSERT_GRANT).execute(&mut *tx).await, GuardRefusal::ProvisioningUnavailable);
        tx.rollback().await?;

        let mut tx = pool.begin().await?;
        let id = seed_grant(&mut tx).await?;
        assert_eq!(id.len(), 51);
        assert!(id.starts_with("scarlett-queue:"));
        assert_eq!(id.as_bytes()[29], b'4');
        assert!(b"89ab".contains(&id.as_bytes()[34]));
        assert_sqlstate(tx.commit().await, "23503");

        let mut tx = pool.begin().await?;
        refused(sqlx::query("INSERT INTO public.scarlett_protected_incarnations \
            (thread_id, resource_id, org_id, user_id, profile_revision, created_at) \
            VALUES ('scarlett-queue:34a10b3f-c7d1-4320-a79d-7bb390fb9dba', 'resource', 'org', 'user', 42, 0)")
            .execute(&mut *tx).await, GuardRefusal::ProvisioningUnavailable);
        tx.rollback().await?;

        let mut tx = pool.begin().await?;
        let id = seed_grant(&mut tx).await?;
        refused(sqlx::query(INSERT_PARENT).bind(&id).bind("wrong").execute(&mut *tx).await,
            GuardRefusal::GrantResourceMismatch);
        tx.rollback().await?;
        let grants: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_protected_incarnations")
            .fetch_one(&pool).await?;
        assert_eq!(grants, 0);
        assert_grant_validation(&pool).await?;
        let id = seed_protected(&pool).await?;
        let pair: (String, String) = sqlx::query_as(
            r#"SELECT g.resource_id, t."resourceId" FROM public.scarlett_protected_incarnations g JOIN public.scarlett_threads t ON t.id = g.thread_id WHERE t.id = $1"#,
        ).bind(id).fetch_one(&pool).await?;
        assert_eq!(pair, ("resource".to_owned(), "resource".to_owned()));
        Ok(())
    }).await
}

async fn assert_grant_validation(pool: &PgPool) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_threads IN ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::query(DISABLE_MINT_REFUSAL).execute(&mut *tx).await?;
    refused(
        sqlx::query("INSERT INTO public.scarlett_protected_incarnations \
            (thread_id, resource_id, org_id, user_id, profile_revision, created_at) \
            VALUES ('scarlett-queue:34a10b3f-c7d1-4320-A79d-7bb390fb9dba', 'resource', 'org', 'user', 42, 0)")
            .execute(&mut *tx)
            .await,
        GuardRefusal::NamespaceWithoutGrant,
    );
    tx.rollback().await?;
    for (resource, org, user, revision) in [
        ("", "org", "user", 42_i64),
        ("resource", "", "user", 42),
        ("resource", "org", "", 42),
        ("resource", "org", "user", 0),
        (&"é".repeat(129), "org", "user", 42),
    ] {
        let mut tx = pool.begin().await?;
        sqlx::query("LOCK TABLE public.scarlett_threads IN ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        sqlx::query(DISABLE_MINT_REFUSAL).execute(&mut *tx).await?;
        let insert = sqlx::query("INSERT INTO public.scarlett_protected_incarnations \
            (resource_id, org_id, user_id, profile_revision, created_at) VALUES ($1, $2, $3, $4, 0)")
            .bind(resource).bind(org).bind(user).bind(revision).execute(&mut *tx).await;
        assert_sqlstate(insert, "23514");
        tx.rollback().await?;
    }
    Ok(())
}
