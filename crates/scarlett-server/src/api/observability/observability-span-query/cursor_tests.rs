use super::{base_body, fixture_router, post};
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use std::error::Error;

#[tokio::test]
async fn span_cursor_advances_using_each_page_last_sort_value() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(super::FULL_SCHEMA, true).await?;
    let mut after = None;
    let mut span_ids = Vec::new();

    for page_number in 0..4 {
        let mut body = base_body();
        body["page"] = serde_json::json!({"limit": 1});
        if let Some(cursor) = after.take() {
            body["page"]["after"] = serde_json::Value::String(cursor);
        }

        let (status, response) = post(&router, body, "localhost:4111").await?;
        assert_eq!(status, StatusCode::OK);
        let spans = response["spans"].as_array().expect("spans array");
        assert_eq!(spans.len(), 1);
        span_ids.push(spans[0]["spanId"].as_str().expect("span id").to_owned());

        match response["page"]["next"].as_str() {
            Some(cursor) if page_number < 3 => after = Some(cursor.to_owned()),
            None if page_number == 3 => {}
            other => panic!("unexpected continuation on page {page_number}: {other:?}"),
        }
    }

    assert_eq!(
        span_ids,
        ["greek-span", "child-two", "child-one", "root-span"]
    );
    Ok(())
}

#[tokio::test]
async fn span_cursor_preserves_submillisecond_sort_positions() -> Result<(), Box<dyn Error>> {
    let (db, router) = fixture_router(super::FULL_SCHEMA, true).await?;
    db.apply(
        r#"
        INSERT INTO public.scarlett_ai_spans
            ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "endedAt",
             "startedAtZ", "endedAtZ", "organizationId", "userId", project_id)
        VALUES
            ('cursor-precision', 'early', 'early', 'cursor_precision', false,
             '2026-01-01 08:00:01.000100', '2026-01-01 08:00:02.000100',
             '2026-01-01 08:00:01.000100+00', '2026-01-01 08:00:02.000100+00', 'local', 'local',
             '00000000-0000-4000-8000-000000000001'),
            ('cursor-precision', 'late', 'late', 'cursor_precision', false,
             '2026-01-01 08:00:01.000200', '2026-01-01 08:00:02.000200',
             '2026-01-01 08:00:01.000200+00', '2026-01-01 08:00:02.000200+00', 'local', 'local',
             '00000000-0000-4000-8000-000000000001');
        "#,
    )
    .await?;

    let mut after = None;
    let mut span_ids = Vec::new();
    for page_number in 0..2 {
        let mut body = base_body();
        body["where"] = serde_json::json!({
            "op": "eq",
            "left": {"path": "spanType"},
            "right": {"literal": "cursor_precision"}
        });
        body["page"] = serde_json::json!({"limit": 1});
        if let Some(cursor) = after.take() {
            body["page"]["after"] = serde_json::Value::String(cursor);
        }

        let (status, response) = post(&router, body, "localhost:4111").await?;
        assert_eq!(status, StatusCode::OK);
        span_ids.push(
            response["spans"][0]["spanId"]
                .as_str()
                .expect("span id")
                .to_owned(),
        );
        match response["page"]["next"].as_str() {
            Some(cursor) if page_number == 0 => after = Some(cursor.to_owned()),
            None if page_number == 1 => {}
            other => panic!("unexpected continuation on page {page_number}: {other:?}"),
        }
    }
    assert_eq!(span_ids, ["late", "early"]);
    Ok(())
}

#[tokio::test]
async fn span_cursor_organization_must_match_trusted_scope() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(super::FULL_SCHEMA, true).await?;
    let mut first_page = base_body();
    first_page["page"] = serde_json::json!({"limit": 1});
    let (status, response) = post(&router, first_page, "localhost:4111").await?;
    assert_eq!(status, StatusCode::OK);
    let cursor = response["page"]["next"].as_str().expect("next cursor");

    let encoded = URL_SAFE_NO_PAD.decode(cursor)?;
    let mut envelope: serde_json::Value = serde_json::from_slice(&encoded)?;
    envelope["values"]["organizationId"] = serde_json::json!("peer");
    let forged_scope_cursor = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&envelope)?);

    let mut next_page = base_body();
    next_page["page"] = serde_json::json!({"limit": 1, "after": forged_scope_cursor});
    let (status, response) = post(&router, next_page, "localhost:4111").await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        response["code"],
        serde_json::json!("TRACE_QUERY_CURSOR_CONFLICT")
    );
    Ok(())
}
