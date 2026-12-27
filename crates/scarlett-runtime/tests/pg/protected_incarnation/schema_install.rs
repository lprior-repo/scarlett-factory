use super::*;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn concurrent_installs_serialize_and_preserve_ordinary_receipts() -> TestResult {
    with_scratch_bare(|pool, _| async move {
        sqlx::query(INSERT_PARENT)
            .bind("ordinary")
            .bind("resource")
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_agent_turn_admissions \
            (admission_id, thread_id, resource_id, seq, state, payload, created_at, updated_at) \
            VALUES ('previous', 'ordinary', 'resource', 1, 'completed', '{}', 1, 2)",
        )
        .execute(&pool)
        .await?;
        assert!(matches!(
            check_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::IncompatibleSchema("grant table"))
        ));
        tokio::try_join!(
            ensure_protected_incarnation_schema(&pool),
            ensure_protected_incarnation_schema(&pool)
        )?;
        check_protected_incarnation_schema(&pool).await?;
        let row: (String, bool) = sqlx::query_as(
            "SELECT state, settlement_fingerprint IS NULL \
            FROM public.scarlett_agent_turn_admissions WHERE admission_id = 'previous'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, ("completed".to_owned(), true));
        refused(
            sqlx::query(INSERT_PARENT)
                .bind("scarlett-queue:")
                .bind("resource")
                .execute(&pool)
                .await,
            GuardRefusal::NamespaceWithoutGrant,
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn dirty_reserved_parent_and_orphan_child_prevent_atomic_install() -> TestResult {
    with_scratch_bare(|pool, _| async move {
        sqlx::query(INSERT_PARENT)
            .bind("scarlett-queue:dirty")
            .bind("resource")
            .execute(&pool)
            .await?;
        assert!(matches!(
            ensure_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::DirtyReservedData("parent rows"))
        ));
        sqlx::query("DELETE FROM public.scarlett_threads WHERE id = 'scarlett-queue:dirty'")
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO public.memory_observations_384 (id, metadata) VALUES \
            ('orphan', '{\"thread_id\":\"scarlett-queue:orphan\"}')",
        )
        .execute(&pool)
        .await?;
        assert!(matches!(
            ensure_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::DirtyReservedData("child rows"))
        ));
        let installed: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.scarlett_protected_incarnations') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert!(!installed, "dirty install must not leave partial DDL");
        let removed = sqlx::query("DELETE FROM public.memory_observations_384 WHERE id = 'orphan'")
            .execute(&pool)
            .await?;
        assert_eq!(
            removed.rows_affected(),
            1,
            "migration must not clean up legacy data"
        );
        ensure_protected_incarnation_schema(&pool).await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn existing_incompatible_schema_is_refused_not_replaced() -> TestResult {
    with_scratch(|pool, _| async move {
        let mut tx = pool.begin().await?;
        sqlx::query("ALTER TABLE public.scarlett_protected_incarnations DROP CONSTRAINT scarlett_protected_incarnations_parent_fkey")
            .execute(&mut *tx).await?;
        tx.commit().await?;
        assert!(matches!(ensure_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::IncompatibleSchema("grant constraints"))));
        let foreign_key_exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_constraint \
            WHERE conrelid = 'public.scarlett_protected_incarnations'::regclass AND contype = 'f')")
            .fetch_one(&pool).await?;
        assert!(!foreign_key_exists, "installer must not mutate an unknown schema");
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn readiness_rejects_disabled_guard_and_new_unguarded_vectors() -> TestResult {
    with_scratch(|pool, _| async move {
        sqlx::query(DISABLE_MINT_REFUSAL).execute(&pool).await?;
        assert!(matches!(check_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::IncompatibleSchema("guard trigger"))));
        sqlx::query(ENABLE_MINT_REFUSAL).execute(&pool).await?;
        check_protected_incarnation_schema(&pool).await?;
        sqlx::query("ALTER TABLE public.scarlett_threads DISABLE TRIGGER scarlett_agent_turn_admissions_thread_guard")
            .execute(&pool).await?;
        assert!(matches!(check_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::IncompatibleSchema("admission lifecycle trigger"))));
        sqlx::query("ALTER TABLE public.scarlett_threads ENABLE TRIGGER scarlett_agent_turn_admissions_thread_guard")
            .execute(&pool).await?;
        sqlx::query("CREATE TABLE public.memory_messages_768 (metadata jsonb)").execute(&pool).await?;
        assert!(matches!(check_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::IncompatibleSchema("trigger count"))));
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn readonly_target_is_refused_without_install() -> TestResult {
    with_scratch_bare(|pool, options| async move {
        let readonly = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.options([("default_transaction_read_only", "on")]))
            .await?;
        assert!(matches!(
            ensure_protected_incarnation_schema(&readonly).await,
            Err(ProtectedIncarnationError::UnsupportedDatabase)
        ));
        readonly.close().await;
        assert!(matches!(
            check_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::IncompatibleSchema("grant table"))
        ));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn maintenance_leaves_child_first_writers_unblocked() -> TestResult {
    with_scratch_bare(|pool, _| async move {
        for installed in [false, true] {
            let mut writer = pool.begin().await?;
            sqlx::query("LOCK TABLE public.scarlett_messages IN ROW EXCLUSIVE MODE")
                .execute(&mut *writer)
                .await?;
            let maintenance = async {
                if installed {
                    check_protected_incarnation_schema(&pool).await
                } else {
                    ensure_protected_incarnation_schema(&pool).await
                }
            };
            let result =
                tokio::time::timeout(std::time::Duration::from_secs(2), maintenance).await?;
            assert!(matches!(
                result,
                Err(ProtectedIncarnationError::SchemaBusy("relation lock"))
            ));
            sqlx::query("SET LOCAL lock_timeout = '1s'")
                .execute(&mut *writer)
                .await?;
            let id = if installed {
                "ordinary-after-install"
            } else {
                "ordinary-before-install"
            };
            sqlx::query(INSERT_PARENT)
                .bind(id)
                .bind("resource")
                .execute(&mut *writer)
                .await?;
            writer.commit().await?;
            if !installed {
                let present: bool = sqlx::query_scalar(
                    "SELECT to_regclass('public.scarlett_protected_incarnations') IS NOT NULL",
                )
                .fetch_one(&pool)
                .await?;
                assert!(!present);
                ensure_protected_incarnation_schema(&pool).await?;
            }
        }
        check_protected_incarnation_schema(&pool).await?;
        for statement in [
            "DO $$ BEGIN RAISE too_many_rows; END $$",
            "DO $$ BEGIN RAISE assert_failure; END $$",
        ] {
            let Err(error) = sqlx::query(statement).execute(&pool).await else {
                return Err(io::Error::other("fixture did not raise a built-in SQLSTATE").into());
            };
            assert_eq!(GuardRefusal::from_sqlx(&error), None);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster"]
async fn install_bounds_parent_relation_lock_wait() -> TestResult {
    with_scratch_bare(|pool, _| async move {
        let mut blocker = pool.begin().await?;
        sqlx::query("LOCK TABLE public.scarlett_threads IN ROW EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await?;
        assert!(matches!(
            ensure_protected_incarnation_schema(&pool).await,
            Err(ProtectedIncarnationError::SchemaBusy("relation lock"))
        ));
        blocker.rollback().await?;
        ensure_protected_incarnation_schema(&pool).await?;
        check_protected_incarnation_schema(&pool).await?;
        Ok(())
    })
    .await
}
