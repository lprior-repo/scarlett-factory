use super::*;

type TestResult = Result<(), Box<dyn Error>>;
const LOGS: &str = "/api/observability/logs";

#[tokio::test]
async fn mounted_log_levels_filter_pages_and_deltas_without_widening_scope() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "logs").await?;
    let warn = json!({"logId":"one","level":"warn","userId":"local"});
    let error = json!({"logId":"two","level":"error","userId":"local"});
    let info = json!({"logId":"info","level":"info","userId":"local"});
    let foreign = json!({"logId":"foreign","level":"warn","userId":"foreign"});
    for (id, row, time) in [
        ("one", &warn, "2026-01-01T00:00:01Z"),
        ("two", &error, "2026-01-01T00:00:02Z"),
        ("info", &info, "2026-01-01T00:00:03Z"),
        ("foreign", &foreign, "2026-01-01T00:00:04Z"),
    ] {
        insert_signal(&fx.pool, "log", id, row, time).await?;
    }
    let filter = "level=warn&level=error&userId=local";
    let page = get_delta(&router, "logs", &format!("{filter}&direction=ASC")).await?;
    assert_eq!(page["logs"], json!([warn, error]));
    assert_eq!(page["pagination"]["total"], 2);
    let first = get_delta(
        &router,
        "logs",
        &format!("mode=delta&after={baseline}&limit=1&{filter}"),
    )
    .await?;
    assert_eq!(first["logs"], json!([warn]));
    assert_eq!(first["delta"]["hasMore"], true);
    let after = first["deltaCursor"]
        .as_str()
        .ok_or("delta cursor missing")?;
    let second = get_delta(
        &router,
        "logs",
        &format!("mode=delta&after={after}&limit=1&{filter}"),
    )
    .await?;
    assert_eq!(second["logs"], json!([error]));
    assert_eq!(second["delta"]["hasMore"], false);
    let plain = get_delta(&router, "logs", "level=warn&level%5B0%5D=error").await?;
    assert_eq!(plain["logs"], json!([warn]));
    let empty = get_delta(&router, "logs", "level%5B%5D=warn").await?;
    assert_eq!(empty["pagination"]["total"], 3);
    Ok(())
}

#[tokio::test]
async fn mounted_log_levels_reject_invalid_union_values_in_both_modes() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for mode in ["page", "delta"] {
        for filter in [
            "level=warn&level=bogus",
            "level=ERROR",
            "level=%5B%22warn%22%2C%22error%22%5D",
            "level%5B0%5D=warn&level%5B1%5D=error",
        ] {
            let (status, body) = get_json(&router, &format!("{LOGS}?mode={mode}&{filter}")).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{mode}: {filter}");
            assert_eq!(
                body,
                json!({"error":"Invalid query parameters","issues":[{"field":"level","message":"Invalid input"}]}),
                "{mode}: {filter}"
            );
        }
    }
    Ok(())
}
