use super::*;
use sessions::{ListOrder, ProjectedSession, RunSessionMetadata};
use super::super::sessions;

#[tokio::test]
#[ignore = "requires an opted-in disposable loopback PostgreSQL database"]
async fn postgres_store_allocates_dense_sequences_and_isolates_projects() {
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .expect("SCARLETT_PG_TEST_URL is required for the PostgreSQL session store test");
    let options = url.parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    assert!(matches!(
        options.get_host(),
        "127.0.0.1" | "localhost" | "::1"
    ));
    assert!(!matches!(options.get_port(), 5432 | 54341));
    let schema = format!("fb10_{}", uuid::Uuid::new_v4().simple());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&pool)
        .await
        .unwrap();
    for migration in [
        "/../../migrations/0150-api-sessions.sql",
        "/../../migrations/0461-session-turn-leases.sql",
        "/../../migrations/0484-session-turn-event-outbox.sql",
    ] {
        let path = format!("{}{migration}", env!("CARGO_MANIFEST_DIR"));
        let migration = std::fs::read_to_string(path)
            .unwrap()
            .replace("public.", &format!("{schema}."));
        sqlx::raw_sql(&migration).execute(&pool).await.unwrap();
    }
    let store = sessions::PgSessionStore::new(pool.clone());
    let scope = Scope::new("org", "project");
    let foreign = Scope::new("org", "foreign");
    let run = RUN.parse::<Ulid>().unwrap();
    let session = Ulid::new();
    let mut tasks = Vec::new();
    for index in 0..12 {
        let store = store.clone();
        let scope = scope.clone();
        let session = session.clone();
        let run = run.clone();
        tasks.push(tokio::spawn(async move {
            store
                .append(
                    &scope,
                    &run,
                    &session,
                    "run.session.created",
                    json!({"index":index}),
                    jiff::Timestamp::now(),
                )
                .await
                .unwrap()
        }));
    }
    let mut appended = Vec::new();
    for task in tasks {
        appended.push(task.await.unwrap());
    }
    let mut sequences = appended.iter().map(|event| event.seq).collect::<Vec<_>>();
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=12).collect::<Vec<_>>());
    assert_eq!(store.last_seq(&scope, &session).await.unwrap(), Some(12));
    assert_eq!(store.last_seq(&foreign, &session).await.unwrap(), None);
    assert_eq!(
        store.owner(&scope, &session).await.unwrap(),
        Some(run.clone())
    );
    assert_eq!(store.owner(&foreign, &session).await.unwrap(), None);
    let events = store.list_from(&scope, &session, 1, 20).await.unwrap();
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (1..=12).collect::<Vec<_>>()
    );
    assert!(
        store
            .list_from(&foreign, &session, 1, 20)
            .await
            .unwrap()
            .is_empty()
    );

    let app = router(service(store.clone(), Arc::new(Immediate)), access("project"));
    let id = create(app.clone()).await;
    let (status, _, detail) = json(request(
        app.clone(), Method::GET, &format!("/api/v1/sessions/{id}"), None,
    )).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["id"], id);
    let (status, _, events) = json(request(
        app, Method::GET, &format!("/api/v1/sessions/{id}/events"), None,
    )).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(events["data"][0]["event"], "run.session.created");
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&pool)
        .await
        .unwrap();
}

struct FailOnInterrupt {
    fail_event: &'static str,
    inner: Arc<MemorySessionStore>,
}

#[async_trait::async_trait]
impl SessionStore for FailOnInterrupt {
    async fn claim_lease(
        &self, scope: &Scope, session: &Ulid, turn: &Ulid, owner: &str,
    ) -> Result<LeaseClaim, sessions::StoreError> {
        self.inner.claim_lease(scope, session, turn, owner).await
    }

