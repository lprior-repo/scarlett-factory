use super::*;
use serde_json::json;
use std::error::Error;

const EVENT_SCHEMA: &str = r#"
    CREATE TABLE public.scarlett_observability_events (
        kind text NOT NULL, id text NOT NULL, payload jsonb NOT NULL,
        timestamp timestamptz NOT NULL DEFAULT now(), project_id uuid NOT NULL,
        PRIMARY KEY (kind, id)
    );
    INSERT INTO public.scarlett_observability_events (kind, id, payload, project_id)
    SELECT kind, id, payload::jsonb, project_id::uuid FROM (VALUES
        ('score', 'local', '{"traceId":"qa:trace","organizationId":"local","userId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('feedback', 'local', '{"traceId":"qa:trace","organizationId":"local","userId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('score', 'other-org', '{"traceId":"qa:trace","organizationId":"peer","userId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('feedback', 'other-org', '{"traceId":"qa:trace","organizationId":"peer","userId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('score', 'other-user', '{"traceId":"qa:trace","organizationId":"local","userId":"peer"}', '00000000-0000-4000-8000-000000000001'),
        ('feedback', 'other-user', '{"traceId":"qa:trace","organizationId":"local","userId":"peer"}', '00000000-0000-4000-8000-000000000001'),
        ('score', 'null-org', '{"traceId":"qa:trace","userId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('feedback', 'null-org', '{"traceId":"qa:trace","userId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('score', 'null-user', '{"traceId":"qa:trace","organizationId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('feedback', 'null-user', '{"traceId":"qa:trace","organizationId":"local"}', '00000000-0000-4000-8000-000000000001'),
        ('score', 'other-project', '{"traceId":"qa:trace","organizationId":"local","userId":"local","name":"foreign"}', '00000000-0000-4000-8000-000000000002'),
        ('feedback', 'other-project', '{"traceId":"qa:trace","organizationId":"local","userId":"local","name":"foreign"}', '00000000-0000-4000-8000-000000000002')
    ) AS events(kind, id, payload, project_id);
"#;

async fn assert_relation_matches(
    router: &Router,
    collection: &str,
    quantifier: &str,
    clause: serde_json::Value,
    expected: bool,
) -> Result<(), Box<dyn Error>> {
    let mut body = base_body();
    body["where"] = json!({(collection): {(quantifier): clause}});
    let (status, result) = post(router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK, "{collection}: {result}");
    let spans = span_ids(&result);
    assert_eq!(
        !spans.is_empty(),
        expected,
        "unexpected related match for {collection}.{quantifier}: {spans:?}"
    );
    Ok(())
}

#[tokio::test]
async fn related_exists_is_scoped_by_organization_user_and_null_values()
-> Result<(), Box<dyn Error>> {
    let schema = format!(
        "{FULL_SCHEMA}
         INSERT INTO public.scarlett_ai_spans
            (\"traceId\", \"spanId\", name, \"spanType\", \"isEvent\", \"startedAt\",
             \"endedAt\", \"startedAtZ\", \"endedAtZ\", \"organizationId\", \"userId\", project_id)
         VALUES
            ('qa:trace', 'null-org', 'null-org', 'tool_call', false, '2026-01-01 08:00:03',
             '2026-01-01 08:00:04', '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00', NULL, 'local',
             '00000000-0000-4000-8000-000000000001'),
            ('qa:trace', 'null-user', 'null-user', 'tool_call', false, '2026-01-01 08:00:03',
             '2026-01-01 08:00:04', '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00', 'local', NULL,
             '00000000-0000-4000-8000-000000000001');
         {EVENT_SCHEMA}"
    );
    let (_db, router) = fixture_router(&schema, true).await?;

    for collection in ["spans", "scores", "feedback"] {
        for (field, foreign_value) in [("organizationId", "peer"), ("userId", "peer")] {
            let clause = json!({
                "op":"eq",
                "left":{"path":field},
                "right":{"literal":foreign_value}
            });
            assert_relation_matches(&router, collection, "some", clause.clone(), false).await?;
            assert_relation_matches(&router, collection, "none", clause, true).await?;
        }
        for field in ["organizationId", "userId"] {
            let clause = json!({"op":"notExists", "path":field});
            assert_relation_matches(&router, collection, "some", clause.clone(), true).await?;
            assert_relation_matches(&router, collection, "none", clause, false).await?;
        }
        assert_relation_matches(
            &router,
            collection,
            "some",
            json!({"op":"eq", "left":{"path":"organizationId"}, "right":{"literal":"local"}}),
            true,
        )
        .await?;
        assert_relation_matches(
            &router,
            collection,
            "some",
            json!({"op":"eq", "left":{"path":"name"}, "right":{"literal":"foreign"}}),
            false,
        )
        .await?;
    }
    Ok(())
}
