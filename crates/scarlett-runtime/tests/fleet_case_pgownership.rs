#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::fleet_turn_lease::work_scoped_owner_id;
use scarlett_runtime::fleet_workspace::{
    WorkspaceError, WorkspaceRoot, WorkspaceScope, WorkspaceScopes,
};
use scarlett_runtime::pg::fleet::{
    ReserveOutcome, ReserveRequest, TerminalOutcome, ensure_fleet_schema_in, release, reserve,
};
use std::error::Error;
use tempfile::TempDir;
use tokio::sync::Barrier;

type TestResult = Result<(), Box<dyn Error>>;

fn policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(8, 99, ResourceBudget::UNLIMITED)
}

fn request<'a>(
    reservation_id: &'a str,
    work_id: &'a str,
    owner_id: &'a str,
    repo_id: &'a str,
) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id,
        repo_id,
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
        reserved_slots: 1,
        lease_ms: 30_000,
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn reservation_retains_project_and_rejects_cross_project_replay() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetproject").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        let mut first = request("reservation", "work", "owner", "repo");
        first.project_id = "project-a";
        assert!(matches!(reserve(&pool, &schema, first).await?, ReserveOutcome::Granted(_)));
        let stored: Option<String> = sqlx::query_scalar(&format!("SELECT project_id FROM \"{schema}\".scarlett_fleet_reservations WHERE reservation_id='reservation'"))
            .fetch_one(&pool).await?;
        assert_eq!(stored.as_deref(), Some("project-a"));
        let mut other = request("reservation", "work", "owner", "repo");
        other.project_id = "project-b";
        assert!(!matches!(reserve(&pool, &schema, other).await?, ReserveOutcome::Granted(_)));
        Ok(())
    }.await;
    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn distinct_projects_share_workspace_fence_without_blocking_unrelated_work_and_release_allows_reuse()
