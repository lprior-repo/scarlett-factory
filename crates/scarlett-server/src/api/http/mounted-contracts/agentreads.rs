use super::*;
use crate::units::{self, agent_subscribe as runs};
use axum::{Json, routing::post};
use rig_reqwest::reqwest::Client;
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use std::sync::Arc;
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

pub(super) struct Server(JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(router: Router, port: u16) -> TestResult<(String, Server)> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Ok((url, Server(task)))
}

const ANSWER: &str = "recorded answer";

fn provider_reply() -> ([(header::HeaderName, &'static str); 1], &'static str) {
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        "data: {\"choices\":[{\"delta\":{\"content\":\"recorded answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
    )
}

pub(super) async fn automatic_provider(port: u16) -> TestResult<(String, Server)> {
    let (url, server) = serve(
        Router::new().route("/v1/chat/completions", post(|| async { provider_reply() })),
        port,
    )
    .await?;
    Ok((format!("{url}/v1"), server))
}

pub(super) fn controller_router(url: &str, provider: String) -> (Router, Arc<LiveRunRegistry>) {
    let storage = units::agent_controller::test_support::storage_at(url);
    let (router, live, ..) = controller(storage, provider);
    (router, live)
}

type Registry = units::agent_controller::Registry;

fn controller(
    storage: units::ProjectReads,
    provider: String,
) -> (Router, Arc<LiveRunRegistry>, usize, Arc<Registry>) {
    let instance = runs::storage_instance_id(&storage);
    let (_, shutdown) = tokio::sync::watch::channel(false);
    let mut dispatch = units::DispatchRuntime::new(storage.pool.clone(), shutdown);
    let registry = Arc::clone(&dispatch.registry);
    let live = Arc::clone(&dispatch.live_runs);
    dispatch.turns = Arc::new(units::agent_controller::TurnRuntime::for_test_provider(
        storage.pool.clone(),
        Arc::clone(&live),
        provider,
    ));
    let router = units::router(
        storage,
        Arc::default(),
        Arc::clone(&dispatch.wake),
        units::Original::Disabled,
        dispatch,
    );
    (router, live, instance, registry)
}

struct Http {
    url: String,
    client: Client,
    _server: Server,
}

impl Http {
    async fn new(router: Router, port: u16) -> TestResult<Self> {
        let router = router.layer(axum::Extension(crate::connection_metadata::loopback()));
        let (url, server) = serve(router, port).await?;
        Ok(Self {
            url: url.clone(),
            client: Client::builder()
                .default_headers(axum::http::HeaderMap::from_iter([
                    (axum::http::header::ORIGIN, axum::http::HeaderValue::from_str(&url)?),
                    (units::contract::ProjectScope::HEADER, axum::http::HeaderValue::from_static(V1_PROJECT)),
                ]))
                .no_proxy()
                .timeout(Duration::from_secs(7))
                .build()?,
            _server: server,
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> TestResult<Value> {
        let request = self
            .client
            .request(method.clone(), format!("{}{path}", self.url));
        let response = match body {
            Some(body) => request.json(&body),
            None => request,
        }
        .send()
        .await?;
        let status = response.status();
        let body: Value = response.json().await?;
        println!("HTTP {method} {path} {status} {body}");
        assert_eq!(status, expected, "{path}: {body}");
        Ok(body)
    }

    async fn create(&self, id: &str) -> TestResult {
        self.request(
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({
                "sessionId":id,"threadId":id,"resourceId":"local",
            })),
            StatusCode::OK,
        )
        .await?;
        Ok(())
    }

    async fn signal(
        &self,
        id: &str,
        route: &str,
        text: &str,
        status: StatusCode,
    ) -> TestResult<Value> {
        self.request(
            Method::POST,
            &format!("/api/agent-controller/code/sessions/{id}/{route}"),
            Some(json!({"message":text,"requestContext":{"origin":"http"}})),
            status,
        )
        .await
    }
}

fn storage(url: &str) -> units::ProjectReads {
    units::agent_controller::test_support::storage_at(url)
}

async fn connection() -> TestResult<(units::ProjectReads, Option<Fixture>, bool)> {
    if let Ok(url) = std::env::var("SCARLETT_AGENT_READS_TEST_DB") {
        let storage = storage(&url);
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Fixture',now(),now()) ON CONFLICT (id) DO NOTHING")
            .bind(V1_PROJECT)
            .execute(&storage.pool)
            .await?;
        return Ok((storage, None, true));
    }
    let fx = fixture().await?;
    let storage = storage(&fx.url);
    Ok((storage, Some(fx), false))
}

#[tokio::test]
async fn mounted_stored_agent_detail_projects_resolved_public_fields() -> TestResult {
    let (storage, _db, fixed) = connection().await?;
    let pool = storage.pool.clone();
    let http = Http::new(units::test_app(storage), if fixed { 47842 } else { 0 }).await?;
    let minimal = json!({"id":"reads-minimal","name":"Minimal","instructions":"Keep it short.","model":{"provider":"openai","name":"gpt-4o-mini"}});
    http.request(
        Method::POST,
        "/api/stored/agents",
        Some(minimal),
        StatusCode::OK,
    )
    .await?;
    let response = http
        .request(
            Method::GET,
            "/api/agents/reads-minimal",
            None,
            StatusCode::OK,
        )
        .await?;
    assert_eq!(response["name"], "Minimal");
    assert_eq!(response["instructions"], "Keep it short.");
    assert_eq!(response["modelId"], "gpt-4o-mini");
    for field in ["tools", "agents", "workflows", "defaultOptions"] {
        assert_eq!(response[field], json!({}), "{field}");
    }
    for field in [
        "skills",
        "workspaceTools",
        "browserTools",
        "inputProcessors",
        "outputProcessors",
    ] {
        assert_eq!(response[field], json!([]), "{field}");
    }
    assert_eq!(response["hasBrowser"], false);
    assert!(response.get("id").is_none() && response.get("model").is_none());

    sqlx::raw_sql(r#"
        INSERT INTO scarlett_skills (id,status,"activeVersionId","authorId","createdAt","updatedAt",org_id,project_id)
        VALUES ('reads-skill','published','reads-skill-v1','local',now(),now(),'local','00000000-0000-4000-8000-000000000001');
        INSERT INTO scarlett_skill_versions (id,"skillId","versionNumber",name,description,instructions,license,tree,"createdAt",org_id,project_id)
        VALUES ('reads-skill-v1','reads-skill',1,'reads-skill','Stored skill','Skill body','MIT','{"entries":{"SKILL.md":{}}}',now(),'local','00000000-0000-4000-8000-000000000001');
    "#).execute(&pool).await?;
    let configured = json!({
        "id":"reads-configured","name":"Configured","description":"A resolved agent",
        "instructions":"Use the workspace.","metadata":{"team":"tests"},
        "model":{"provider":"openai","name":"gpt-4.1"},
        "modelList":[{"id":"primary","provider":"openai","modelId":"gpt-4.1","enabled":true,"maxRetries":2}],
        "tools":{"view":{"id":"view","description":"Read a workspace file"}},
        "agents":{"code-agent":{"id":"code-agent"}},
        "skills":{"reads-skill":{"strategy":"latest","description":"Agent skill"}},
        "workspace":{"type":"inline","config":{"name":"Read-only","filesystem":{"provider":"local","config":{"readOnly":true}}}},
        "defaultOptions":{"maxSteps":4,"modelSettings":{"temperature":0.2}},
        "requestContextSchema":{"type":"object"}
    });
    http.request(
        Method::POST,
        "/api/stored/agents",
        Some(configured),
        StatusCode::OK,
    )
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_agent_versions SET model=model || '{"apiKey":"must-not-leak"}'
        WHERE "agentId"='reads-configured'"#,
    )
    .execute(&pool)
    .await?;
    let response = http
        .request(
            Method::GET,
            "/api/agents/reads-configured",
            None,
            StatusCode::OK,
        )
        .await?;
    assert_eq!(
        response["tools"]["view"]["description"],
        "Read a workspace file"
    );
    assert!(response["tools"]["view"]["inputSchema"].is_string());
    assert_eq!(response["agents"]["code-agent"]["id"], "code-agent");
    assert_eq!(
        response["skills"],
        json!([{"name":"reads-skill","path":"reads-skill","description":"Agent skill","license":"MIT"}])
    );
    assert_eq!(
        response["workspaceTools"],
        json!([
            "scarlett_workspace_read_file",
            "scarlett_workspace_list_files",
            "scarlett_workspace_file_stat",
            "scarlett_workspace_grep"
        ])
    );
    assert!(
        response["workspaceId"]
            .as_str()
            .is_some_and(|id| id.starts_with("inline-"))
    );
    assert_eq!(
        response["modelList"][0]["model"],
        json!({"provider":"openai","modelId":"gpt-4.1","modelVersion":"v2"})
    );
    assert_eq!(
        response["defaultOptions"],
        json!({"maxSteps":4,"modelSettings":{"temperature":0.2}})
    );
    assert_eq!(response["requestContextSchema"], r#"{"type":"object"}"#);
    assert!(!response.to_string().contains("must-not-leak"));
    let draft = json!({"id":"reads-draft","name":"Draft","instructions":"Draft instructions","autoPublish":false,
        "model":{"provider":"openai","name":"gpt-4o-mini"},
        "tools":{"custom":{"id":"custom","description":"Custom assignment"}}});
    http.request(
        Method::POST,
        "/api/stored/agents",
        Some(draft),
        StatusCode::OK,
    )
    .await?;
    http.request(
        Method::GET,
        "/api/agents/reads-draft",
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    let draft = http
        .request(
            Method::GET,
            "/api/agents/reads-draft?status=draft",
            None,
            StatusCode::OK,
        )
        .await?;
    assert_eq!(draft["tools"]["custom"]["description"], "Custom assignment");
    assert_eq!(draft["modelId"], "gpt-4o-mini");
    assert!(draft.get("model").is_none());
    let missing = http
        .request(
            Method::GET,
            "/api/agents/reads-missing",
            None,
            StatusCode::NOT_FOUND,
        )
        .await?;
    assert_eq!(
        missing,
        json!({"error":"Agent with id reads-missing not found"})
    );
    Ok(())
}

type ProviderCalls = mpsc::Receiver<(Value, oneshot::Sender<()>)>;

async fn controlled_provider(port: u16) -> TestResult<(String, Server, ProviderCalls)> {
    let (sender, receive) = mpsc::channel(8);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let sender = sender.clone();
            async move {
                let (respond, released) = oneshot::channel();
                sender.send((body, respond)).await.unwrap();
                released.await.unwrap();
                provider_reply()
            }
        }),
    );
    let (url, server) = serve(app, port).await?;
    Ok((format!("{url}/v1"), server, receive))
}

async fn provider_call(
    receive: &mut ProviderCalls,
    texts: &[&str],
) -> TestResult<oneshot::Sender<()>> {
    let (body, respond) = timeout(Duration::from_secs(3), receive.recv())
        .await?
        .ok_or("provider shut down")?;
    let users = body["messages"]
        .as_array()
        .ok_or("missing provider messages")?
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(users, texts, "{body}");
    Ok(respond)
}

async fn persisted(
    pool: &sqlx::PgPool,
    live: &LiveRunRegistry,
    thread: &str,
    texts: &[&str],
) -> TestResult {
    timeout(Duration::from_secs(3), live.wait_for_idle(thread)).await?;
    let rows: Vec<(String, String)> = sqlx::query_as(r#"SELECT role,content::jsonb #>> '{parts,0,text}' FROM scarlett_messages WHERE thread_id=$1"#)
        .bind(thread).fetch_all(pool).await?;
    let mut users = rows
        .iter()
        .filter(|(role, _)| role != "assistant")
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>();
    users.sort_unstable();
    let mut expected = texts.to_vec();
    expected.sort_unstable();
    assert_eq!(users, expected);
    assert_eq!(
        rows.iter()
            .filter(|(role, text)| role == "assistant" && text == ANSWER)
            .count(),
        texts.len()
    );
    assert_eq!(rows.len(), texts.len() * 2);
    Ok(())
}

#[tokio::test]
async fn mounted_controller_signals_start_idle_turns_and_survive_the_finishing_window() -> TestResult
{
    let (storage, _db, fixed) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) =
        controlled_provider(if fixed { 47841 } else { 0 }).await?;
    let (router, live, instance, _) = controller(storage, provider);
    let http = Http::new(router, if fixed { 47840 } else { 0 }).await?;
    for (thread, route) in [
        ("reads-idle-steer", "steer"),
        ("reads-idle-follow", "follow-up"),
    ] {
        http.create(thread).await?;
        assert_eq!(
            http.signal(thread, route, "idle input", StatusCode::OK)
                .await?,
            json!({"ok":true})
        );
        provider_call(&mut calls, &["idle input"])
            .await?
            .send(())
            .unwrap();
        persisted(&pool, &live, thread, &["idle input"]).await?;
    }
    for (thread, route) in [
        ("reads-active-steer", "steer"),
        ("reads-active-follow", "follow-up"),
    ] {
        http.create(thread).await?;
        http.signal(thread, "messages", "first input", StatusCode::OK)
            .await?;
        let first = provider_call(&mut calls, &["first input"]).await?;
        assert_eq!(
            http.signal(thread, route, "active input", StatusCode::OK)
                .await?,
            json!({"ok":true})
        );
        assert!(calls.try_recv().is_err());
        first.send(()).unwrap();
        provider_call(&mut calls, &["first input", "active input"])
            .await?
            .send(())
            .unwrap();
        persisted(&pool, &live, thread, &["first input", "active input"]).await?;
    }
    let thread = "reads-finishing";
    http.create(thread).await?;
    let reservation = live
        .reserve(thread)
        .map_err(|run| format!("unexpected blocking run: {run:?}"))?;
    let finishing = runs::begin_thread_run(
        instance,
        "code",
        Some("local"),
        thread,
        "ending-run",
        "synthetic-turn-model",
    )
    .map_err(|error| format!("could not reserve thread inbox: {error:?}"))?;
    assert!(finishing.take_follow_ups().is_empty());
    let signal = http.signal(thread, "follow-up", "racing input", StatusCode::OK);
    tokio::pin!(signal);
    assert!(
        timeout(Duration::from_millis(150), &mut signal)
            .await
            .is_err()
    );
    finishing.finish("complete");
    assert!(
        timeout(Duration::from_millis(150), &mut signal)
            .await
            .is_err()
    );
    drop(reservation);
    assert_eq!(signal.await?, json!({"ok":true}));
    provider_call(&mut calls, &["racing input"])
        .await?
        .send(())
        .unwrap();
    persisted(&pool, &live, thread, &["racing input"]).await?;

    for (thread, org, user) in [
        ("reads-foreign-user", "local", "other"),
        ("reads-foreign-tenant", "other", "local"),
    ] {
        http.create(thread).await?;
        sqlx::query("INSERT INTO source_control_sessions (id,session_id,project_repository_id,org_id,user_id,branch,base_branch,visibility,created_at,updated_at) VALUES (gen_random_uuid(),$1,$1,$2,$3,'x','main','public',now(),now())")
            .bind(thread).bind(org).bind(user).execute(&pool).await?;
        for route in ["steer", "follow-up"] {
            let missing = http
                .signal("reads-absent", route, "must not run", StatusCode::NOT_FOUND)
                .await?;
            assert_eq!(
                http.signal(thread, route, "must not run", StatusCode::NOT_FOUND)
                    .await?,
                missing
            );
        }
        persisted(&pool, &live, thread, &[]).await?;
    }
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn stale_controller_thread_header_does_not_mutate_the_new_binding() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, _) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = "review-stale-session";
    http.create(session).await?;
    let path = format!("/api/agent-controller/code/sessions/{session}");
    let current = http
        .request(
            Method::POST,
            &format!("{path}/threads"),
            Some(json!({})),
            StatusCode::OK,
        )
        .await?;
    let current = current["id"]
        .as_str()
        .ok_or("missing replacement thread ID")?;
    http.signal(
        session,
        "messages",
        "running on current thread",
        StatusCode::OK,
    )
    .await?;
    let complete = provider_call(&mut calls, &["running on current thread"]).await?;
    for (method, leaf, body) in [
        (Method::POST, "abort".to_owned(), None),
        (
            Method::POST,
            "steer".to_owned(),
            Some(json!({"message":"stale steer"})),
        ),
        (
            Method::POST,
            "follow-up".to_owned(),
            Some(json!({"message":"stale follow-up"})),
        ),
        (Method::DELETE, format!("threads/{session}"), None),
    ] {
        let request = http
            .client
            .request(method, format!("{}{path}/{leaf}", http.url))
            .header("x-scarlett-thread", session);
        let response = match body {
            Some(body) => request.json(&body),
            None => request,
        }
        .send()
        .await?;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{leaf}");
    }
    assert!(live.blocking_run_on(current).is_some());
    assert!(
        complete.send(()).is_ok(),
        "the stale abort did not stop the new run"
    );
    persisted(&pool, &live, current, &["running on current thread"]).await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_threads WHERE id=$1)")
            .bind(session)
            .fetch_one(&pool)
            .await?;
    assert!(exists, "stale delete left the viewed thread intact");
    assert!(
        calls.try_recv().is_err(),
        "stale signals were not delivered"
    );
    Ok(())
}