    async fn release_lease(
        &self, scope: &Scope, session: &Ulid, turn: &Ulid, owner: &str,
        fencing: sessions::LeaseFencing,
    ) -> Result<(), sessions::StoreError> {
        self.inner.release_lease(scope, session, turn, owner, fencing).await
    }

    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: Value,
        ts: jiff::Timestamp,
    ) -> Result<sessions::SessionEvent, sessions::StoreError> {
        if event == self.fail_event {
            return Err(sessions::StoreError::Persistence(
                "injected interrupt failure".to_owned(),
            ));
        }
        self.inner
            .append(scope, run_id, session_id, event, properties, ts)
            .await
    }

    async fn list_from(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        since_seq: u32,
        limit: usize,
    ) -> Result<Vec<sessions::SessionEvent>, sessions::StoreError> {
        self.inner
            .list_from(scope, session_id, since_seq, limit)
            .await
    }

    async fn project(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<ProjectedSession>, StoreError> {
        self.inner.project(scope, session_id).await
    }

    async fn project_run_page(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RunSessionMetadata>, StoreError> {
        self.inner.project_run_page(scope, run_id, order, limit, offset).await
    }

    async fn last_seq(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<u32>, sessions::StoreError> {
        self.inner.last_seq(scope, session_id).await
    }

    async fn owner(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<Ulid>, sessions::StoreError> {
        self.inner.owner(scope, session_id).await
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<sessions::LiveEvent> {
        self.inner.subscribe()
    }
}

#[tokio::test]
async fn removed_session_routes_answer_bare_not_found() {
    let app = router(
        service(MemorySessionStore::new(), Arc::new(Immediate)),
        access("project"),
    );
    let id = create(app.clone()).await;
    for (method, uri) in [
        (Method::PATCH, format!("/api/v1/sessions/{id}")),
        (Method::DELETE, format!("/api/v1/sessions/{id}")),
        (Method::GET, format!("/api/v1/sessions/{id}/turns")),
        (Method::GET, format!("/api/v1/sessions/{id}/turns/{TURN}")),
        (Method::POST, format!("/api/v1/sessions/{id}/turns/{TURN}")),
    ] {
        let response = request(app.clone(), method.clone(), &uri, Some(json!({}))).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert!(body.is_empty(), "{method} {uri} returned a body");
    }
}

#[tokio::test]
async fn session_list_pagination_reports_has_more_only_when_another_row_exists() {
    let app = router(
        service(MemorySessionStore::new(), Arc::new(Immediate)),
        access("project"),
    );
    for title in ["one", "two", "three"] {
        let (status, _, value) = json(request(
            app.clone(),
            Method::POST,
            &format!("/api/v1/runs/{RUN}/sessions"),
            Some(json!({"title": title})),
        ))
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    for (query, expected_len, expected_more) in [
        ("page[limit]=2&page[offset]=0", 2, true),
        ("page[limit]=3&page[offset]=0", 3, false),
        ("page[limit]=2&page[offset]=1", 2, false),
        ("page[limit]=1&page[offset]=1", 1, true),
        ("page[limit]=2&page[offset]=2", 1, false),
        ("page[limit]=2&page[offset]=3", 0, false),
        ("page[limit]=1&page[offset]=5", 0, false),
    ] {
        let (status, _, value) = json(request(
            app.clone(),
            Method::GET,
            &format!("/api/v1/runs/{RUN}/sessions?{query}"),
            None,
        ))
        .await;
        assert_eq!(status, StatusCode::OK, "{query}: {value}");
        assert_eq!(
            value["data"].as_array().unwrap().len(),
            expected_len,
            "{query}: {value}"
        );
        assert_eq!(value["meta"]["has_more"], expected_more, "{query}: {value}");
    }
}

#[tokio::test]
async fn interrupt_store_error_returns_500_and_releases_the_lease() {
    check_interrupt_failure("run.session.turn.interrupt_requested", StatusCode::INTERNAL_SERVER_ERROR).await;
}

#[tokio::test]
async fn interrupted_append_failure_ends_the_accepted_turn_and_releases_the_lease() {
    check_interrupt_failure("run.session.turn.interrupted", StatusCode::ACCEPTED).await;
}

async fn check_interrupt_failure(fail_event: &'static str, expected: StatusCode) {
    let inner = MemorySessionStore::new();
    let store = Arc::new(FailOnInterrupt {
        fail_event,
        inner: inner.clone(),
    });
    let app = router(service(store, Arc::new(Blocking)), access("project"));
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, _, value) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt"),
        None,
    ))
    .await;
    assert_eq!(status, expected, "{value}");
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        to_bytes(response.into_body(), 1024 * 1024),
    ).await.unwrap().unwrap();
    let names = event_names(&bytes);
    assert_eq!(names.last().map(String::as_str), Some("run.session.turn.failed"));
    let events = stored_events(&inner, &id).await;
    let terminal: Vec<_> = events.iter().filter(|event| event.ends_turn()).collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0].event, "run.session.turn.failed");
    assert_eq!(terminal[0].properties["error"], "injected interrupt failure");
    assert_eq!(events.iter().filter(|e| e.event == "run.session.turn.interrupt_requested").count(),
        usize::from(expected == StatusCode::ACCEPTED));
    let second = request(
        app.clone(), Method::POST, &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":OTHER_TURN,"input":"again"})),
    ).await;
    assert_eq!(second.status(), StatusCode::OK);
    drop(second);
}

