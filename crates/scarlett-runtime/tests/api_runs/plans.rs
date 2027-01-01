use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{GET_SQL, LIST_AFTER_ACTIVE_SQL, LIST_AFTER_ALL_SQL, LIST_FIRST_ACTIVE_SQL, LIST_FIRST_ALL_SQL, start};
use serde_json::Value;
use sqlx::{PgConnection, Row};

const SEEDED: i64 = 10_000;

fn scans(node: &Value, found: &mut Vec<(String, String)>) {
    if let (Some(kind), Some(relation)) = (
        node.get("Node Type").and_then(Value::as_str),
        node.get("Relation Name").and_then(Value::as_str),
    ) {
        found.push((relation.to_owned(), kind.to_owned()));
    }
    if let Some(children) = node.get("Plans").and_then(Value::as_array) {
        for child in children {
            scans(child, found);
        }
    }
}

async fn explain(
    connection: &mut PgConnection,
    name: &str,
    types: &str,
    sql: &str,
    arguments: &str,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query(&format!("PREPARE {name}({types}) AS {sql}"))
        .execute(&mut *connection)
        .await?;
    let row = sqlx::query(&format!(
        "EXPLAIN (FORMAT JSON) EXECUTE {name}({arguments})"
    ))
    .fetch_one(&mut *connection)
    .await?;
    let plan: Value = row.try_get(0)?;
    let mut found = Vec::new();
    scans(&plan[0]["Plan"], &mut found);
    Ok(found)
}

fn assert_indexed(found: &[(String, String)], label: &str) {
    assert!(
        found
            .iter()
            .any(|(relation, _)| relation == "scarlett_api_runs"),
        "{label}: no scan of scarlett_api_runs in {found:?}"
    );
    for (relation, kind) in found {
        if relation == "scarlett_api_runs" || relation == "flow.run" || relation == "run" {
            assert!(
                kind.starts_with("Index") || kind == "Bitmap Heap Scan",
                "{label}: {relation} uses {kind}"
            );
        }
    }
}

#[tokio::test]
async fn lookup_and_list_use_indexes_with_ten_thousand_rows() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let seed = start(&pool, &scope, request("seed", "Seed")).await?;
    sqlx::query(
        "INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version, created_at)
         SELECT gen_random_uuid(), shard, project_id, 'seed-' || g, graph_digest, engine_version,
                now() - g * interval '1 second'
         FROM flow.run, generate_series(1, $1 - 1) g WHERE run_id = $2",
    )
    .bind(SEEDED)
    .bind(seed.id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title, created_at)
         SELECT 'acme', project_id, run_id, decode(repeat('00', 32), 'hex'), 'Seeded', created_at FROM flow.run WHERE run_id <> $1",
    )
    .bind(seed.id)
    .execute(&pool)
    .await?;
    sqlx::query("ANALYZE flow.run").execute(&pool).await?;
    sqlx::query("ANALYZE public.scarlett_api_runs")
        .execute(&pool)
        .await?;
    sqlx::query("ANALYZE public.scarlett_api_run_alias")
        .execute(&pool)
        .await?;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, SEEDED);
    let anchor: (chrono::DateTime<chrono::Utc>, uuid::Uuid) = sqlx::query_as(
        "SELECT created_at, run_id FROM public.scarlett_api_runs ORDER BY created_at DESC, run_id DESC OFFSET 500 LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;

    let mut connection = pool.acquire().await?;
    for mode in ["auto", "force_generic_plan", "force_custom_plan"] {
        sqlx::query(&format!("SET plan_cache_mode = {mode}"))
            .execute(&mut *connection)
            .await?;
        let get = explain(
            &mut connection,
            "q_get",
            "text, text, uuid",
            GET_SQL,
            &format!("'acme', 'demo', '{}'", seed.id),
        )
        .await?;
        assert_indexed(&get, &format!("get/{mode}"));
        sqlx::query("DEALLOCATE q_get")
            .execute(&mut *connection)
            .await?;

        let first = explain(
            &mut connection,
            "q_first",
            "text, text, bigint",
            LIST_FIRST_ACTIVE_SQL,
            "'acme', 'demo', 11",
        )
        .await?;
        assert_indexed(&first, &format!("list first/{mode}"));
        sqlx::query("DEALLOCATE q_first")
            .execute(&mut *connection)
            .await?;

        let after = explain(
            &mut connection,
            "q_after",
            "text, text, bigint, timestamptz, uuid",
            LIST_AFTER_ACTIVE_SQL,
            &format!(
                "'acme', 'demo', 11, '{}', '{}'",
                anchor.0.to_rfc3339(),
                anchor.1
            ),
        )
        .await?;
        assert_indexed(&after, &format!("list after/{mode}"));
        sqlx::query("DEALLOCATE q_after")
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}