#[tokio::test]
async fn deleting_a_starting_controller_run_waits_and_excludes_new_signals() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, instance, _) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let thread = "review-delete-starting";
    http.create(thread).await?;
    let reservation = live.reserve(thread).map_err(|run| format!("{run:?}"))?;
    let starting =
        runs::begin_controller_signal_run(instance, "local", thread, "starting-delete-run", "test")
            .map_err(|err| format!("{err:?}"))?;
    let path = format!("/api/agent-controller/code/sessions/{thread}/threads/{thread}");
    let delete = http
        .client
        .delete(format!("{}{path}", http.url))
        .header("x-scarlett-thread", thread)
        .send();
    tokio::pin!(delete);
    tokio::select! {
        response = &mut delete => return Err(format!("delete returned before cancellation: {}", response?.status()).into()),
        result = timeout(Duration::from_secs(3), starting.cancelled()) => { result?; }
    }
    http.signal(thread, "steer", "must not be queued", StatusCode::CONFLICT)
        .await?;
    starting.finish("aborted");
    assert!(
        timeout(Duration::from_millis(100), &mut delete)
            .await
            .is_err()
    );
    drop(reservation);
    assert_eq!(delete.await?.status(), StatusCode::OK);
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_threads WHERE id=$1)")
            .bind(thread)
            .fetch_one(&pool)
            .await?;
    assert!(!exists);
    http.signal(
        thread,
        "follow-up",
        "must not revive deleted thread",
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn disconnected_delete_finalizes_the_committed_thread() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, _, _, registry) = controller(storage, provider);
    let http = Http::new(router.clone(), 0).await?;
    let session = "review-disconnected-delete";
    http.create(session).await?;
    let path = format!("/api/agent-controller/code/sessions/{session}");
    let (committed, ready) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    *registry.delete_commit_gate.lock().await = Some((committed, gate));
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::DELETE)
        .uri(format!("{path}/threads/{session}"))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-thread", session)
        .header(units::contract::ProjectScope::HEADER, V1_PROJECT)
        .body(axum::body::Body::empty())?;
    let mut delete = tokio::spawn(router.oneshot(request));
    tokio::select! {
        response = &mut delete => {
            let response = response??;
            return Err(format!("delete returned {} before commit gate: {:?}", response.status(),
                to_bytes(response.into_body(), 4096).await?).into());
        }
        reached = timeout(Duration::from_secs(3), ready) => {
            reached.map_err(|_| "delete did not reach commit gate")??;
        }
    }
    assert_eq!(registry.thread_for(session).await.as_deref(), Some(session));
    delete.abort();
    assert!(delete.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    let transition = timeout(Duration::from_secs(3), registry.transition_guard(session))
        .await
        .map_err(|_| "delete did not release transition after client canceled")?;
    assert_eq!(registry.thread_for(session).await, None);
    drop(transition);
    let response = http
        .client
        .post(format!("{}{path}/messages", http.url))
        .header("x-scarlett-thread", session)
        .json(&json!({"message":"cannot revive"}))
        .send()
        .await?;
    assert!(!response.status().is_success());
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id=$1")
        .bind(session)
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 0);
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn conditional_replacement_cannot_override_a_newer_thread_choice() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let (provider, _provider, _) = controlled_provider(0).await?;
    let (router, _, _, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    for (session, switched) in [
        ("review-replacement-races", true),
        ("review-replacement-switch", false),
    ] {
        http.create(session).await?;
        let path = format!("/api/agent-controller/code/sessions/{session}");
        let target = http
            .request(
                Method::POST,
                &format!("{path}/threads"),
                Some(json!({})),
                StatusCode::OK,
            )
            .await?;
        let newer = http
            .request(
                Method::POST,
                &format!("{path}/threads"),
                Some(json!({})),
                StatusCode::OK,
            )
            .await?;
        http.request(
            Method::POST,
            &format!("{path}/thread"),
            Some(json!({"threadId":session})),
            StatusCode::OK,
        )
        .await?;
        http.request(
            Method::DELETE,
            &format!("{path}/threads/{session}"),
            None,
            StatusCode::OK,
        )
        .await?;
        if switched {
            http.request(
                Method::POST,
                &format!("{path}/thread"),
                Some(json!({"threadId":newer["id"]})),
                StatusCode::OK,
            )
            .await?;
            let response = http
                .client
                .post(format!("{}{path}/threads", http.url))
                .header("x-scarlett-thread", "")
                .json(&json!({}))
                .send()
                .await?;
            assert_eq!(response.status(), StatusCode::CONFLICT);
        }
        let response = http
            .client
            .post(format!("{}{path}/thread", http.url))
            .header("x-scarlett-thread", "")
            .json(&json!({"threadId":target["id"]}))
            .send()
            .await?;
        assert_eq!(
            response.status(),
            if switched {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            }
        );
        let selected = if switched { &newer } else { &target };
        assert_eq!(
            registry.thread_for(session).await.as_deref(),
            selected["id"].as_str()
        );
    }
    let session = "review-replacement-create";
    http.create(session).await?;
    let path = format!("/api/agent-controller/code/sessions/{session}");
    http.request(
        Method::DELETE,
        &format!("{path}/threads/{session}"),
        None,
        StatusCode::OK,
    )
    .await?;
    let response = http
        .client
        .post(format!("{}{path}/threads", http.url))
        .header("x-scarlett-thread", "")
        .json(&json!({}))
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let created: Value = response.json().await?;
    assert_eq!(
        registry.thread_for(session).await.as_deref(),
        created["id"].as_str()
    );
    Ok(())
}