#[tokio::test]
async fn terminal_event_racing_an_interrupt_is_persisted_exactly_once() {
    for _ in 0..4 {
        let release = Arc::new(tokio::sync::Notify::new());
        let store = MemorySessionStore::new();
        let app = router(
            service(store.clone(), Arc::new(Gated(release.clone()))),
            access("project"),
        );
        let id = create(app.clone()).await;
        let response = request(
            app.clone(),
            Method::POST,
            &format!("/api/v1/sessions/{id}/turns"),
            Some(json!({"turn_id":TURN,"input":"hello"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let uri = format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt");
        let interrupt = tokio::spawn(request(app.clone(), Method::POST, &uri, None));
        release.notify_one();
        let status = interrupt.await.unwrap().status();
        assert!(
            matches!(status, StatusCode::ACCEPTED | StatusCode::CONFLICT),
            "{status}"
        );
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            to_bytes(response.into_body(), 1024 * 1024),
        )
        .await
        .unwrap()
        .unwrap();
        let events = stored_events(&store, &id).await;
        let names = event_names(&bytes);
        assert_eq!(names.last(), events.last().map(|event| &event.event));
        assert_eq!(
            events.iter().filter(|event| event.event == "run.session.turn.interrupt_requested").count(),
            usize::from(status == StatusCode::ACCEPTED)
        );
        let terminals: Vec<_> = events.iter().filter(|event| event.ends_turn()).collect();
        assert_eq!(terminals.len(), 1, "{events:?}");
        assert_eq!(terminals[0].turn_id(), Some(TURN.parse().unwrap()));
        assert_eq!(events.last().map(|event| event.ends_turn()), Some(true));
        let (_, _, detail) = json(request(
            app,
            Method::GET,
            &format!("/api/v1/sessions/{id}"),
            None,
        ))
        .await;
        assert!(detail["active_turn"].is_null());
    }
}

#[tokio::test]
async fn expired_lease_is_recovered_and_a_live_lease_is_left_alone() {
    let store = MemorySessionStore::new();
    let scope = Scope::new("org", "project");
    let run = RUN.parse::<Ulid>().unwrap();
    let session = Ulid::new();
    let turn = TURN.parse::<Ulid>().unwrap();
    for event in [
        ("run.session.created", json!({"title":"Ask Scarlett"})),
        (
            "run.session.turn.started",
            json!({"turn_id":turn,"input":"hello"}),
        ),
    ] {
        store
            .append(
                &scope,
                &run,
                &session,
                event.0,
                event.1,
                jiff::Timestamp::now(),
            )
            .await
            .unwrap();
    }
    assert!(matches!(
        store
            .claim_lease(&scope, &session, &turn, "old-server")
            .await
            .unwrap(),
        LeaseClaim::Granted(_)
    ));
    store.expire_leases_for_test();
    assert_eq!(store.recover_unfinished().await.unwrap(), 1);
    let events = stored_events(&store, &session.to_string()).await;
    let interrupted: Vec<_> = events
        .iter()
        .filter(|event| event.event == "run.session.turn.interrupted")
        .collect();
    assert_eq!(interrupted.len(), 1, "{events:?}");
    assert_eq!(interrupted[0].properties["recovered"], json!(true));
    assert_eq!(interrupted[0].properties["error"], json!("Interrupted."));
    assert_eq!(interrupted[0].turn_id(), Some(turn.clone()));
    assert_eq!(store.recover_unfinished().await.unwrap(), 0);
    assert!(
        matches!(
            store
                .claim_lease(&scope, &session, &turn, "new-server")
                .await
                .unwrap(),
            LeaseClaim::Granted(_)
        ),
        "an expired lease must not block the replacement server"
    );

    let live_session = Ulid::new();
    let live_turn = OTHER_TURN.parse::<Ulid>().unwrap();
    for event in [
        ("run.session.created", json!({"title":"Live"})),
        (
            "run.session.turn.started",
            json!({"turn_id":live_turn,"input":"hello"}),
        ),
    ] {
        store
            .append(
                &scope,
                &run,
                &live_session,
                event.0,
                event.1,
                jiff::Timestamp::now(),
            )
            .await
            .unwrap();
    }
    assert!(matches!(
        store
            .claim_lease(&scope, &live_session, &live_turn, "live-server")
            .await
            .unwrap(),
        LeaseClaim::Granted(_)
    ));
    assert_eq!(
        store.recover_unfinished().await.unwrap(),
        0,
        "a server with a live lease still owns its turn"
    );
    assert!(
        stored_events(&store, &live_session.to_string())
            .await
            .iter()
            .all(|event| !event.ends_turn())
    );
    assert!(
        !matches!(
            store
                .claim_lease(&scope, &live_session, &live_turn, "other-server")
                .await
                .unwrap(),
            LeaseClaim::Granted(_)
        ),
        "a live lease must reject another server"
    );
}

#[tokio::test]
async fn run_from_another_project_is_not_reachable() {
    let store = MemorySessionStore::new();
    let foreign_app = router(service(store.clone(), Arc::new(Immediate)), access("other"));
    let (status, _, created) = json(request_as(
        foreign_app,
        Method::POST,
        &format!("/api/v1/runs/{RUN}/sessions"),
        Some(json!({"title":"Foreign"})),
        Some("other"),
    ))
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let app = router(
        service(store.clone(), Arc::new(Immediate)),
        access("project"),
    );
    for (method, suffix) in [
        (Method::GET, String::new()),
        (Method::POST, "/turns".to_owned()),
        (Method::GET, "/events?since_seq=1".to_owned()),
        (Method::GET, "/attach?since_seq=1".to_owned()),
    ] {
        let body = (method == Method::POST).then(|| json!({"turn_id":TURN,"input":"hello"}));
        let (status, _, value) = json(request_as(
            app.clone(),
            method.clone(),
            &format!("/api/v1/sessions/{id}{suffix}"),
            body,
            Some("project"),
        ))
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {suffix}: {value}");
        assert_eq!(value["errors"][0]["detail"], "Session not found.");
    }
    assert!(
        store
            .list_from(&Scope::new("org", "project"), &id.parse().unwrap(), 1, 100)
            .await
            .unwrap()
            .is_empty(),
        "no event may be written under the foreign project scope"
    );
    assert_eq!(
        store
            .list_from(&Scope::new("org", "other"), &id.parse().unwrap(), 1, 100)
            .await
            .unwrap()
            .len(),
        1
    );
}
