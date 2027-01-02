use super::*;
use futures_util::StreamExt as _;

const EVENTS: &str = "/api/mcp/scarlett/events";

fn testing() -> HostOptions {
    HostOptions {
        test_emit: true,
        ..HostOptions::default()
    }
}

async fn record(pool: &sqlx::PgPool, project: &str, run: &str, at: &str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, run_id)
         VALUES ($1, 'run_start', $2::timestamptz, 'local', $3, $4) RETURNING id",
    )
    .bind(format!("{project}:{run}"))
    .bind(at)
    .bind(project)
    .bind(run)
    .fetch_one(pool)
    .await?)
}

fn occurrence(id: i64, run: &str, timestamp: &str) -> Value {
    json!({
        "eventId":id.to_string(),
        "name":"scarlett.run",
        "timestamp":timestamp,
        "data":{"kind":"run_start","runId":run,"detail":{}},
        "cursor":id.to_string()
    })
}

fn scoped(extra: Value) -> Value {
    let mut body = json!({"arguments":{"factory_project_id":PROJECT}});
    for (key, value) in extra.as_object().into_iter().flatten() {
        body[key] = value.clone();
    }
    body
}

async fn poll(router: &Router, event: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    send(
        router,
        Method::POST,
        &format!("{EVENTS}/{event}/poll"),
        Some(body),
    )
    .await
}

struct Frames {
    body: axum::body::BodyDataStream,
    buffer: String,
}

impl Frames {
    async fn open(router: &Router, request: Request<Body>) -> TestResult<Self> {
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        Ok(Self {
            body: response.into_body().into_data_stream(),
            buffer: String::new(),
        })
    }

    async fn next(&mut self) -> TestResult<String> {
        loop {
            if let Some((frame, rest)) = self.buffer.split_once("\n\n") {
                let frame = frame.to_owned();
                self.buffer = rest.to_owned();
                return Ok(frame);
            }
            let chunk = timeout(Duration::from_secs(15), self.body.next())
                .await?
                .ok_or("the event stream ended")??;
            self.buffer.push_str(std::str::from_utf8(&chunk)?);
        }
    }

    async fn data(&mut self) -> TestResult<Value> {
        let frame = self.next().await?;
        Ok(serde_json::from_str(
            frame.strip_prefix("data: ").ok_or("not a data frame")?,
        )?)
    }
}

fn open_stream(event: &str, body: &Value) -> TestResult<Request<Body>> {
    Ok(Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(format!("{EVENTS}/{event}/stream"))
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?)
}

#[tokio::test]
async fn events_are_described_to_studio_and_to_clients() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(&fx, hosted(router_for(&fx).await?, testing()), PROJECT).await?;
    let (status, listed) = send(&router, Method::GET, EVENTS, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["testEmit"], true);
    let events = listed["events"].as_array().ok_or("no events")?;
    let names = events
        .iter()
        .map(|event| (event["name"].as_str(), event["emittable"].as_bool()))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            (Some("scarlett.stage_enter"), Some(false)),
            (Some("scarlett.stage_exit"), Some(false)),
            (Some("scarlett.run"), Some(false)),
            (Some("scarlett.publish"), Some(false)),
            (Some("scarlett.custom"), Some(true)),
        ]
    );
    assert_eq!(
        events[2],
        json!({
            "name":"scarlett.run",
            "delivery":["poll","push"],
            "description":"An agent run started or ended.",
            "inputSchema":{
                "type":"object",
                "properties":{"factory_project_id":{"type":"string"}},
                "required":["factory_project_id"],
                "additionalProperties":false
            },
            "payloadSchema":{"type":"object"},
            "emittable":false
        })
    );
    let (status, listed) = modern(&router, "events/list", None, json!({}), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["result"]["events"][4],
        json!({
            "name":"scarlett.custom",
            "delivery":["poll","push"],
            "description":"A test event sent from the development server.",
            "payloadSchema":{"type":"object"}
        })
    );
    Ok(())
}

