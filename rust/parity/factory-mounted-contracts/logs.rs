use super::*;

#[tokio::test]
async fn review_log_appears_on_the_advertised_transport() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    super::super::observability_store::record_review(
        &fx.pool,
        chrono::Utc::now(),
        &json!({"approved":true}),
    )
    .await?;
    let (status, discovery) = send(&router, Method::GET, "/api/logs/transports", None).await?;
    assert_eq!(status, StatusCode::OK);
    let transport = discovery["transports"][0]
        .as_str()
        .ok_or("missing transport")?;
    let path = format!(
        "/api/logs?transportId={transport}&logLevel=info&filters=entityId:verified-factory"
    );
    let (status, result) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    assert_eq!(result["logs"][0]["msg"], "Verification approved");
    assert_eq!(result["logs"][0]["name"], "scarlett");
    assert_eq!(result["logs"][0]["pid"], std::process::id());
    chrono::DateTime::parse_from_rfc3339(
        result["logs"][0]["time"]
            .as_str()
            .ok_or("missing log time")?,
    )?;
    for (suffix, field) in [
        ("", "transportId"),
        ("?transportId=postgres&logLevel=oops", "logLevel"),
        ("?transportId=postgres&fromDate=no", "fromDate"),
        ("?transportId=postgres&page=-1", "page"),
        (
            "?transportId=postgres&perPage=9223372036854775807",
            "perPage",
        ),
    ] {
        let (status, error) =
            send(&router, Method::GET, &format!("/api/logs{suffix}"), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["issues"][0]["field"], field);
    }
    Ok(())
}

#[tokio::test]
async fn log_run_filters_and_scope_are_applied_before_pagination() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (i, run, owner) in [
        (1, "a:b", "local"),
        (2, "a:b", "local"),
        (3, "a:b", "foreign"),
        (4, "other", "local"),
    ] {
        let time = format!("2025-01-0{i}T00:00:00Z");
        let payload = json!({"userId":owner,"runId":run,"level":"warn","tag":"task:completed","message":format!("event-{i}"),"timestamp":time});
        sqlx::query("INSERT INTO scarlett_observability_events(kind,id,payload,timestamp) VALUES('log',$1,$2,$3::text::timestamptz)").bind(i.to_string()).bind(payload).bind(time).execute(&fx.pool).await?;
    }
    let path = "/api/logs/a%3Ab?transportId=postgres&filters=tag:task%3Acompleted&filters=level:warn&perPage=1";
    for (page, msg, more) in [(1, "event-2", true), (2, "event-1", false)] {
        let (status, result) =
            send(&router, Method::GET, &format!("{path}&page={page}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 2, "{result}");
        assert_eq!(result["logs"][0]["msg"], msg);
        assert_eq!(result["hasMore"], more);
    }
    for suffix in [
        "filters=runId:other",
        "fromDate=2025-01-03",
        "toDate=2024-12-31",
        "logLevel=info",
        "filters=tag:other",
    ] {
        let (status, result) =
            send(&router, Method::GET, &format!("{path}&{suffix}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 0, "{suffix}: {result}");
        assert_eq!(result["logs"], json!([]));
    }
    Ok(())
}