-> TestResult {
    let shared_workspace = TempDir::new()?;
    let unrelated_workspace = TempDir::new()?;
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetownership").await?;
    let workspace_state = (|| -> Result<_, Box<dyn Error>> {
        let checkout = shared_workspace.path().join("checkout");
        std::fs::create_dir(&checkout)?;
        let shared_root = WorkspaceRoot::open(shared_workspace.path())?;
        let shared_root_alias = WorkspaceRoot::open(shared_workspace.path())?;
        if shared_root.path() != shared_root_alias.path() {
            return Err("workspace roots did not resolve to the same canonical path".into());
        }
        let unrelated_root = WorkspaceRoot::open(unrelated_workspace.path())?;
        let unrelated_checkout = unrelated_workspace.path().join("checkout");
        std::fs::create_dir(&unrelated_checkout)?;
        let shared_owner_id = "shared-lane-owner".to_owned();
        let unrelated_owner_id = "unrelated-lane-owner".to_owned();
        let first_project_scopes = WorkspaceScopes::new(vec![WorkspaceScope::new(
            "project-a",
            &shared_owner_id,
            shared_root.clone(),
        )?])?;
        let second_project_scopes = WorkspaceScopes::new(vec![WorkspaceScope::new(
            "project-b",
            &shared_owner_id,
            shared_root_alias,
        )?])?;
        let unrelated_scopes = WorkspaceScopes::new(vec![WorkspaceScope::new(
            "project-c",
            &unrelated_owner_id,
            unrelated_root,
        )?])?;
        Ok((
            first_project_scopes,
            second_project_scopes,
            unrelated_scopes,
            shared_owner_id,
            unrelated_owner_id,
            checkout,
            unrelated_checkout,
        ))
    })();
    let (
        first_project_scopes,
        second_project_scopes,
        unrelated_scopes,
        shared_owner_id,
        unrelated_owner_id,
        checkout,
        unrelated_checkout,
    ) = match workspace_state {
        Ok(state) => state,
        Err(error) => {
            factory_schema::drop_factory_schema(pool, &schema).await?;
            return Err(error);
        }
    };
    let first_owner_id = work_scoped_owner_id(&shared_owner_id, "work-project-a");
    let second_owner_id = work_scoped_owner_id(&shared_owner_id, "work-project-b");
    let unrelated_work_owner_id = work_scoped_owner_id(&unrelated_owner_id, "work-unrelated");
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        let barrier = std::sync::Arc::new(Barrier::new(3));
        let first_barrier = barrier.clone();
        let first_pool = pool.clone();
        let first_schema = schema.clone();
        let first_owner_for_request = first_owner_id.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            reserve(
                &first_pool,
                &first_schema,
                request(
                    "reservation-project-a",
                    "work-project-a",
                    &first_owner_for_request,
                    "project-a",
                ),
            )
            .await
        });
        let second_barrier = barrier.clone();
        let second_pool = pool.clone();
        let second_schema = schema.clone();
        let second_owner_for_request = second_owner_id.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            reserve(
                &second_pool,
                &second_schema,
                request(
                    "reservation-project-b",
                    "work-project-b",
                    &second_owner_for_request,
                    "project-b",
                ),
            )
            .await
        });
        barrier.wait().await;
        let first = first.await??;
        let second = second.await??;
        let first = match first {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => {
                return Err(format!(
                    "first work-scoped reservation should be granted: {outcome:?}"
                )
                .into())
            }
        };
        let second = match second {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => {
                return Err(format!(
                    "second work-scoped reservation should be granted: {outcome:?}"
                )
                .into())
            }
        };
        assert_eq!(first.fence.owner_id, first_owner_id);
        assert_eq!(second.fence.owner_id, second_owner_id);
        assert_ne!(first.fence.owner_id, second.fence.owner_id);
        let first_workspace_fence = first_project_scopes.fence_for_reservation(
            "project-a",
            &shared_owner_id,
            &checkout,
            &first.fence,
        )?;
        assert!(matches!(
            second_project_scopes.fence_for_reservation(
                "project-b",
                &shared_owner_id,
                &checkout,
                &second.fence,
            ),
            Err(WorkspaceError::Busy)
        ), "different projects configured with the same normalized root must exclude concurrent writers");

        let unrelated = match reserve(
            &pool,
            &schema,
            request(
                "reservation-unrelated",
                "work-unrelated",
                &unrelated_work_owner_id,
                "project-c",
            ),
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => {
                return Err(format!("unrelated work should be reservable: {outcome:?}").into())
            }
        };
        let unrelated_fence = unrelated_scopes.fence_for_reservation(
            "project-c",
            &unrelated_owner_id,
            &unrelated_checkout,
            &unrelated.fence,
        )?;
        assert_eq!(
            first_workspace_fence.identity(),
            Some(&scarlett_runtime::fleet_workspace::WriterIdentity::from_reservation(&first.fence))
        );
        assert_eq!(
            unrelated_fence.identity(),
            Some(&scarlett_runtime::fleet_workspace::WriterIdentity::from_reservation(&unrelated.fence))
        );

        let receipt = release(&pool, &schema, &first.fence, TerminalOutcome::Succeeded).await?;
        let receipt = receipt.ok_or("the first reservation's generation+owner fence releases it")?;
        assert_eq!(receipt.fence.reservation_id, first.fence.reservation_id);
        assert_eq!(receipt.fence.generation, first.fence.generation);
        assert_eq!(receipt.fence.owner_id, first_owner_id);
        assert_eq!(receipt.fence.work_id, first.fence.work_id);
        assert_eq!(receipt.fence.repo_id, first.fence.repo_id);
        assert_eq!(receipt.outcome, TerminalOutcome::Succeeded);
        assert_eq!(receipt.provider, "ai-deals");
        assert_eq!(receipt.model, "auto");

        drop(first_workspace_fence);
        let second_workspace_fence = second_project_scopes.fence_for_reservation(
            "project-b",
            &shared_owner_id,
            &checkout,
            &second.fence,
        )?;
        assert_eq!(
            second_workspace_fence.identity(),
            Some(&scarlett_runtime::fleet_workspace::WriterIdentity::from_reservation(&second.fence))
        );
        let second_receipt = release(&pool, &schema, &second.fence, TerminalOutcome::Succeeded).await?;
        let second_receipt = second_receipt.ok_or("the second reservation should release")?;
        assert_eq!(second_receipt.fence, second.fence);
        drop(second_workspace_fence);
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
