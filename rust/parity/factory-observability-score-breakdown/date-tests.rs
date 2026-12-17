use super::*;

#[tokio::test]
async fn timestamp_group_by_preserves_each_database_group_and_renders_the_pinned_label()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "sub-a", "2026-02-10T00:00:00.123456Z", score(3.0))
        .await?;
    f.event("score", "sub-b", "2026-02-10T00:00:00.123999Z", score(4.0))
        .await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    let groups = result["groups"].as_array();
    assert_eq!(groups.map(|groups| groups.len()), Some(2));
    assert_eq!(group(&result, 0)["value"], json!(4));
    assert_eq!(group(&result, 1)["value"], json!(3));
    let time = "2026-02-10T00:00:00.123Z";
    let expected = std::process::Command::new("node")
        .args(["-e", &format!("console.log(new Date('{time}').toString())")])
        .output()
        .map_err(|err| format!("node oracle: {err}"))?;
    assert!(expected.status.success(), "node oracle failed");
    let expected_str =
        String::from_utf8(expected.stdout).map_err(|err| format!("node oracle utf8: {err}"))?;
    for index in 0..2 {
        assert_eq!(
            group(&result, index)["dimensions"]["timestamp"],
            json!(expected_str.trim())
        );
    }
    Ok(())
}

#[tokio::test]
async fn infinity_timestamps_render_pinned_labels_ordered_by_value() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "inf-high", "infinity", score(5.0)).await?;
    f.event("score", "inf-low", "-infinity", score(2.0)).await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        group(&result, 0)["dimensions"]["timestamp"],
        json!("Infinity")
    );
    assert_eq!(group(&result, 0)["value"], json!(5));
    assert_eq!(
        group(&result, 1)["dimensions"]["timestamp"],
        json!("-Infinity")
    );
    assert_eq!(group(&result, 1)["value"], json!(2));
    Ok(())
}

#[tokio::test]
async fn non_iso_date_style_reports_explicit_unavailable() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET DateStyle = 'Postgres, MDY'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&f.db.url())
        .await?;
    let router = f.router_with_pool(true, pool);
    f.event("score", "gate-1", "2026-02-10T12:00:00Z", score(3.0))
        .await?;
    let (status, value) = send(
        &router,
        Body::from(
            json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        value["error"],
        json!("Score breakdown timestamp rendering requires ISO DateStyle")
    );
    Ok(())
}

#[tokio::test]
async fn postgres_max_timestamp_reports_domain_unavailable() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "extreme", "294276-01-10T00:00:00Z", score(1.0))
        .await?;
    let (status, value) = send(
        &router,
        Body::from(
            json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        value["error"],
        json!("Score breakdown date is outside the supported range")
    );
    Ok(())
}

#[test]
fn date_parser_replicates_pinned_postgres_date_semantics() -> TestResult<()> {
    use crate::units::observability_score_breakdown::date::{
        TimestampGroup, parse_timestamp_text, render_group,
    };
    use mastra_om::observe::observer_datetime::parse_zone;

    assert_eq!(parse_timestamp_text("infinity"), TimestampGroup::Infinity);
    assert_eq!(
        parse_timestamp_text("-infinity"),
        TimestampGroup::NegativeInfinity
    );
    assert_eq!(
        parse_timestamp_text("not a timestamp"),
        TimestampGroup::Null
    );

    let feb_roll = chrono::NaiveDate::from_ymd_opt(2026, 3, 2)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    assert_eq!(
        parse_timestamp_text("2026-02-30 00:00:00+00"),
        TimestampGroup::Instant(feb_roll)
    );

    let year_99 = chrono::NaiveDate::from_ymd_opt(99, 3, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    assert_eq!(
        parse_timestamp_text("0099-02-29 00:00:00+00"),
        TimestampGroup::Instant(year_99)
    );

    let bc_year = chrono::NaiveDate::from_ymd_opt(-3, 2, 10)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    assert_eq!(
        parse_timestamp_text("0004-02-10 12:00:00+00 BC"),
        TimestampGroup::Instant(bc_year)
    );

    assert_eq!(
        parse_timestamp_text("2026-02-10 00:00:00.290000+00"),
        TimestampGroup::Instant(1_770_681_600_290)
    );

    let utc = parse_zone("UTC").unwrap();
    assert_eq!(
        render_group(&TimestampGroup::Instant(1_769_904_450_000), utc).unwrap(),
        Some("Sun Feb 01 2026 00:07:30 GMT+0000 (Coordinated Universal Time)".to_owned())
    );
    Ok(())
}