#[tokio::test]
async fn waiting_controller_signal_cannot_cross_a_thread_switch() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, _, instance, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = "reads-switch-wait";
    http.create(session).await?;
    http.create("reads-switch-target").await?;
    let finishing = runs::begin_thread_run(
        instance,
        "code",
        Some("local"),
        session,
        "ending",
        "synthetic-turn-model",
    )
    .map_err(|error| format!("{error:?}"))?;
    assert!(finishing.take_follow_ups().is_empty());
    let mut waiting = Vec::new();
    for (route, header) in [
        ("steer", Some(session)),
        ("follow-up", Some(session)),
        ("follow-up", None),
    ] {
        let mut request = http
            .client
            .post(format!(
                "{}/api/agent-controller/code/sessions/{session}/{route}",
                http.url
            ))
            .json(&json!({"message":"must not cross"}));
        if let Some(header) = header {
            request = request.header("x-scarlett-thread", header);
        }
        let signal = tokio::spawn(request.send());
        timeout(Duration::from_secs(3), registry.signal_waiting.notified()).await?;
        waiting.push((header, signal));
    }
    http.request(
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session}/thread"),
        Some(json!({"threadId":"reads-switch-target"})),
        StatusCode::OK,
    )
    .await?;
    finishing.finish("complete");
    for (header, signal) in waiting {
        assert_eq!(
            signal.await??.status(),
            if header.is_some() {
                StatusCode::CONFLICT
            } else {
                StatusCode::NOT_FOUND
            }
        );
    }
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn losing_idle_signal_queues_when_winner_opens_inbox() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = "reads-idle-race";
    http.create(session).await?;
    let (reserved, reservation) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    *registry.signal_start_gate.lock().await = Some((reserved, gate));
    let first = http.signal(session, "steer", "winner", StatusCode::OK);
    tokio::pin!(first);
    tokio::select! {
        result = &mut first => return Err(format!("winner responded before reserving: {result:?}").into()),
        result = timeout(Duration::from_secs(3), reservation) => result??,
    }
    let second = http.signal(session, "follow-up", "queued", StatusCode::OK);
    tokio::pin!(second);
    wait_for_signal(&registry, &mut second).await?;
    release.send(()).unwrap();
    let (first, second) = timeout(Duration::from_secs(3), async {
        tokio::join!(&mut first, &mut second)
    })
    .await?;
    assert_eq!(first?, json!({"ok":true}));
    assert_eq!(second?, json!({"ok":true}));
    provider_call(&mut calls, &["winner"])
        .await?
        .send(())
        .unwrap();
    provider_call(&mut calls, &["winner", "queued"])
        .await?
        .send(())
        .unwrap();
    persisted(&pool, &live, session, &["winner", "queued"]).await?;
    Ok(())
}

