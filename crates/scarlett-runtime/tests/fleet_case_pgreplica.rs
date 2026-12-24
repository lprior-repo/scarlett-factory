#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{FleetPolicy, ResourceBudget};
use scarlett_runtime::pg::fleet::{FleetError, ensure_fleet_schema_in, policy, set_policy};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn policy_with_cap(global_cap: u16) -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(global_cap, 99, ResourceBudget::UNLIMITED)
}

async fn independent_pool() -> Result<PgPool, Box<dyn Error>> {
    let url = factory_schema::disposable_test_url()?;
    Ok(PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn independent_pg_pools_preserve_explicit_fleet_policy_across_bootstrap_and_reconcile_races()
-> TestResult {
    let (pool_a, schema) = factory_schema::fresh_factory_pool("fleetreplica").await?;
    let pool_b = match independent_pool().await {
        Ok(pool) => pool,
        Err(error) => {
            factory_schema::drop_factory_schema(pool_a, &schema).await?;
            return Err(error);
        }
    };

    let result: TestResult = async {
        let bootstrap_policy_a = policy_with_cap(8)?;
        let bootstrap_policy_b = policy_with_cap(12)?;
        let (bootstrap_a, bootstrap_b) = tokio::join!(
            ensure_fleet_schema_in(&pool_a, &schema, bootstrap_policy_a),
            ensure_fleet_schema_in(&pool_b, &schema, bootstrap_policy_b),
        );
        assert_ne!(
            bootstrap_a.is_ok(),
            bootstrap_b.is_ok(),
            "concurrent bootstraps with mismatched policies must select exactly one initial policy"
        );
        if bootstrap_a.is_ok() {
            assert!(matches!(&bootstrap_b, Err(FleetError::PolicyMismatch)));
        } else {
            assert!(matches!(&bootstrap_a, Err(FleetError::PolicyMismatch)));
        }
        let bootstrapped = policy(&pool_b, &schema).await?;
        let accepted_policy = if bootstrap_a.is_ok() {
            bootstrap_policy_a
        } else {
            bootstrap_policy_b
        };
        assert_eq!(bootstrapped.policy, accepted_policy);
        assert_eq!(bootstrapped.generation, 0);

        let explicit_policy = policy_with_cap(4)?;
        let reconciled = set_policy(
            &pool_a,
            &schema,
            bootstrapped.generation,
            explicit_policy,
            "operator-explicit",
            "Reduce the fleet cap to the approved operational limit.",
        )
        .await?;
        assert_eq!(reconciled.policy, explicit_policy);
        assert_eq!(reconciled.generation, 1);
        assert_eq!(reconciled.updated_by, "operator-explicit");
        assert_eq!(
            reconciled.reason,
            "Reduce the fleet cap to the approved operational limit."
        );

        let repeated_bootstrap_policy = if bootstrap_a.is_ok() {
            bootstrap_policy_a
        } else {
            bootstrap_policy_b
        };
        assert!(
            matches!(
                ensure_fleet_schema_in(&pool_b, &schema, repeated_bootstrap_policy).await,
                Err(FleetError::PolicyMismatch)
            ),
            "bootstrap must not overwrite an explicitly reconciled policy"
        );
        let loosening_policy = policy_with_cap(400)?;
        let (mismatched_bootstrap, stale_reconcile) = tokio::join!(
            ensure_fleet_schema_in(&pool_b, &schema, loosening_policy),
            set_policy(
                &pool_b,
                &schema,
                bootstrapped.generation,
                loosening_policy,
                "stale-reconciler",
                "Attempt to loosen cap using a stale policy generation.",
            ),
        );
        assert!(
            matches!(mismatched_bootstrap, Err(FleetError::PolicyMismatch)),
            "a replica with a mismatched initial policy must return PolicyMismatch"
        );
        assert!(
            matches!(stale_reconcile, Err(FleetError::StalePolicy)),
            "a stale policy reconciliation must return StalePolicy"
        );

        let stored_a = policy(&pool_a, &schema).await?;
        let stored_b = policy(&pool_b, &schema).await?;
        for stored in [&stored_a, &stored_b] {
            assert_eq!(stored.policy, explicit_policy);
            assert_eq!(stored.generation, 1);
            assert_eq!(stored.updated_by, "operator-explicit");
            assert_eq!(
                stored.reason,
                "Reduce the fleet cap to the approved operational limit."
            );
        }
        Ok(())
    }
    .await;

    pool_b.close().await;
    let cleanup = factory_schema::drop_factory_schema(pool_a, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
