use std::error::Error;

use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::PgPool;

use super::ensure_public_schema;

#[tokio::test]
async fn restart_preserves_conflicting_legacy_observations_and_scopes_late_rows()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::observability_store::install_for_test(&pool).await?;
    sqlx::raw_sql(
        r#"INSERT INTO public.scarlett_ai_spans
               ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt", project_id)
           VALUES ('trace', 'same', 'scoped', 'agent', false, now(), now(),
                   '00000000-0000-4000-8000-000000000001'),
                  ('trace', 'same', 'legacy', 'agent', false, now(), now(), NULL),
                  ('trace', 'other', 'late', 'agent', false, now(), now(), NULL);
           INSERT INTO public.scarlett_observability_events (kind, id, payload, project_id)
           VALUES ('log', 'same', '{"name":"scoped"}', '00000000-0000-4000-8000-000000000001'),
                  ('log', 'same', '{"name":"legacy","traceId":"trace","spanId":"same"}', NULL),
                  ('log', 'other', '{"name":"late"}', NULL)"#,
    )
    .execute(&pool)
    .await?;

    ensure_public_schema(&mut *pool.acquire().await?).await?;
    let project = "00000000-0000-4000-8000-000000000001";
    let expected = [
        ("late".to_owned(), Some(project.to_owned())),
        ("legacy".to_owned(), None),
        ("scoped".to_owned(), Some(project.to_owned())),
    ];
    for query in [
        "SELECT name, project_id::text FROM public.scarlett_ai_spans ORDER BY 1",
        "SELECT payload->>'name', project_id::text FROM public.scarlett_observability_events ORDER BY 1",
    ] {
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(query).fetch_all(&pool).await?;
        assert_eq!(rows, expected);
    }
    Ok(())
}