#[tokio::test]
async fn shutdown_interrupts_waiting_controller_signal() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = "reads-shutdown-wait";
    http.create(session).await?;
    let _reservation = live
        .reserve(session)
        .map_err(|error| format!("{error:?}"))?;
    let signal = http.signal(session, "steer", "must not run", StatusCode::OK);
    tokio::pin!(signal);
    wait_for_signal(&registry, &mut signal).await?;
    registry.signal_shutdown();
    assert_eq!(
        timeout(Duration::from_secs(3), signal).await??,
        json!({"ok":false})
    );
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn committed_controller_signal_is_not_rewritten_after_delete_or_edit() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, _) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    for (session, route, delete) in [
        ("reads-delete-accepted", "steer", true),
        ("reads-edit-accepted", "follow-up", false),
        ("reads-ordinary-message", "messages", false),
    ] {
        http.create(session).await?;
        assert_eq!(
            http.signal(session, route, "initial input", StatusCode::OK)
                .await?,
            json!({"ok":true})
        );
        let release = provider_call(&mut calls, &["initial input"]).await?;
        if route == "messages" {
            let users: i64 =
                sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id=$1")
                    .bind(session)
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(users, 0);
        } else {
            let (id, mut content): (String, Value) = sqlx::query_as(
                "SELECT id, content::jsonb FROM scarlett_messages WHERE thread_id=$1 AND role='signal'",
            ).bind(session).fetch_one(&pool).await?;
            if delete {
                http.request(
                    Method::POST,
                    "/api/memory/messages/delete?agentId=code-agent",
                    Some(json!({"messageIds":[id]})),
                    StatusCode::OK,
                )
                .await?;
            } else {
                content["parts"][0]["text"] = json!("edited input");
                content["metadata"]["signal"]["tagName"] = json!("user");
                http.request(Method::POST, "/api/memory/save-messages?agentId=code-agent",
                    Some(json!({"messages":[{"id":id,"threadId":session,"resourceId":"local","role":"signal",
                        "content":content}]})), StatusCode::OK).await?;
            }
        }
        release.send(()).unwrap();
        timeout(Duration::from_secs(3), live.wait_for_idle(session)).await?;
        let rows: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT role,content::jsonb #>> '{parts,0,text}'
            FROM scarlett_messages WHERE thread_id=$1 ORDER BY role"#,
        )
        .bind(session)
        .fetch_all(&pool)
        .await?;
        let mut expected = vec![("assistant".to_owned(), ANSWER.to_owned())];
        if !delete {
            let text = if route == "messages" {
                "initial input"
            } else {
                "edited input"
            };
            expected.push(("signal".to_owned(), text.to_owned()));
        }
        assert_eq!(rows, expected, "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn initial_signal_deadline_rolls_back_under_thread_lock() -> TestResult {
    blocked_initial_signal(false).await
}

