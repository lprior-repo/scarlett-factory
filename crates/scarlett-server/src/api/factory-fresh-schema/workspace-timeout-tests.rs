use std::error::Error;

use super::super::{StartupSchemaOutcome, ensure_public_schema};
use super::Lab;

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn upgrades_workspace_operation_timeout_without_losing_legacy_values()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("workspace_timeout_upgrade").await? else {
        return Ok(());
    };
    let result = async {
        let mut connection = lab.pool.acquire().await?;
        sqlx::query(
            "ALTER TABLE public.scarlett_workspace_versions
             ALTER COLUMN \"operationTimeout\" TYPE integer
             USING \"operationTimeout\"::integer",
        )
        .execute(&mut *connection)
        .await?;
        let legacy_type: String = sqlx::query_scalar(
            "SELECT data_type FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = 'scarlett_workspace_versions'
               AND column_name = 'operationTimeout'",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(legacy_type, "integer");
        sqlx::query(
            "INSERT INTO public.scarlett_workspace_versions
                (id, \"workspaceId\", \"versionNumber\", name, \"operationTimeout\", \"createdAt\")
             VALUES ('legacy-timeout', 'legacy-workspace', 1, 'legacy', 45000, now()),
                    ('legacy-null-timeout', 'legacy-workspace', 2, 'legacy-null', NULL, now())",
        )
        .execute(&mut *connection)
        .await?;

        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let column_type: String = sqlx::query_scalar(
            "SELECT data_type FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = 'scarlett_workspace_versions'
               AND column_name = 'operationTimeout'",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(column_type, "numeric");

        let legacy_rows: Vec<(String, Option<f64>)> = sqlx::query_as(
            "SELECT id, \"operationTimeout\"::double precision
             FROM public.scarlett_workspace_versions
             WHERE id IN ('legacy-timeout', 'legacy-null-timeout') ORDER BY id",
        )
        .fetch_all(&mut *connection)
        .await?;
        assert_eq!(
            legacy_rows,
            vec![
                ("legacy-null-timeout".to_owned(), None),
                ("legacy-timeout".to_owned(), Some(45000.0)),
            ],
        );

        sqlx::query(
            "INSERT INTO public.scarlett_workspace_versions
                (id, \"workspaceId\", \"versionNumber\", name, \"operationTimeout\", \"createdAt\")
             VALUES ('fractional-timeout', 'fractional-workspace', 1, 'fractional', 1.25, now())",
        )
        .execute(&mut *connection)
        .await?;
        let fractional: f64 = sqlx::query_scalar(
            "SELECT \"operationTimeout\"::double precision
             FROM public.scarlett_workspace_versions WHERE id = 'fractional-timeout'",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(fractional, 1.25);

        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let retained_rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workspace_versions
             WHERE id IN ('legacy-timeout', 'legacy-null-timeout', 'fractional-timeout')",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(retained_rows, 3);
        let retained_fractional: f64 = sqlx::query_scalar(
            "SELECT \"operationTimeout\"::double precision
             FROM public.scarlett_workspace_versions WHERE id = 'fractional-timeout'",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(retained_fractional, 1.25);
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}
