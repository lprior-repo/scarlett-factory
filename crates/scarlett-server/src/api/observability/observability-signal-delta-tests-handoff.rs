use super::*;

async fn patch_feedback(
    router: &Router,
    id: &str,
    host: &str,
    body: &'static str,
) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PATCH)
        .uri(format!("/api/observability/feedback/{id}/review-status"))
        .header(header::HOST, host)
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

#[tokio::test]
async fn feedback_review_route_denials_leave_cursor_unchanged_then_patch_is_visible()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_signal(
        &fx.pool,
        "feedback",
        "fb-local",
        &json!({"feedbackId":"fb-local","reviewStatus":"needs-review","comment":"keep"}),
        "2026-01-01T10:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "feedback",
        "fb-other",
        &json!({"feedbackId":"fb-other","reviewStatus":"needs-review","organizationId":"other"}),
        "2026-01-01T10:00:00Z",
    )
    .await?;
    let before = bootstrap_cursor(&router, "feedback").await?;
    let update = r#"{"reviewStatus":"reviewed"}"#;
    for (id, host, body, expected) in [
        (
            "fb-local",
            "outside.invalid",
            update,
            StatusCode::UNAUTHORIZED,
        ),
        ("fb-other", "localhost", update, StatusCode::NOT_FOUND),
        (
            "fb-local",
            "localhost",
            r#"{"reviewStatus":"bad"}"#,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        response_json(patch_feedback(&router, id, host, body).await?, expected).await?;
    }
    let changes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_signal_changes WHERE kind='feedback'")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(changes, 2, "denied requests must not mutate either row");
    let updated = response_json(
        patch_feedback(&router, "fb%2Dlocal", "localhost", update).await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        updated,
        json!({"feedbackId":"fb-local","reviewStatus":"reviewed","comment":"keep"})
    );
    let (status, detail) = get_json(&router, "/api/observability/feedback/fb-local").await?;
    assert_eq!(status, StatusCode::OK);
    let expected_get = json!({
        "feedbackId": "fb-local",
        "reviewStatus": "reviewed",
        "comment": "keep",
        "timestamp": "2026-01-01T10:00:00.000Z",
    });
    assert_eq!(detail["feedback"], expected_get);
    let delta = get_delta(&router, "feedback", &format!("mode=delta&after={before}")).await?;
    assert_eq!(delta["feedback"], json!([expected_get]));
    assert_eq!(delta["delta"]["hasMore"], false);
    Ok(())
}

#[tokio::test]
async fn sparse_delta_keeps_matching_write_after_filtered_history() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let before = bootstrap_cursor(&router, "logs").await?;
    sqlx::query("INSERT INTO scarlett_observability_events (kind,id,payload,project_id) SELECT 'log','old-'||i,jsonb_build_object('level','info'),'00000000-0000-4000-8000-000000000001' FROM generate_series(1,4096) i")
        .execute(&fx.pool).await?;
    let hit = json!({"level":"warn","message":"match at tail"});
    insert_signal(&fx.pool, "log", "last", &hit, "2026-01-01T10:00:00Z").await?;
    let page = get_delta(
        &router,
        "logs",
        &format!("mode=delta&limit=1&level=warn&after={before}"),
    )
    .await?;
    assert_eq!(page["logs"], json!([hit]));
    assert_eq!(page["delta"]["hasMore"], false);
    Ok(())
}

#[tokio::test]
async fn signal_delta_latest_write_marker_beats_xid_order_when_pending_transaction_holds_older_xid()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Reserve A's XID without taking the row lock. M stays open while B
    // writes first and commits, then A writes the same key and commits last.
    let payload_b = json!({"level":"WARN","rev":"B"});
    let payload_a = json!({"level":"ERROR","rev":"A"});
    let mut tx_a = fx.pool.begin().await?;
    let a_xact: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx_a)
        .await?;
    let baseline = bootstrap_cursor(&router, "logs").await?;
    assert_eq!(baseline, format!("{a_xact}:0"));
    let mut tx_m = fx.pool.begin().await?;
    let m_xact: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx_m)
        .await?;
    insert_signal(
        &fx.pool,
        "log",
        "sig-order",
        &payload_b,
        "2026-01-01T10:00:00Z",
    )
    .await?;
    let (b_xact, _) = signal_cursor(&fx.pool, "log", "sig-order").await?;
    assert!(a_xact.parse::<i64>()? < m_xact.parse::<i64>()?);
    assert!(m_xact.parse::<i64>()? < b_xact.parse::<i64>()?);
    sqlx::query(
        "UPDATE public.scarlett_observability_events SET payload=$1 WHERE kind='log' AND id='sig-order'",
    )
    .bind(&payload_a)
    .execute(&mut *tx_a)
    .await?;
    tx_a.commit().await?;

    // A is the newest committed write. It is below the horizon although the
    // older B marker still sits above it.
    let held = get_delta(&router, "logs", &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(held["logs"], json!([payload_a]));
    assert_eq!(held["delta"]["hasMore"], json!(false));
    let (winner_xact, winner_id) = signal_cursor(&fx.pool, "log", "sig-order").await?;
    let cursor = format!("{winner_xact}:{winner_id}");
    assert_eq!(winner_xact, a_xact);
    assert_eq!(held["deltaCursor"], json!(cursor));

    tx_m.commit().await?;
    let resumed = get_delta(&router, "logs", &format!("mode=delta&after={cursor}")).await?;
    assert_eq!(resumed["logs"], json!([]), "B must not replay A's payload");
    Ok(())
}