#[tokio::test]
async fn shutdown_rolls_back_initial_signal_under_thread_lock() -> TestResult {
    blocked_initial_signal(true).await
}

async fn blocked_initial_signal(shutdown: bool) -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = if shutdown {
        "reads-locked-shutdown"
    } else {
        "reads-locked-deadline"
    };
    http.create(session).await?;
    let mut held = pool.begin().await?;
    lock_thread(&mut held, session).await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *held)
        .await?;
    let signal = http.signal(session, "steer", "must not persist", StatusCode::OK);
    tokio::pin!(signal);
    tokio::select! {
        result = &mut signal => return Err(format!("signal responded before reaching the row lock: {result:?}").into()),
        result = timeout(Duration::from_secs(3), wait_for_pg_block(&pool, blocker)) => result??,
    }
    if shutdown {
        registry.signal_shutdown();
    }
    let response_limit = if shutdown { 3 } else { 6 };
    assert_eq!(
        timeout(Duration::from_secs(response_limit), signal).await??,
        json!({"ok":false})
    );
    held.rollback().await?;
    let mut drained = pool.begin().await?;
    timeout(Duration::from_secs(3), lock_thread(&mut drained, session)).await??;
    drained.rollback().await?;
    persisted(&pool, &live, session, &[]).await?;
    assert!(calls.try_recv().is_err());
    Ok(())
}

