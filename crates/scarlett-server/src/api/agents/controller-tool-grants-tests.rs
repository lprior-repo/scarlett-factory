use std::sync::Arc;

use scarlett_runtime::turn::{approval_park::ApprovalHub, controller_turn::ToolPermission};

use super::{
    tool_grants,
    tool_permissions::{Origin, Scoped, category},
};
use crate::units::agent_controller::{
    lifecycle::ensure_thread, test_support::storage_at,
};

const RESOURCE: &str = "d9100000-0000-4000-8000-000000000001";
const OTHER_RESOURCE: &str = "d9100000-0000-4000-8000-000000000003";
const REPOSITORY: &str = "d9100000-0000-4000-8000-000000000002";
const SESSION: &str = "durable-grants-session";
const THREAD: &str = SESSION;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn saved_grant_survives_reload_and_deny_or_revoke_changes_the_next_call() -> TestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    tool_grants::ensure_schema(&storage.pool).await?;
    ensure_thread(&storage.pool, THREAD, RESOURCE, REPOSITORY).await?;
    sqlx::query(r#"UPDATE scarlett_threads SET metadata = metadata || '{"permissionRules":{"categories":{"edit":"ask"}}}'::jsonb WHERE id = $1 AND "resourceId" = $2"#).bind(THREAD).bind(RESOURCE).execute(&storage.pool).await?;
    let hub = Arc::new(ApprovalHub::default());
    let policies = Scoped {
        pool: storage.pool.clone(),
        hub: Arc::clone(&hub),
        thread: THREAD.to_owned(),
        resource: RESOURCE.to_owned(),
        session: None,
        origin: Origin::Chat,
    };
    assert_eq!(
        policies.resolve("factory_apply_patch").await,
        ToolPermission::Ask
    );
    tool_grants::save(
        &storage.pool,
        RESOURCE,
        THREAD,
        category("factory_apply_patch").expect("patch category"),
        "factory_apply_patch",
    )
    .await?;
    hub.with_state(|state| state.grant_category("factory_apply_patch", THREAD))?;
    assert_eq!(
        policies.resolve("factory_apply_patch").await,
        ToolPermission::Allow
    );
    let restored = Arc::new(ApprovalHub::default());
    tool_grants::restore(&storage.pool, &restored, RESOURCE, THREAD).await?;
    let restored_policies = Scoped {
        pool: storage.pool.clone(),
        hub: restored,
        thread: THREAD.to_owned(),
        resource: RESOURCE.to_owned(),
        session: None,
        origin: Origin::Chat,
    };
    assert_eq!(
        restored_policies.resolve("factory_write_plan").await,
        ToolPermission::Allow
    );
    assert_eq!(
        restored_policies.resolve("factory_apply_patch").await,
        ToolPermission::Allow
    );
    sqlx::query(r#"UPDATE scarlett_threads SET metadata = metadata || '{"permissionRules":{"categories":{"edit":"deny"}}}'::jsonb WHERE id = $1"#)
        .bind(THREAD)
        .execute(&storage.pool)
        .await?;
    assert_eq!(
        policies.resolve("factory_apply_patch").await,
        ToolPermission::Deny
    );
    sqlx::query(r#"UPDATE scarlett_threads SET metadata = metadata || '{"permissionRules":{"categories":{"edit":"ask"}}}'::jsonb WHERE id = $1"#)
        .bind(THREAD)
        .execute(&storage.pool)
        .await?;
    assert!(tool_grants::revoke_live(&storage.pool, Some(&hub), RESOURCE, THREAD, "edit").await?);
    assert_eq!(
        policies.resolve("factory_apply_patch").await,
        ToolPermission::Ask
    );
    assert_eq!(
        policies.resolve("factory_write_plan").await,
        ToolPermission::Ask
    );
    assert!(!tool_grants::revoke_live(&storage.pool, Some(&hub), RESOURCE, THREAD, "edit").await?);
    tool_grants::save(
        &storage.pool,
        RESOURCE,
        THREAD,
        "edit",
        "factory_apply_patch",
    )
    .await?;
    hub.with_state(|state| state.grant_category("factory_apply_patch", THREAD))?;
    tool_grants::remove_live(&hub, THREAD, "edit")?;
    assert_eq!(
        policies.resolve("factory_apply_patch").await,
        ToolPermission::Allow
    );
    assert!(tool_grants::revoke_live(&storage.pool, Some(&hub), RESOURCE, THREAD, "edit").await?);
    assert_eq!(
        policies.resolve("factory_apply_patch").await,
        ToolPermission::Ask
    );
    tool_grants::remove_live(&restored_policies.hub, THREAD, "edit")?;
    assert_eq!(
        restored_policies.resolve("factory_apply_patch").await,
        ToolPermission::Ask
    );
    Ok(())
}

#[tokio::test]
async fn save_rejects_foreign_grant_and_transfer_delete_clears_it() -> TestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    tool_grants::ensure_schema(&storage.pool).await?;
    ensure_thread(&storage.pool, THREAD, RESOURCE, REPOSITORY).await?;
    tool_grants::save(
        &storage.pool,
        RESOURCE,
        THREAD,
        "edit",
        "factory_apply_patch",
    )
    .await?;
    sqlx::query(r#"UPDATE scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
        .bind(THREAD)
        .bind(OTHER_RESOURCE)
        .execute(&storage.pool)
        .await?;
    assert!(matches!(
        tool_grants::save(
            &storage.pool,
            OTHER_RESOURCE,
            THREAD,
            "edit",
            "factory_apply_patch"
        )
        .await,
        Err(tool_grants::GrantError::ScopeConflict)
    ));
    let mut transaction = storage.pool.begin().await?;
    assert_eq!(
        tool_grants::delete_for_transfer(&mut *transaction, RESOURCE, THREAD).await?,
        1
    );
    transaction.commit().await?;
    assert!(
        tool_grants::list(&storage.pool, RESOURCE, THREAD)
            .await?
            .is_empty()
    );
    tool_grants::save(
        &storage.pool,
        OTHER_RESOURCE,
        THREAD,
        "edit",
        "factory_apply_patch",
    )
    .await?;
    assert_eq!(
        tool_grants::list(&storage.pool, OTHER_RESOURCE, THREAD)
            .await?
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn revoke_waits_for_restore_snapshot_and_leaves_no_live_grant() -> TestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    tool_grants::ensure_schema(&storage.pool).await?;
    ensure_thread(&storage.pool, THREAD, RESOURCE, REPOSITORY).await?;
    tool_grants::save(
        &storage.pool,
        RESOURCE,
        THREAD,
        "edit",
        "factory_apply_patch",
    )
    .await?;
    let hub = Arc::new(ApprovalHub::default());
    let hook = Arc::new(tool_grants::RestoreHook {
        snapshot: tokio::sync::Notify::new(),
        resume: tokio::sync::Notify::new(),
        revoke_started: tokio::sync::Notify::new(),
    });
    let restore = {
        let pool = storage.pool.clone();
        let hub = Arc::clone(&hub);
        let hook = Arc::clone(&hook);
        tokio::spawn(async move {
            tool_grants::RESTORE_HOOK
                .scope(hook, tool_grants::restore(&pool, &hub, RESOURCE, THREAD))
                .await
        })
    };
    hook.snapshot.notified().await;
    let revocation = {
        let pool = storage.pool.clone();
        let hub = Arc::clone(&hub);
        let hook = Arc::clone(&hook);
        tokio::spawn(async move {
            tool_grants::RESTORE_HOOK
                .scope(
                    hook,
                    tool_grants::revoke_live(&pool, Some(&hub), RESOURCE, THREAD, "edit"),
                )
                .await
        })
    };
    hook.revoke_started.notified().await;
    hook.resume.notify_one();
    restore.await??;
    assert!(revocation.await??);
    assert!(
        tool_grants::list(&storage.pool, RESOURCE, THREAD)
            .await?
            .is_empty()
    );
    assert!(!hub.with_state(|state| {
        state
            .always_allowed()
            .iter()
            .any(|(tool, _)| category(tool) == Some("edit"))
    })?);
    Ok(())
}