#[tokio::test]
async fn signal_delta_opposite_horizon_gate_strict_tuple_boundary_and_xmin_minus_one_delivery()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let payload1 = json!({"score":1,"tag":"h1"});
    let payload2 = json!({"score":2,"tag":"h2"});
    insert_signal(
        &fx.pool,
        "score",
        "sig-horizon",
        &payload1,
        "2026-01-01T10:00:00Z",
    )
    .await?;

    // Opposite horizon direction: the only committed marker sits one XID below
    // the snapshot xmin, so the strict `xact_id < horizon` gate passes it and
    // the after="0:0" tuple gate passes it too.
    let from_zero = get_delta(&router, "scores", "mode=delta&after=0:0").await?;
    let items = from_zero["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items,
        &[payload1],
        "committed marker one XID below the horizon delivers"
    );
    let (x1, c1) = signal_cursor(&fx.pool, "score", "sig-horizon").await?;
    assert_eq!(
        from_zero["deltaCursor"].as_str(),
        Some(format!("{x1}:{c1}").as_str()),
        "cursor pins the delivered marker"
    );

    // Strict tuple boundary: the exact same tuple is excluded on the next call.
    let boundary = get_delta(&router, "scores", &format!("mode=delta&after={x1}:{c1}")).await?;
    assert_eq!(
        boundary["scores"],
        json!([]),
        "equal tuple must not redeliver"
    );
    assert_eq!(boundary["delta"]["hasMore"], json!(false));

    // A newer committed write passes both gates and collapses onto the key.
    update_signal_payload(&fx.pool, "score", "sig-horizon", &payload2).await?;
    let resumed = get_delta(&router, "scores", &format!("mode=delta&after={x1}:{c1}")).await?;
    let items2 = resumed["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items2,
        &[payload2],
        "latest marker above the cursor delivers"
    );
    let (x2, c2) = signal_cursor(&fx.pool, "score", "sig-horizon").await?;
    assert_eq!(
        resumed["deltaCursor"].as_str(),
        Some(format!("{x2}:{c2}").as_str()),
        "cursor pins the newer marker"
    );

    // The strict boundary holds again at the newer tuple.
    let after2 = get_delta(&router, "scores", &format!("mode=delta&after={x2}:{c2}")).await?;
    assert_eq!(after2["scores"], json!([]));
    Ok(())
}

#[tokio::test]
async fn signal_delta_numbered_page_pins_snapshot_cursor_and_delivers_only_later_writes()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let pre_payload = json!({"score":1,"tag":"pre-page"});
    let post_payload = json!({"score":2,"tag":"post-page"});
    insert_signal(
        &fx.pool,
        "score",
        "sig-pre-page",
        &pre_payload,
        "2026-01-01T10:00:00Z",
    )
    .await?;

    // Numbered page list: exact keys include deltaCursor pinned to the same
    // snapshot's horizon as "{xmin}:0".
    let (status, page) = get_json(&router, "/api/observability/scores?page=0&perPage=100").await?;
    assert_eq!(status, StatusCode::OK);
    assert_exact_keys(&page, &["scores", "pagination", "deltaCursor"]);
    let scores = page["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        scores,
        &[pre_payload],
        "numbered page carries the pre-snapshot signal"
    );
    assert_eq!(page["pagination"]["page"], json!(0));
    let page_cursor = page["deltaCursor"]
        .as_str()
        .ok_or("page deltaCursor missing")?;
    let (page_xact, page_cursor_id) = page_cursor
        .split_once(':')
        .ok_or_else(|| format!("page cursor malformed: {page_cursor}"))?;
    assert!(
        page_xact.bytes().all(|b| b.is_ascii_digit()),
        "page cursor xact not digits: {page_xact}"
    );
    assert_eq!(
        page_cursor_id, "0",
        "page cursor pins the horizon with cursor 0"
    );
    let (pre_xact, pre_cursor) = signal_cursor(&fx.pool, "score", "sig-pre-page").await?;
    assert!(
        cursor_xact(page_cursor) > cursor_xact(&format!("{pre_xact}:{pre_cursor}")),
        "page horizon must sit above every committed tuple at snapshot time"
    );

    // Write after the page snapshot: continuing from the numbered page cursor
    // delivers exactly the later write, never the page's own row.
    insert_signal(
        &fx.pool,
        "score",
        "sig-post-page",
        &post_payload,
        "2026-01-01T11:00:00Z",
    )
    .await?;
    let body = get_delta(
        &router,
        "scores",
        &format!("mode=delta&after={page_cursor}"),
    )
    .await?;
    assert_exact_keys(&body, &["scores", "delta", "deltaCursor"]);
    let items = body["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items,
        &[post_payload],
        "only writes after the page snapshot surface"
    );
    assert_eq!(body["delta"]["hasMore"], json!(false));
    let (post_xact, post_cursor) = signal_cursor(&fx.pool, "score", "sig-post-page").await?;
    assert_eq!(
        body["deltaCursor"].as_str(),
        Some(format!("{post_xact}:{post_cursor}").as_str()),
        "delta cursor pins the delivered marker tuple"
    );
    Ok(())
}