async fn lock_thread(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    session: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT id FROM scarlett_threads WHERE id=$1 FOR UPDATE")
        .bind(session)
        .fetch_one(&mut **tx)
        .await?;
    Ok(())
}

#[tokio::test]
async fn controller_signal_revalidates_binding_after_start_preflight() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = "reads-preflight-switch";
    let target = "reads-preflight-target";
    http.create(session).await?;
    http.create(target).await?;
    let (entered, preflight) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    *registry.signal_start_gate.lock().await = Some((entered, gate));
    let signal = http.signal(
        session,
        "follow-up",
        "must not cross",
        StatusCode::NOT_FOUND,
    );
    tokio::pin!(signal);
    tokio::select! {
        result = &mut signal => return Err(format!("signal responded before preflight: {result:?}").into()),
        result = timeout(Duration::from_secs(3), preflight) => result??,
    }
    http.request(
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session}/thread"),
        Some(json!({"threadId":target})),
        StatusCode::OK,
    )
    .await?;
    release.send(()).unwrap();
    assert_eq!(signal.await?, json!({"error":"Session not found"}));
    persisted(&pool, &live, session, &[]).await?;
    persisted(&pool, &live, target, &[]).await?;
    assert!(calls.try_recv().is_err());
    Ok(())
}

async fn wait_for_pg_block(pool: &sqlx::PgPool, blocker: i32) -> Result<(), sqlx::Error> {
    loop {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (
            SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
            AND $1=ANY(pg_blocking_pids(pid)))",
        )
        .bind(blocker)
        .fetch_one(pool)
        .await?;
        if blocked {
            return Ok(());
        }
    }
}

