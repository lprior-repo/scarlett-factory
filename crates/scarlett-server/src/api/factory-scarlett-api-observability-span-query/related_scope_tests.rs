use super::*;
use serde_json::json;
use std::error::Error;

const EVENT_SCHEMA: &str = r#"
    CREATE TABLE public.scarlett_score_events (
        "traceId" text, "organizationId" text, "userId" text, "endedAt" timestamp
    );
    CREATE TABLE public.scarlett_feedback_events (
        "traceId" text, "organizationId" text, "userId" text, "endedAt" timestamp
    );
    INSERT INTO public.scarlett_score_events
        ("traceId", "organizationId", "userId", "endedAt")
    VALUES
        ('qa:trace', 'local', 'local', NOW()),
        ('qa:trace', 'peer', 'local', NOW()),
        ('qa:trace', 'local', 'peer', NOW()),
        ('qa:trace', NULL, 'local', NOW()),
        ('qa:trace', 'local', NULL, NOW());
    INSERT INTO public.scarlett_feedback_events
        ("traceId", "organizationId", "userId", "endedAt")
    VALUES
        ('qa:trace', 'local', 'local', NOW()),
        ('qa:trace', 'peer', 'local', NOW()),
        ('qa:trace', 'local', 'peer', NOW()),
        ('qa:trace', NULL, 'local', NOW()),
        ('qa:trace', 'local', NULL, NOW());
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
async fn related_exists_is_scoped_by_organization_user_and_null_values(
) -> Result<(), Box<dyn Error>> {
    let schema = format!(
        "{FULL_SCHEMA}
         INSERT INTO public.scarlett_ai_spans
            (\"traceId\", \"spanId\", name, \"spanType\", \"isEvent\", \"startedAt\",
             \"endedAt\", \"startedAtZ\", \"endedAtZ\", \"organizationId\", \"userId\")
         VALUES
            ('qa:trace', 'null-org', 'null-org', 'tool_call', false, '2026-01-01 08:00:03',
             '2026-01-01 08:00:04', '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00', NULL, 'local'),
            ('qa:trace', 'null-user', 'null-user', 'tool_call', false, '2026-01-01 08:00:03',
             '2026-01-01 08:00:04', '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00', 'local', NULL);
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
            // SQL NULL is not a tenant match for a non-NULL outer scope.
            let clause = json!({"op":"notExists", "path":field});
            assert_relation_matches(&router, collection, "some", clause.clone(), false).await?;
            assert_relation_matches(&router, collection, "none", clause, true).await?;
        }
        assert_relation_matches(
            &router,
            collection,
            "some",
            json!({"op":"eq", "left":{"path":"organizationId"}, "right":{"literal":"local"}}),
            true,
        )
        .await?;
    }
    Ok(())
}
