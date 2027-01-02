use super::*;

async fn analytics(signal: &str, operation: &str, body: Value, expected: [Value; 2]) -> TestResult {
    let lab = Lab::seeded().await?;
    let path = format!("/api/observability/{signal}/{operation}");
    for (project, expected) in [PROJECT_A, PROJECT_B].into_iter().zip(expected) {
        let actual = lab.post(project, &path, body.clone()).await?;
        assert_eq!(decimals(actual), decimals(expected), "{path} {project}");
    }
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_sums_one_project() -> TestResult {
    analytics(
        "metrics",
        "aggregate",
        json!({"name":["latency"],"aggregation":"sum"}),
        [
            json!({"value":70,"estimatedCost":6,"costUnit":"USD"}),
            json!({"value":7000,"estimatedCost":600,"costUnit":"USD"}),
        ],
    )
    .await
}

#[tokio::test]
async fn metric_breakdown_groups_one_project() -> TestResult {
    analytics(
        "metrics",
        "breakdown",
        json!({"name":["latency"],"groupBy":["environment"],"aggregation":"sum"}),
        [
            json!({"groups":[
                {"dimensions":{"environment":"staging"},"value":40,"estimatedCost":3,"costUnit":"USD"},
                {"dimensions":{"environment":"prod"},"value":30,"estimatedCost":3,"costUnit":"USD"}
            ]}),
            json!({"groups":[
                {"dimensions":{"environment":"foreign"},"value":7000,"estimatedCost":600,"costUnit":"USD"}
            ]}),
        ],
    )
    .await
}

#[tokio::test]
async fn metric_timeseries_buckets_one_project() -> TestResult {
    analytics(
        "metrics",
        "timeseries",
        json!({"name":["latency"],"interval":"1h","aggregation":"sum"}),
        [
            json!({"series":[{"name":"latency","costUnit":"USD","points":[
                {"timestamp":HOUR_0,"value":30,"estimatedCost":3},
                {"timestamp":HOUR_1,"value":40,"estimatedCost":3}
            ]}]}),
            json!({"series":[{"name":"latency","costUnit":"USD","points":[
                {"timestamp":HOUR_0,"value":3000,"estimatedCost":300},
                {"timestamp":HOUR_1,"value":4000,"estimatedCost":300}
            ]}]}),
        ],
    )
    .await
}

#[tokio::test]
async fn metric_percentiles_interpolate_one_project() -> TestResult {
    analytics(
        "metrics",
        "percentiles",
        json!({"name":"latency","percentiles":[0.5],"interval":"1h"}),
        [percentile(15, 40), percentile(1500, 4000)],
    )
    .await
}

#[tokio::test]
async fn score_aggregate_sums_one_project() -> TestResult {
    analytics(
        "scores",
        "aggregate",
        json!({"scorerId":"acc","aggregation":"sum"}),
        [json!({"value":9}), json!({"value":900})],
    )
    .await
}

#[tokio::test]
async fn score_breakdown_groups_one_project() -> TestResult {
    analytics(
        "scores",
        "breakdown",
        json!({"scorerId":"acc","groupBy":["environment"],"aggregation":"sum"}),
        [
            groups(&[("staging", 6), ("prod", 3)]),
            groups(&[("foreign", 900)]),
        ],
    )
    .await
}

#[tokio::test]
async fn score_timeseries_buckets_one_project() -> TestResult {
    analytics(
        "scores",
        "timeseries",
        json!({"scorerId":"acc","interval":"1h","aggregation":"sum"}),
        [series("acc", 3, 6), series("acc", 300, 600)],
    )
    .await
}

#[tokio::test]
async fn score_percentiles_interpolate_one_project() -> TestResult {
    analytics(
        "scores",
        "percentiles",
        json!({"scorerId":"acc","percentiles":[1],"interval":"1h"}),
        [
            json!({"series":[{"percentile":1,"points":[{"timestamp":HOUR_0,"value":2},{"timestamp":HOUR_1,"value":6}]}]}),
            json!({"series":[{"percentile":1,"points":[{"timestamp":HOUR_0,"value":200},{"timestamp":HOUR_1,"value":600}]}]}),
        ],
    )
    .await
}

#[tokio::test]
async fn feedback_aggregate_sums_numbers_of_one_project() -> TestResult {
    analytics(
        "feedback",
        "aggregate",
        json!({"feedbackType":"rating","aggregation":"sum"}),
        [json!({"value":9}), json!({"value":900})],
    )
    .await
}

#[tokio::test]
async fn feedback_breakdown_groups_one_project() -> TestResult {
    analytics(
        "feedback",
        "breakdown",
        json!({"feedbackType":"rating","groupBy":["environment"],"aggregation":"sum"}),
        [
            groups(&[("staging", 5), ("prod", 4)]),
            groups(&[("foreign", 900)]),
        ],
    )
    .await
}

#[tokio::test]
async fn feedback_timeseries_buckets_one_project() -> TestResult {
    analytics(
        "feedback",
        "timeseries",
        json!({"feedbackType":"rating","interval":"1h","aggregation":"sum"}),
        [series("rating", 4, 5), series("rating", 400, 500)],
    )
    .await
}

#[tokio::test]
async fn feedback_percentiles_interpolate_one_project() -> TestResult {
    analytics(
        "feedback",
        "percentiles",
        json!({"feedbackType":"rating","percentiles":[0.5],"interval":"1h"}),
        [percentile(2, 5), percentile(200, 500)],
    )
    .await
}

#[tokio::test]
async fn timestamp_labels_stay_utc_in_another_process_time_zone() -> TestResult {
    const CHILD: &str = "SCARLETT_OBSERVABILITY_ZONE_TEST_CHILD";
    const NAME: &str = "timestamp_labels_stay_utc_in_another_process_time_zone";
    const LABEL: &str = "Thu Jan 01 2026 01:10:00 GMT+0000 (Coordinated Universal Time)";
    if std::env::var(CHILD).as_deref() != Ok("run") {
        let (_, module) = module_path!()
            .split_once("::")
            .ok_or("missing module path")?;
        let output = tokio::time::timeout(
            Duration::from_secs(120),
            tokio::process::Command::new(std::env::current_exe()?)
                .args(["--exact", &format!("{module}::{NAME}"), "--nocapture"])
                .env("TZ", "America/New_York")
                .env(CHILD, "run")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }
    assert_eq!(std::env::var("TZ").as_deref(), Ok("America/New_York"));
    let lab = Lab::seeded().await?;
    for (signal, subject, top) in [
        ("metrics", json!({"name":["latency"]}), 40.0),
        ("scores", json!({"scorerId":"acc"}), 6.0),
        ("feedback", json!({"feedbackType":"rating"}), 5.0),
    ] {
        let mut body = subject;
        body["groupBy"] = json!(["timestamp"]);
        body["aggregation"] = json!("sum");
        let breakdown = lab
            .post(
                PROJECT_A,
                &format!("/api/observability/{signal}/breakdown"),
                body.clone(),
            )
            .await?;
        assert_eq!(
            breakdown["groups"][0]["dimensions"]["timestamp"], LABEL,
            "{signal}: {breakdown}"
        );
        assert_eq!(
            breakdown["groups"][0]["value"].as_f64(),
            Some(top),
            "{signal}"
        );
        body["interval"] = json!("1h");
        let timeseries = lab
            .post(
                PROJECT_A,
                &format!("/api/observability/{signal}/timeseries"),
                body,
            )
            .await?;
        let names = field_values(&timeseries, "series", "name")?;
        assert!(
            names.iter().any(|name| name == LABEL),
            "{signal}: {names:?}"
        );
    }
    Ok(())
}

fn percentile(first: i64, second: i64) -> Value {
    json!({"series":[{"percentile":0.5,"points":[
        {"timestamp":HOUR_0,"value":first},
        {"timestamp":HOUR_1,"value":second}
    ]}]})
}

fn series(name: &str, first: i64, second: i64) -> Value {
    json!({"series":[{"name":name,"points":[
        {"timestamp":HOUR_0,"value":first},
        {"timestamp":HOUR_1,"value":second}
    ]}]})
}

fn groups(rows: &[(&str, i64)]) -> Value {
    let groups: Vec<Value> = rows
        .iter()
        .map(|(environment, value)| json!({"dimensions":{"environment":environment},"value":value}))
        .collect();
    json!({"groups":groups})
}
