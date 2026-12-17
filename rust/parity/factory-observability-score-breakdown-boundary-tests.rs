use super::*;

#[tokio::test]
async fn exceeding_max_groups_reports_documented_overflow() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    for index in 0..1025 {
        f.event(
            "score",
            &format!("ov-{index}"),
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":1.0,"spanId":format!("span-{index}")}),
        )
        .await?;
    }
    let (status, value) = send(
        &router,
        Body::from(
            json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value["error"], json!(OVERFLOW_MESSAGE));
    Ok(())
}

#[tokio::test]
async fn exceeding_byte_budget_reports_documented_overflow() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let long = "x".repeat(2100);
    for index in 0..1024 {
        f.event(
            "score",
            &format!("by-{index}"),
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":1.0,"spanId":format!("{long}-{index}")}),
        )
        .await?;
    }
    let (status, value) = send(
        &router,
        Body::from(
            json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value["error"], json!(OVERFLOW_MESSAGE));
    Ok(())
}

#[tokio::test]
async fn json_escaping_can_exceed_the_encoded_budget_without_exceeding_raw_bytes() -> TestResult<()>
{
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    f.event(
        "score",
        "expanded",
        "2026-02-10T12:00:00Z",
        json!({"scorerId":"judge","score":1,"reason":"\u{1}".repeat(350_000)}),
    )
    .await?;
    let (status, value) = send(
        &f.router(true),
        Body::from(r#"{"scorerId":"judge","groupBy":["reason"],"aggregation":"sum"}"#),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value, json!({"error":OVERFLOW_MESSAGE}));
    Ok(())
}

#[tokio::test]
async fn literal_dimensions_preserve_private_use_and_noncharacters() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let dimension = "雪\u{f0000}\u{10ffff}\"\\\u{1}\u{10ffff}";
    f.event(
        "score",
        "literal",
        "2026-02-10T12:00:00Z",
        json!({
            "scorerId":"judge", "spanId":dimension, "score":1e-7, "source":"legacy",
        }),
    )
    .await?;
    let result = breakdown(&f.router(true), json!({
        "scorerId":"judge", "groupBy":["spanId","scoreSource","executionSource"], "aggregation":"sum",
    })).await?;
    assert_eq!(
        result,
        json!({"groups":[{
            "dimensions":{"spanId":dimension,"scoreSource":"legacy","executionSource":"legacy"},
            "value":1e-7,
        }]})
    );
    Ok(())
}

#[tokio::test]
async fn underflow_rounds_to_zero_and_overflow_never_aborts_other_groups() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    for (id, number) in [
        ("tiny", "1e-400"),
        ("zero", "0"),
        ("page", "1.25"),
        ("huge", "1e400"),
    ] {
        let payload = format!(r#"{{"scorerId":"judge","score":{number}}}"#);
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload) VALUES ('score',$1,'2026-02-10T12:00:00Z',$2::text::jsonb)")
            .bind(id).bind(payload).execute(&f.pool).await?;
    }
    let result = breakdown(
        &f.router(true),
        json!({
            "scorerId":"judge", "groupBy":["score"], "aggregation":"count",
        }),
    )
    .await?;
    assert_eq!(
        result,
        json!({"groups":[
            {"dimensions":{"score":"0"},"value":2},
            {"dimensions":{"score":"1.25"},"value":1},
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn serialized_response_accepts_exact_byte_cap_and_no_more() -> TestResult<()> {
    const CAP: usize = 2 * 1024 * 1024;
    const PREFIX: &str = r#"{"groups":[{"dimensions":{"reason":""#;
    const SUFFIX: &str = r#""},"value":1}]}"#;
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    for length in [CAP - 1, CAP, CAP + 1] {
        let scorer = length.to_string();
        let label_len = length - PREFIX.len() - SUFFIX.len();
        let label = "x".repeat(label_len);
        f.event(
            "score",
            &scorer,
            "2026-02-10T12:00:00Z",
            json!({
                "scorerId":scorer, "reason":label, "score":1,
            }),
        )
        .await?;
        let request = Request::builder()
            .method(Method::POST)
            .uri(PATH)
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"scorerId":scorer,"groupBy":["reason"],"aggregation":"sum"}).to_string(),
            ))?;
        let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = timeout(LIMIT, to_bytes(response.into_body(), CAP)).await??;
        if length <= CAP {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(bytes.len(), length);
            let parsed: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(parsed["groups"][0]["dimensions"]["reason"], label);
        } else {
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes)?,
                json!({"error":OVERFLOW_MESSAGE})
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn exactly_max_groups_returns_all_groups_without_overflow() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    for index in 0..1024 {
        f.event(
            "score",
            &format!("ex-{index}"),
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":1.0,"spanId":format!("span-{index}")}),
        )
        .await?;
    }
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result["groups"].as_array().map(|groups| groups.len()),
        Some(1024)
    );
    Ok(())
}

#[tokio::test]
async fn combined_selected_width_counts_every_group_and_dimension() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    // No single row or column exceeds the cap: only all four widths do.
    let label = "x".repeat(550_000);
    for (id, score) in [("left", 3), ("right", 5)] {
        f.event(
            "score",
            id,
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","entityName":format!("{label}-{id}"),"reason":label,"score":score}),
        ).await?;
    }
    let router = f.router(true);
    let (status, result) = send(
        &router,
        Body::from(
            r#"{"scorerId":"judge","groupBy":["entityName","reason"],"aggregation":"last"}"#,
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(result, json!({"error":OVERFLOW_MESSAGE}));
    Ok(())
}

#[tokio::test]
async fn large_unselected_text_in_an_older_row_does_not_consume_the_result_budget() -> TestResult<()>
{
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let label = "x".repeat(2 * 1024 * 1024 + 1);
    f.event(
        "score",
        "older",
        "2026-02-10T12:00:00Z",
        json!({"scorerId":"judge","spanId":"s1","reason":label,"score":100}),
    )
    .await?;
    f.event(
        "score",
        "newer",
        "2026-02-10T12:01:00Z",
        json!({"scorerId":"judge","spanId":"s1","reason":"small","score":7}),
    )
    .await?;
    let result = breakdown(
        &f.router(true),
        json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"last"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"groups":[{"dimensions":{"spanId":"s1"},"value":7}]})
    );
    Ok(())
}
