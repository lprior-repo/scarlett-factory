use super::*;
use sqlx::postgres::PgPoolOptions;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn scope(project: &str) -> Result<Scope, sqlx::Error> {
    Ok(Scope {
        pool: PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?,
        project: McpProject {
            org_id: "org".into(),
            project_id: project.into(),
        },
        principal: None,
    })
}

fn custom(cursor: Option<&str>) -> Subscription<'_> {
    Subscription {
        name: CUSTOM,
        arguments: None,
        cursor,
        max_age_ms: None,
    }
}

fn numbers(page: &Value) -> Vec<i64> {
    page["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|event| event["data"]["n"].as_i64())
        .collect()
}

#[tokio::test]
async fn a_full_ring_reports_the_gap_and_pages_without_loss() -> TestResult {
    let log = Arc::new(EventLog::new());
    let scope = scope("p1")?;
    let start = poll(&log, &scope, &custom(None), None)
        .await
        .map_err(|error| format!("{error:?}"))?;
    let cursor = start["cursor"].as_str().ok_or("cursor")?.to_owned();
    assert_eq!(start, json!({"events":[],"cursor":cursor}));
    for n in 0..1002 {
        log.emit(CUSTOM, &scope.project, json!({"n":n}))
            .map_err(|error| format!("{error:?}"))?;
    }
    let first = poll(&log, &scope, &custom(Some(&cursor)), Some(999))
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(first["truncated"], true);
    assert_eq!(first["hasMore"], true);
    assert_eq!(numbers(&first), (2..1001).collect::<Vec<_>>());
    let next = first["cursor"].as_str().ok_or("cursor")?;
    let last = poll(&log, &scope, &custom(Some(next)), Some(999))
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(numbers(&last), [1001]);
    assert!(last.get("hasMore").is_none() && last.get("truncated").is_none());
    let foreign = poll(
        &Arc::new(EventLog::new()),
        &scope,
        &custom(Some(next)),
        None,
    )
    .await
    .map_err(|error| format!("{error:?}"))?;
    assert_eq!(foreign["truncated"], true);
    Ok(())
}

#[tokio::test]
async fn future_cursor_does_not_replay_retained_events() -> TestResult {
    let log = Arc::new(EventLog::new());
    let scope = scope("p1")?;
    log.emit(CUSTOM, &scope.project, json!({"n":1}))
        .map_err(|error| format!("{error:?}"))?;
    let cursor = log.cursor(99);
    let page = poll(&log, &scope, &custom(Some(&cursor)), None)
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(numbers(&page), Vec::<i64>::new());
    assert_eq!(page["truncated"], true);
    let resumed = page["cursor"].as_str().ok_or("cursor")?;
    log.emit(CUSTOM, &scope.project, json!({"n":2}))
        .map_err(|error| format!("{error:?}"))?;
    let next = poll(&log, &scope, &custom(Some(resumed)), None)
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(numbers(&next), [2]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_stream_replays_wakes_and_then_beats() -> TestResult {
    let log = Arc::new(EventLog::new());
    let scope = scope("p1")?;
    let other = McpProject {
        org_id: "org".into(),
        project_id: "p2".into(),
    };
    let mut frames = Box::pin(
        stream(&log, &scope, &custom(None))
            .await
            .map_err(|error| format!("{error:?}"))?,
    );
    assert!(matches!(
        frames.next().await,
        Some(Frame::Active {
            truncated: false,
            ..
        })
    ));
    log.emit(CUSTOM, &other, json!({"n":1}))
        .map_err(|error| format!("{error:?}"))?;
    let sent = log
        .emit(CUSTOM, &scope.project, json!({"n":2}))
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(frames.next().await, Some(Frame::Event(sent.clone())));
    let quiet = Instant::now();
    assert_eq!(
        frames.next().await.map(Frame::studio),
        Some(json!({"type":"heartbeat","cursor":sent["cursor"]}))
    );
    assert!(quiet.elapsed() >= HEARTBEAT && quiet.elapsed() < HEARTBEAT * 2);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn expired_custom_events_are_skipped_before_replay_and_live_delivery() -> TestResult {
    let log = Arc::new(EventLog::new());
    let scope = scope("project")?;
    let opened = poll(&log, &scope, &custom(None), None)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let cursor = opened["cursor"].as_str().ok_or("missing cursor")?;
    log.emit(CUSTOM, &scope.project, json!({"n":1}))
        .map_err(|e| format!("{e:?}"))?;
    tokio::time::advance(REPLAY_TTL - Duration::from_secs(1)).await;
    let kept = log
        .emit(CUSTOM, &scope.project, json!({"n":2}))
        .map_err(|e| format!("{e:?}"))?;
    tokio::time::advance(Duration::from_secs(1)).await;
    let polled = poll(&log, &scope, &custom(Some(cursor)), None)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(numbers(&polled), [2]);
    assert_eq!(polled["truncated"], true);
    let mut frames = Box::pin(
        stream(&log, &scope, &custom(Some(cursor)))
            .await
            .map_err(|e| format!("{e:?}"))?,
    );
    let live = log
        .emit(CUSTOM, &scope.project, json!({"n":3}))
        .map_err(|e| format!("{e:?}"))?;
    assert!(matches!(
        frames.next().await,
        Some(Frame::Active {
            truncated: true,
            ..
        })
    ));
    assert_eq!(frames.next().await, Some(Frame::Event(kept)));
    assert_eq!(frames.next().await, Some(Frame::Event(live)));
    Ok(())
}

#[tokio::test]
async fn stream_slots_are_bounded_and_returned() -> TestResult {
    let log = Arc::new(EventLog::new());
    let scope = scope("p1")?;
    let mut open = Vec::new();
    for _ in 0..MAX_STREAMS {
        open.push(
            stream(&log, &scope, &custom(None))
                .await
                .map_err(|error| format!("{error:?}"))?,
        );
    }
    assert_eq!(
        stream(&log, &scope, &custom(None)).await.err(),
        Some(EventError::TooManyStreams)
    );
    open.pop();
    assert!(stream(&log, &scope, &custom(None)).await.is_ok());
    Ok(())
}

#[tokio::test]
async fn an_unreachable_database_fails_before_the_stream_opens() -> TestResult {
    let log = Arc::new(EventLog::new());
    let scope = scope("p1")?;
    let arguments = json!({"factory_project_id":"p1"});
    for cursor in [None, Some("0")] {
        let subscription = Subscription {
            name: "scarlett.run",
            arguments: Some(&arguments),
            cursor,
            max_age_ms: None,
        };
        let failed = Some(EventError::Internal("scarlett.run".into()));
        assert_eq!(stream(&log, &scope, &subscription).await.err(), failed);
        assert_eq!(poll(&log, &scope, &subscription, None).await.err(), failed);
    }
    assert_eq!(log.streams.available_permits(), MAX_STREAMS);
    Ok(())
}