#[tokio::test]
async fn rest_event_descriptors_expose_delivery_and_emittable_for_every_kind() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(&fx, hosted(router_for(&fx).await?, testing()), PROJECT).await?;
    let (status, listed) = send(&router, Method::GET, EVENTS, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let events = listed["events"].as_array().ok_or("no events")?;
    let expected = [
        ("scarlett.stage_enter", json!(["poll", "push"]), false),
        ("scarlett.stage_exit", json!(["poll", "push"]), false),
        ("scarlett.run", json!(["poll", "push"]), false),
        ("scarlett.publish", json!(["poll", "push"]), false),
        ("scarlett.custom", json!(["poll", "push"]), true),
    ];
    assert_eq!(events.len(), expected.len());
    for (event, (name, delivery, emittable)) in events.iter().zip(expected) {
        assert_eq!(event["name"], name);
        assert_eq!(event["delivery"], delivery);
        assert_eq!(event["emittable"], json!(emittable));
    }
    Ok(())
}

#[tokio::test]
async fn recorded_events_page_by_cursor_across_a_restart_within_one_project() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::events::ensure_schema(&fx.pool).await?;
    let first = record(&fx.pool, PROJECT, "r1", "2026-01-01T00:00:00Z").await?;
    record(&fx.pool, OTHER_PROJECT, "hidden", "2026-01-01T00:00:01Z").await?;
    let second = record(&fx.pool, PROJECT, "r2", "2026-01-01T00:00:02.5Z").await?;
    let (base, router_pool) = base_with_pool(&fx).await?;
    let router = in_project(&fx, hosted(base.clone(), testing()), PROJECT).await?;

    let (status, page) = poll(&router, "scarlett.run", scoped(json!({"maxEvents":1}))).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        page,
        json!({
            "events":[occurrence(first, "r1", "2026-01-01T00:00:00.000Z")],
            "cursor":first.to_string(),
            "hasMore":true
        })
    );
    let restarted = in_project(&fx, hosted(base.clone(), testing()), PROJECT).await?;
    let (status, page) = poll(
        &restarted,
        "scarlett.run",
        scoped(json!({"cursor":page["cursor"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        page,
        json!({
            "events":[occurrence(second, "r2", "2026-01-01T00:00:02.500Z")],
            "cursor":second.to_string()
        })
    );
    let (status, polled) = modern(
        &restarted,
        "events/poll",
        None,
        json!({}),
        json!({
            "name":"scarlett.run",
            "arguments":{"factory_project_id":PROJECT},
            "cursor":second.to_string()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{polled}");
    assert_eq!(polled["result"]["events"], json!([]));
    assert_eq!(polled["result"]["cursor"], second.to_string());

    for (event, body, expected, message) in [
        (
            "scarlett.run",
            json!({"arguments":{"factory_project_id":OTHER_PROJECT}}),
            StatusCode::FORBIDDEN,
            "Not allowed to use this event",
        ),
        (
            "scarlett.run",
            json!({}),
            StatusCode::BAD_REQUEST,
            "Invalid event arguments",
        ),
        (
            "scarlett.run",
            json!({"arguments":{"factory_project_id":PROJECT,"extra":1}}),
            StatusCode::BAD_REQUEST,
            "Invalid event arguments",
        ),
        (
            "scarlett.run",
            scoped(json!({"cursor":"not-a-cursor"})),
            StatusCode::BAD_REQUEST,
            "Invalid event arguments",
        ),
        (
            "scarlett.other",
            scoped(json!({})),
            StatusCode::NOT_FOUND,
            "Event not found",
        ),
    ] {
        for action in ["poll", "stream"] {
            let path = format!("{EVENTS}/{event}/{action}");
            let (status, refused) = send(&router, Method::POST, &path, Some(body.clone())).await?;
            assert_eq!(status, expected, "{path} {body}");
            assert_eq!(refused, json!({"error":message}), "{path} {body}");
        }
    }
    let unscoped = hosted(base, testing());
    let unscoped = mcp_authenticated(&fx, unscoped, PROJECT).await?;
    for action in ["poll", "stream"] {
        let path = format!("{EVENTS}/scarlett.run/{action}");
        let (status, _, bytes) =
            raw_project(&unscoped, Method::POST, &path, None, Some(scoped(json!({})))).await?;
        let refused: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(refused["code"], "project_required", "{path}");
    }
    router_pool.close().await;
    for action in ["poll", "stream"] {
        let path = format!("{EVENTS}/scarlett.run/{action}");
        let (status, failed) = send(&router, Method::POST, &path, Some(scoped(json!({})))).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(
            failed,
            json!({"error":"Project data is unavailable"}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn emitted_events_reach_their_project_and_recorded_kinds_refuse_them() -> TestResult {
    let fx = fixture().await?;
    let server = hosted(router_for(&fx).await?, testing());
    let router = in_project(&fx, server.clone(), PROJECT).await?;
    let neighbour = in_project(&fx, server.clone(), OTHER_PROJECT).await?;
    let custom = "scarlett.custom";
    let (_, mine) = poll(&router, custom, json!({})).await?;
    let (_, theirs) = poll(&neighbour, custom, json!({})).await?;
    assert_eq!(mine["events"], json!([]));

    let emit = format!("{EVENTS}/{custom}/emit");
    let (status, sent) = send(
        &router,
        Method::POST,
        &emit,
        Some(json!({"data":{"ticket":9}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let sent = &sent["occurrence"];
    assert_eq!(sent["name"], custom);
    assert_eq!(sent["data"], json!({"ticket":9}));

    let (_, page) = poll(&router, custom, json!({"cursor":mine["cursor"]})).await?;
    assert_eq!(page, json!({"events":[sent],"cursor":sent["cursor"]}));
    let (_, page) = poll(&neighbour, custom, json!({"cursor":theirs["cursor"]})).await?;
    assert_eq!(page["events"], json!([]));

    let (status, refused) = send(
        &router,
        Method::POST,
        &format!("{EVENTS}/scarlett.run/emit"),
        Some(json!({"data":{}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused,
        json!({"error":"This event is fed by a poll source and cannot be emitted"})
    );
    let unscoped = mcp_authenticated(&fx, server, PROJECT).await?;
    let (status, _, bytes) = raw_project(&unscoped, Method::POST, &emit, None, Some(json!({"data":{}}))).await?;
    let refused: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["code"], "project_required");
    Ok(())
}

#[tokio::test]
async fn streams_replay_after_the_cursor_and_then_follow_new_rows() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::events::ensure_schema(&fx.pool).await?;
    let first = record(&fx.pool, PROJECT, "r1", "2026-01-01T00:00:00Z").await?;
    let second = record(&fx.pool, PROJECT, "r2", "2026-01-01T00:00:01Z").await?;
    let router = in_project(&fx, hosted(router_for(&fx).await?, testing()), PROJECT).await?;

    let body = scoped(json!({"cursor":first.to_string()}));
    let mut studio = Frames::open(&router, open_stream("scarlett.run", &body)?).await?;
    assert_eq!(studio.next().await?, ": connected");
    assert_eq!(
        studio.data().await?,
        json!({"type":"active","cursor":first.to_string(),"truncated":false})
    );
    assert_eq!(
        studio.data().await?,
        json!({"type":"event","occurrence":occurrence(second, "r2", "2026-01-01T00:00:01.000Z")})
    );

    let request = modern_request(
        "/api/mcp",
        "events/stream",
        None,
        json!({}),
        json!({"name":"scarlett.run","arguments":{"factory_project_id":PROJECT}}),
    )?;
    let mut client = Frames::open(&router, request).await?;
    let meta = json!({"io.modelcontextprotocol/subscriptionId":7});
    assert_eq!(
        client.data().await?,
        json!({
            "jsonrpc":"2.0",
            "method":"notifications/events/active",
            "params":{"cursor":second.to_string(),"truncated":false,"_meta":meta}
        })
    );

    record(&fx.pool, OTHER_PROJECT, "hidden", "2026-01-01T00:00:02Z").await?;
    let third = record(&fx.pool, PROJECT, "r3", "2026-01-01T00:00:03Z").await?;
    let live = occurrence(third, "r3", "2026-01-01T00:00:03.000Z");
    assert_eq!(
        studio.data().await?,
        json!({"type":"event","occurrence":live})
    );
    let mut params = live;
    params["_meta"] = meta;
    assert_eq!(
        client.data().await?,
        json!({"jsonrpc":"2.0","method":"notifications/events/event","params":params})
    );
    Ok(())
}