async fn hold_signal_commit(
    pool: &sqlx::PgPool,
    key: i64,
    fail: bool,
) -> TestResult<(sqlx::Transaction<'static, sqlx::Postgres>, i32)> {
    let sql = format!(
        r#"
        CREATE FUNCTION reads_commit_{key}() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock({key}::bigint);
            IF {fail} THEN RAISE EXCEPTION 'test rejects first signal'; END IF;
            RETURN NEW;
        END;
        $$;
        CREATE CONSTRAINT TRIGGER reads_commit_{key} AFTER INSERT ON scarlett_messages
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
        WHEN (NEW.content::jsonb #>> '{{parts,0,text}}' = 'commit first {key}')
        EXECUTE FUNCTION reads_commit_{key}();
    "#
    );
    sqlx::raw_sql(&sql).execute(pool).await?;
    let mut held = pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM pg_advisory_xact_lock($1)")
        .bind(key)
        .fetch_one(&mut *held)
        .await?;
    Ok((held, blocker))
}

#[tokio::test]
async fn dropping_signal_request_during_commit_does_not_drop_turn() -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, _) = controller(storage, provider);
    let http = Http::new(router.clone(), 0).await?;
    let session = "reads-commit-disconnect";
    http.create(session).await?;
    let (held, blocker) = hold_signal_commit(&pool, 122201, false).await?;
    let request = Request::post(format!(
        "/api/agent-controller/code/sessions/{session}/steer"
    ))
    .extension(crate::connection_metadata::loopback())
    .header(units::contract::ProjectScope::HEADER, V1_PROJECT)
    .header("origin", "http://localhost")
    .header(header::HOST, "localhost")
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from(r#"{"message":"commit first 122201"}"#))?;
    let mut response = Box::pin(router.oneshot(request));
    tokio::select! {
        result = &mut response => return Err(format!("signal responded before COMMIT blocked: {result:?}").into()),
        result = timeout(Duration::from_secs(3), wait_for_pg_block(&pool, blocker)) => result??,
    }
    drop(response);
    held.rollback().await?;
    provider_call(&mut calls, &["commit first 122201"])
        .await?
        .send(())
        .unwrap();
    persisted(&pool, &live, session, &["commit first 122201"]).await?;
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn signal_waiting_on_failed_commit_starts_its_own_turn() -> TestResult {
    waiting_on_signal_commit(122202, true).await
}

#[tokio::test]
async fn signal_waiting_on_successful_commit_queues_once() -> TestResult {
    waiting_on_signal_commit(122203, false).await
}

async fn waiting_on_signal_commit(key: i64, fail: bool) -> TestResult {
    let (storage, _db, _) = connection().await?;
    let pool = storage.pool.clone();
    let (provider, _provider, mut calls) = controlled_provider(0).await?;
    let (router, live, _, registry) = controller(storage, provider);
    let http = Http::new(router, 0).await?;
    let session = format!("reads-commit-wait-{key}");
    http.create(&session).await?;
    let (held, blocker) = hold_signal_commit(&pool, key, fail).await?;
    let first_text = format!("commit first {key}");
    let status = if fail {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    };
    let first = http.signal(&session, "steer", &first_text, status);
    tokio::pin!(first);
    tokio::select! {
        result = &mut first => return Err(format!("signal responded before COMMIT blocked: {result:?}").into()),
        result = timeout(Duration::from_secs(3), wait_for_pg_block(&pool, blocker)) => result??,
    }
    let second = http.signal(&session, "follow-up", "commit second", StatusCode::OK);
    tokio::pin!(second);
    wait_for_signal(&registry, &mut second).await?;
    assert!(calls.try_recv().is_err());
    held.rollback().await?;
    let (first, second) = timeout(Duration::from_secs(3), async {
        tokio::join!(first, second)
    })
    .await?;
    assert_eq!(second?, json!({"ok":true}));
    if fail {
        assert_eq!(first?, json!({"error":"error steering controller session"}));
        provider_call(&mut calls, &["commit second"])
            .await?
            .send(())
            .unwrap();
        persisted(&pool, &live, &session, &["commit second"]).await?;
    } else {
        assert_eq!(first?, json!({"ok":true}));
        provider_call(&mut calls, &[&first_text])
            .await?
            .send(())
            .unwrap();
        provider_call(&mut calls, &[&first_text, "commit second"])
            .await?
            .send(())
            .unwrap();
        persisted(&pool, &live, &session, &[&first_text, "commit second"]).await?;
    }
    assert!(calls.try_recv().is_err());
    Ok(())
}

async fn wait_for_signal(
    registry: &Registry,
    signal: &mut std::pin::Pin<&mut impl Future<Output = TestResult<Value>>>,
) -> TestResult {
    tokio::select! {
        result = signal => Err(format!("signal responded before waiting: {result:?}").into()),
        result = timeout(Duration::from_secs(3), registry.signal_waiting.notified()) => Ok(result?),
    }
}
