use super::*;
use axum::{
    Json,
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::process::Stdio;
use std::{collections::HashMap, io::Write as _};
use tokio::io::AsyncWriteExt;

async fn receive(
    State(root): State<PathBuf>,
    request: Request<Body>,
) -> Result<Response, StatusCode> {
    if !request
        .headers()
        .get("authorization")
        .is_some_and(|v| v.as_bytes().starts_with(b"Basic "))
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let advertise = request.method() == Method::GET;
    if advertise && request.uri().query() != Some("service=git-receive-pack") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let body = to_bytes(request.into_body(), 1024 * 1024)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let mut command = tokio::process::Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["receive-pack", "--stateless-rpc"]);
    if advertise {
        command.arg("--advertise-refs");
    }
    let mut child = command
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    stdin
        .write_all(&body)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    drop(stdin);
    let output = child
        .wait_with_output()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !output.status.success() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let (content_type, body) = if advertise {
        let mut bytes = b"001f# service=git-receive-pack\n0000".to_vec();
        bytes.extend(output.stdout);
        ("application/x-git-receive-pack-advertisement", bytes)
    } else {
        ("application/x-git-receive-pack-result", output.stdout)
    };
    Ok(([("content-type", content_type)], body).into_response())
}

fn fixture_pull_url(headers: &HeaderMap, slug: &str, number: u64) -> Result<String, StatusCode> {
    let host = headers.get("host").and_then(|value| value.to_str().ok()).ok_or(StatusCode::BAD_REQUEST)?;
    Ok(format!("http://{host}/{slug}/pull/{number}"))
}

async fn create(
    State(root): State<PathBuf>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer fixture-token") {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body != json!({"head":"work","base":"main","title":"Review changes","body":"Please review"})
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let oid = git(&root, &["rev-parse", "work"]).map_err(|_| StatusCode::BAD_GATEWAY)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("post-log"))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .write_all(b"post\n")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    fs::File::create_new(root.join("one-post")).map_err(|_| StatusCode::CONFLICT)?;
    fs::write(root.join("accepted-head"), &oid).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !root.join("lose-response").exists() {
        return Ok(Json(
            json!({"head":{"sha":oid},"number":43,"html_url":fixture_pull_url(&headers, "example/replay-repo", 43)?}),
        ));
    }
    // The provider accepts the request, but its response is lost.
    Err(StatusCode::BAD_GATEWAY)
}

async fn existing_pulls(
    State(root): State<PathBuf>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let requested_state = query.get("state").map(String::as_str);
    if requested_state != Some("open") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let oid = fs::read_to_string(root.join("accepted-head")).map_err(|_| StatusCode::NOT_FOUND)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("lookup-log"))
        .and_then(|mut log| writeln!(log, "{} {}", query["head"], query["base"]))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let pulls = [
        json!({"number":43, "state":"open",
            "html_url":fixture_pull_url(&headers, "example/replay-repo", 43)?,
            "head":{"ref":"work","sha":oid,"repo":{"full_name":"example/replay-repo"}},
            "base":{"ref":"main"}}),
        json!({"number":44, "state":"open",
            "html_url":fixture_pull_url(&headers, "example/replay-repo", 44)?,
            "head":{"ref":"work","sha":oid,"repo":{"full_name":"example/replay-repo"}},
            "base":{"ref":"release"}}),
        json!({"number":45, "state":"open",
            "html_url":fixture_pull_url(&headers, "example/replay-repo", 45)?,
            "head":{"ref":"preview","sha":oid,"repo":{"full_name":"example/replay-repo"}},
            "base":{"ref":"main"}}),
        json!({"number":46, "state":"closed",
            "html_url":fixture_pull_url(&headers, "example/replay-repo", 46)?,
            "head":{"ref":"work","sha":oid,"repo":{"full_name":"example/replay-repo"}},
            "base":{"ref":"main"}}),
    ];
    let pulls = pulls
        .into_iter()
        .filter(|pull| {
            let head_matches = query.get("head").is_none_or(|head| {
                let repository = pull["head"]["repo"]["full_name"]
                    .as_str()
                    .unwrap_or_default();
                let owner = repository
                    .split_once('/')
                    .map_or(repository, |(owner, _)| owner);
                let branch = pull["head"]["ref"].as_str().unwrap_or_default();
                head == &format!("{owner}:{branch}")
            });
            let base_matches = query
                .get("base")
                .is_none_or(|base| pull["base"]["ref"].as_str() == Some(base.as_str()));
            head_matches && base_matches && pull["state"] == "open"
        })
        .collect::<Vec<_>>();
    Ok(Json(json!(pulls)))
}

#[tokio::test]
async fn pull_receipt_boot_migration_preserves_existing_receipts() -> TestResult {
    let native = Native::new().await?;
    sqlx::query("DROP TABLE scarlett_session_pull_receipts")
        .execute(&native.storage.pool)
        .await?;
    sqlx::query(
        "CREATE TABLE scarlett_session_pull_receipts (
            identity_key jsonb PRIMARY KEY,
            audit_id uuid NOT NULL DEFAULT gen_random_uuid(),
            result jsonb,
            completed boolean NOT NULL DEFAULT false
        )",
    )
    .execute(&native.storage.pool)
    .await?;
    let key = json!([
        "org",
        "user",
        "link",
        "session",
        "owner/repo",
        "branch",
        "main",
        "oid"
    ]);
    sqlx::query(
        "INSERT INTO scarlett_session_pull_receipts(identity_key, result, completed)
         VALUES($1, $2, true)",
    )
    .bind(&key)
    .bind(json!({"url":"https://example.test/pull/43","number":43}))
    .execute(&native.storage.pool)
    .await?;
    crate::units::router::ensure_github_project_schema(&native.storage.pool)
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?;

    let (result, completed): (Option<Value>, bool) = sqlx::query_as(
        "SELECT result, completed FROM scarlett_session_pull_receipts WHERE identity_key=$1",
    )
    .bind(&key)
    .fetch_one(&native.storage.pool)
    .await?;
    assert_eq!(
        result,
        Some(json!({"url":"https://example.test/pull/43","number":43}))
    );
    assert!(completed);
    Ok(())
}

#[tokio::test]
async fn mounted_gitlab_session_publishes_only_the_bound_head() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    native.storage.integrations = &["gitlab"];
    native.storage.gitlab = Some(Arc::new(crate::units::gitlab::DirectGitLab::new(
        &format!("http://{address}/self-managed"), "fixture-token",
    )?));
    sqlx::query("UPDATE source_control_installations SET integration_id='gitlab',external_id='direct',provider_metadata=$1
        WHERE id='7b000000-0000-4000-8000-000000000005'")
        .bind(json!({"host":address.to_string(),"connection":{"type":"oauth","accessToken":"synthetic"}}))
        .execute(&native.storage.pool).await?;
    sqlx::query("UPDATE factory_project_source_control_connections SET integration_id='gitlab' WHERE installation_id='7b000000-0000-4000-8000-000000000005'")
        .execute(&native.storage.pool).await?;
    sqlx::query("UPDATE source_control_repositories SET slug='group/sub/repo',external_id='9901' WHERE id=$1::uuid")
        .bind(REPOSITORY).execute(&native.storage.pool).await?;
    native.mapping_repo_with_write(&mirror, &pin, ROW, "group/sub/repo", true)?;
    let remote = native.temp.path().join("gitlab.git");
    git(native.temp.path(), &["init", "--bare", "--template=", "gitlab.git"])?;
    let server = Router::new()
        .route("/self-managed/group/sub/repo.git/info/refs", get(receive))
        .route("/self-managed/group/sub/repo.git/git-receive-pack", post(receive))
        .with_state(remote.clone());
    let task = tokio::spawn(async move { axum::serve(listener, server).await });
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let path = format!("/web/gitlab/projects/{LINK}/push");
    let push = async |branch: &str| request(&router, Method::POST, &path,
        Some(json!({"sessionId":PUBLIC,"branch":branch}))).await;
    assert_eq!(push("main").await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(push("work").await?, (StatusCode::OK, json!({"pushed":true,"branch":"work"})));
    assert_eq!(git(&remote, &["rev-parse", "refs/heads/work"])?, pin);
    assert_eq!(git(&remote, &["branch", "--format=%(refname:short)"])?, "work");
    task.abort();
    Ok(())
}

#[tokio::test]
async fn mounted_github_owned_session_commits_pushes_opens_and_subscribes() -> TestResult {
    publish_session(PublishFault::None).await
}

#[tokio::test]
async fn lost_pr_response_then_failed_audit_reconciles_without_reposting() -> TestResult {
    publish_session(PublishFault::LostResponseAndAudit).await
}

#[tokio::test]
async fn failed_subscription_after_pr_reconciles_without_reposting() -> TestResult {
    publish_session(PublishFault::Subscription).await
}

#[tokio::test]
async fn accepted_pr_without_local_result_is_rediscovered_after_restart() -> TestResult {
    publish_session(PublishFault::ResultBeforeRestart).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PublishFault {
    None,
    LostResponseAndAudit,
    Subscription,
    ResultBeforeRestart,
}

async fn publish_session(fault: PublishFault) -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    sqlx::query(
        "UPDATE source_control_repositories SET slug='example/replay-repo' WHERE id=$1::uuid",
    )
    .bind(REPOSITORY)
    .execute(&native.storage.pool)
    .await?;
    native.mapping_repo_with_write(
        &mirror,
        &pin,
        ROW,
        "example/replay-repo",
        fault == PublishFault::ResultBeforeRestart,
    )?;
    let remote = native.temp.path().join("remote.git");
    git(
        native.temp.path(),
        &["init", "--bare", "--template=", "remote.git"],
    )?;
    if fault == PublishFault::LostResponseAndAudit {
        fs::File::create_new(remote.join("lose-response"))?;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    native.storage.github_token = Some(Arc::new(
        crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(
            listener.local_addr()?,
        )?,
    ));
    let pull_url = format!("http://{}/example/replay-repo/pull/43", listener.local_addr()?);
    let upstream = Router::new()
        .route("/example/replay-repo.git/info/refs", get(receive))
        .route("/example/replay-repo.git/git-receive-pack", post(receive))
        .route("/repos/example/replay-repo/pulls", post(create))
        .route("/repos/example/replay-repo/pulls", get(existing_pulls))
        .with_state(remote.clone());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await });
    let router = native.router();
    let post = async |op: &str, body: Value| {
        request(
            &router,
            Method::POST,
            &format!("/web/github/projects/{LINK}/{op}"),
            Some(body),
        )
        .await
    };
    let commit = json!({"sessionId":PUBLIC,"message":"Commit session files"});
    let push = json!({"sessionId":PUBLIC,"branch":"work"});
    let pr =
        json!({"sessionId":PUBLIC,"branch":"work","title":"Review changes","body":"Please review"});
    for (op, body) in [("commit", &commit), ("push", &push), ("pr", &pr)] {
        assert_eq!(
            post(op, body.clone()).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid sessionId"})
            )
        );
    }
    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    let root = native.checkout();
    if fault == PublishFault::ResultBeforeRestart {
        assert!(
            native
                .storage
                .sessions
                .session_workspace(PUBLIC)
                .ok_or("missing workspace registration")?
                .can_write("local")
        );
    }
    assert_eq!(
        post("commit", commit.clone()).await?,
        (StatusCode::OK, json!({"committed":false}))
    );
    assert_eq!(
        post("commit", json!({"sessionId":PUBLIC,"message":"  "})).await?,
        (StatusCode::BAD_REQUEST, json!({"error":"Invalid message"}))
    );
    fs::write(root.join("proof/text.txt"), "session changed\n")?;
    fs::write(root.join("proof/new.txt"), "also included\n")?;
    assert_eq!(
        post("commit", commit).await?,
        (StatusCode::OK, json!({"committed":true}))
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD^"])?, pin);
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s"])?,
        "Commit session files"
    );
    for branch in ["main", "../x", "-wrong"] {
        assert_eq!(
            post("push", json!({"sessionId":PUBLIC,"branch":branch})).await?,
            (StatusCode::BAD_REQUEST, json!({"error":"Invalid branch"}))
        );
    }
    assert_eq!(
        post("push", push).await?,
        (StatusCode::OK, json!({"pushed":true,"branch":"work"}))
    );
    assert_eq!(
        git(&remote, &["show", "work:proof/new.txt"])?,
        "also included"
    );
    assert_eq!(
        git(&remote, &["show", "work:proof/text.txt"])?,
        "session changed"
    );
    assert_eq!(git(&root, &["remote"])?, "");
    // Interrupt local recording after GitHub accepts the POST, then repair by retry.
    if fault == PublishFault::LostResponseAndAudit {
        sqlx::query("ALTER TABLE audit_events ADD CONSTRAINT fixture_break_audit CHECK (action <> 'factory.git.pr_opened') NOT VALID")
            .execute(&native.storage.pool).await?;
        assert_eq!(post("pr", pr.clone()).await?.0, StatusCode::BAD_GATEWAY);
        assert!(remote.join("one-post").exists());
        let saved: Option<Value> =
            sqlx::query_scalar("SELECT result FROM scarlett_session_pull_receipts")
                .fetch_one(&native.storage.pool)
                .await?;
        assert_eq!(saved.ok_or("missing reconciled result")?["number"], 43);
        sqlx::query("ALTER TABLE audit_events DROP CONSTRAINT fixture_break_audit")
            .execute(&native.storage.pool)
            .await?;
    } else if fault == PublishFault::Subscription {
        // GitHub accepted the POST and the audit recorded, but the subscription write
        // failed. Retry must repair the subscription without reposting the PR.
        sqlx::query("ALTER TABLE integration_subscriptions ADD CONSTRAINT fixture_break_subscription CHECK (data->>'source' <> 'factory-pr-create') NOT VALID")
            .execute(&native.storage.pool).await?;
        assert_eq!(
            post("pr", pr.clone()).await?,
            (
                StatusCode::BAD_GATEWAY,
                json!({"error":"github_pr_reconciliation_pending","message":"PR state unresolved. Retry the same session, branch and base to reconcile."})
            )
        );
        assert!(remote.join("one-post").exists());
        let saved: Option<Value> =
            sqlx::query_scalar("SELECT result FROM scarlett_session_pull_receipts")
                .fetch_one(&native.storage.pool)
                .await?;
        assert_eq!(saved.ok_or("missing reconciled result")?["number"], 43);
        let completed: bool =
            sqlx::query_scalar("SELECT completed FROM scarlett_session_pull_receipts")
                .fetch_one(&native.storage.pool)
                .await?;
        assert!(!completed);
        let subscribed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM integration_subscriptions WHERE org_id='local' AND integration_id='github' AND session_id=$1 AND thread_id=$1 AND resource_id=$2 AND data->>'changeRequestId'='43'",
        )
        .bind(PUBLIC)
        .bind(PROJECT)
        .fetch_one(&native.storage.pool)
        .await?;
        assert_eq!(subscribed, 0);
        sqlx::query(
            "ALTER TABLE integration_subscriptions DROP CONSTRAINT fixture_break_subscription",
        )
        .execute(&native.storage.pool)
        .await?;
    }
    let audit_id = if fault == PublishFault::ResultBeforeRestart {
        Some(interrupt_result_write(&native.storage.pool, &router, &remote, &pr).await?)
    } else {
        None
    };
    let router = if audit_id.is_some() {
        drop(router);
        native.storage.pool.close().await;
        native.storage.pool = sqlx::PgPool::connect(&native._db.url()).await?;
        native.restart_registry()?;
        crate::units::router::ensure_github_project_schema(&native.storage.pool)
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        sqlx::query(
            "ALTER TABLE scarlett_session_pull_receipts DROP CONSTRAINT fixture_break_result",
        )
        .execute(&native.storage.pool)
        .await?;
        let router = native.router();
        assert_eq!(
            start(&router).await?,
            (StatusCode::OK, json!({"started":true}))
        );
        let accepted = fs::read_to_string(remote.join("accepted-head"))?;
        assert_eq!(git(&root, &["rev-parse", "HEAD"])?, accepted);
        assert_eq!(
            fs::read_to_string(root.join("proof/new.txt"))?,
            "also included\n"
        );
        router
    } else {
        router
    };
    let post = async |op: &str, body: Value| {
        request(
            &router,
            Method::POST,
            &format!("/web/github/projects/{LINK}/{op}"),
            Some(body),
        )
        .await
    };
    assert_eq!(
        post("pr", pr.clone()).await?,
        (
            StatusCode::OK,
            json!({"url":pull_url})
        )
    );
    // Replaying after a local response loss reuses the same PR and audit id.
    assert_eq!(post("pr", pr.clone()).await?.0, StatusCode::OK);
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM integration_subscriptions WHERE org_id='local' AND integration_id='github' AND session_id=$1 AND thread_id=$1 AND resource_id=$2 AND status='open' AND data->>'changeRequestId'='43' AND data->>'source'='factory-pr-create'").bind(PUBLIC).bind(PROJECT).fetch_one(&native.storage.pool).await?;
    assert_eq!(count, 1);
    let actions:Vec<String>=sqlx::query_scalar("SELECT action FROM audit_events WHERE factory_project_id=$1 AND project_repository_id=$2 AND action LIKE 'factory.git.%' ORDER BY action").bind(PROJECT).bind(LINK).fetch_all(&native.storage.pool).await?;
    assert_eq!(
        actions,
        [
            "factory.git.commit",
            "factory.git.pr_opened",
            "factory.git.push"
        ]
    );
    let posts = fs::read_to_string(remote.join("post-log"))?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    assert_eq!(posts, 1);
    if let Some(audit_id) = audit_id {
        let (result, completed, receipt_audit): (Value, bool, String) = sqlx::query_as(
            "SELECT result,completed,audit_id::text FROM scarlett_session_pull_receipts",
        )
        .fetch_one(&native.storage.pool)
        .await?;
        assert_eq!(
            result,
            json!({"number":43,"url":pull_url})
        );
        assert!(completed);
        assert_eq!(receipt_audit, audit_id);
        let saved_audit: String = sqlx::query_scalar(
            "SELECT id::text FROM audit_events WHERE action='factory.git.pr_opened'",
        )
        .fetch_one(&native.storage.pool)
        .await?;
        assert_eq!(saved_audit, audit_id);
        assert_eq!(
            fs::read_to_string(remote.join("lookup-log"))?,
            "example:work main\n"
        );
    }
    sqlx::query(
        "UPDATE source_control_sessions SET user_id='peer',visibility='org' WHERE session_id=$1",
    )
    .bind(PUBLIC)
    .execute(&native.storage.pool)
    .await?;
    assert_eq!(
        post("pr", pr).await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid sessionId"})
        )
    );
    server.abort();
    Ok(())
}

async fn interrupt_result_write(
    pool: &sqlx::PgPool,
    router: &Router,
    remote: &Path,
    pr: &Value,
) -> TestResult<String> {
    sqlx::query("ALTER TABLE scarlett_session_pull_receipts ADD CONSTRAINT fixture_break_result CHECK (result IS NULL)")
        .execute(pool)
        .await?;
    let response = request(
        router,
        Method::POST,
        &format!("/web/github/projects/{LINK}/pr"),
        Some(pr.clone()),
    )
    .await?;
    assert_eq!(response.0, StatusCode::BAD_GATEWAY, "{response:?}");
    assert_eq!(fs::read_to_string(remote.join("post-log"))?, "post\n");
    assert_eq!(
        fs::read_to_string(remote.join("accepted-head"))?,
        git(remote, &["rev-parse", "work"])?
    );
    assert!(!remote.join("lookup-log").exists());
    let (result, completed, audit_id): (Option<Value>, bool, String) = sqlx::query_as(
        "SELECT result,completed,audit_id::text FROM scarlett_session_pull_receipts",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!((result, completed), (None, false));
    let effects: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM audit_events WHERE action='factory.git.pr_opened'),
                (SELECT count(*) FROM integration_subscriptions WHERE data->>'source'='factory-pr-create')",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(effects, (0, 0));
    Ok(audit_id)
}

const RECORDED_GITHUB_PR_FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/github-pr-2622-recorded.json"
));

fn recorded_actions_checkout_reply(which: &str, sha: &str) -> Value {
    let mut recorded: Value =
        serde_json::from_str(RECORDED_GITHUB_PR_FIXTURE).expect("valid recorded fixture");
    let mut reply = recorded[which].take();
    if which == "detailReply" {
        reply["head"]["sha"] = json!(sha);
    } else {
        reply[0]["head"]["sha"] = json!(sha);
    }
    reply
}

async fn recorded_actions_checkout_create(
    State(root): State<PathBuf>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer fixture-token") {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body
        != json!({
            "head": "fix-workflow-run-pin-check-v2",
            "base": "releases/v2",
            "title": "Review changes",
            "body": "Please review"
        })
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let oid = git(&root, &["rev-parse", "fix-workflow-run-pin-check-v2"])
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("post-log"))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .write_all(b"post\n")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    fs::File::create_new(root.join("one-post")).map_err(|_| StatusCode::CONFLICT)?;
    fs::write(root.join("accepted-head"), &oid).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if root.join("lose-response").exists() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let mut reply = recorded_actions_checkout_reply("detailReply", &oid);
    reply["html_url"] = json!(fixture_pull_url(&headers, "actions/checkout", 2622)?);
    Ok(Json(reply))
}

async fn recorded_actions_checkout_pulls(
    State(root): State<PathBuf>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if query.get("state").map(String::as_str) != Some("open")
        || query.get("head").map(String::as_str) != Some("actions:fix-workflow-run-pin-check-v2")
        || query.get("base").map(String::as_str) != Some("releases/v2")
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let oid = fs::read_to_string(root.join("accepted-head")).map_err(|_| StatusCode::NOT_FOUND)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("lookup-log"))
        .and_then(|mut log| writeln!(log, "{} {}", query["head"], query["base"]))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut reply = recorded_actions_checkout_reply("listReply", &oid);
    reply[0]["html_url"] = json!(fixture_pull_url(&headers, "actions/checkout", 2622)?);
    Ok(Json(reply))
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn authentic_recorded_github_reply_reconciles_without_duplicate_post() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    sqlx::query("UPDATE source_control_repositories SET slug='actions/checkout' WHERE id=$1::uuid")
        .bind(REPOSITORY)
        .execute(&native.storage.pool)
        .await?;
    sqlx::query("UPDATE source_control_sessions SET branch='fix-workflow-run-pin-check-v2', base_branch='releases/v2' WHERE id=$1::uuid")
        .bind(ROW)
        .execute(&native.storage.pool)
        .await?;
    native.mapping_repo_with_write(&mirror, &pin, ROW, "actions/checkout", false)?;
    let remote = native.temp.path().join("remote.git");
    git(
        native.temp.path(),
        &["init", "--bare", "--template=", "remote.git"],
    )?;
    fs::File::create_new(remote.join("lose-response"))?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    native.storage.github_token = Some(Arc::new(
        crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(
            listener.local_addr()?,
        )?,
    ));
    let pull_url = format!("http://{}/actions/checkout/pull/2622", listener.local_addr()?);
    let upstream = Router::new()
        .route("/actions/checkout.git/info/refs", get(receive))
        .route("/actions/checkout.git/git-receive-pack", post(receive))
        .route(
            "/repos/actions/checkout/pulls",
            post(recorded_actions_checkout_create),
        )
        .route(
            "/repos/actions/checkout/pulls",
            get(recorded_actions_checkout_pulls),
        )
        .with_state(remote.clone());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await });
    let router = native.router();
    let post = async |op: &str, body: Value| {
        request(
            &router,
            Method::POST,
            &format!("/web/github/projects/{LINK}/{op}"),
            Some(body),
        )
        .await
    };
    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    let root = native
        .temp
        .path()
        .join("sandboxes")
        .join(PUBLIC)
        .join("checkout");
    fs::write(root.join("recorded.txt"), "recovery proof\n")?;
    assert_eq!(
        post(
            "commit",
            json!({"sessionId":PUBLIC,"message":"Review changes"})
        )
        .await?,
        (StatusCode::OK, json!({"committed":true}))
    );
    let branch = "fix-workflow-run-pin-check-v2";
    assert_eq!(
        post("push", json!({"sessionId":PUBLIC,"branch":branch})).await?,
        (StatusCode::OK, json!({"pushed":true,"branch":branch}))
    );
    assert_eq!(
        git(&remote, &["show", &format!("{branch}:recorded.txt")])?,
        "recovery proof"
    );
    let pr = json!({
        "sessionId": PUBLIC,
        "branch": branch,
        "base": "releases/v2",
        "title": "Review changes",
        "body": "Please review"
    });
    sqlx::query("ALTER TABLE audit_events ADD CONSTRAINT fixture_break_audit CHECK (action <> 'factory.git.pr_opened') NOT VALID")
        .execute(&native.storage.pool)
        .await?;
    assert_eq!(post("pr", pr.clone()).await?.0, StatusCode::BAD_GATEWAY);
    assert!(remote.join("one-post").exists());
    let saved: Option<Value> =
        sqlx::query_scalar("SELECT result FROM scarlett_session_pull_receipts")
            .fetch_one(&native.storage.pool)
            .await?;
    assert_eq!(
        saved.ok_or("missing reconciled result")?,
        json!({"number":2622,"url":pull_url})
    );
    sqlx::query("ALTER TABLE audit_events DROP CONSTRAINT fixture_break_audit")
        .execute(&native.storage.pool)
        .await?;
    for _ in 0..2 {
        assert_eq!(
            post("pr", pr.clone()).await?,
            (
                StatusCode::OK,
                json!({"url":pull_url})
            )
        );
    }
    let posts = fs::read_to_string(remote.join("post-log"))?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    assert_eq!(posts, 1);
    assert_eq!(
        fs::read_to_string(remote.join("lookup-log"))?,
        "actions:fix-workflow-run-pin-check-v2 releases/v2\n"
    );
    let (result, completed): (Value, bool) =
        sqlx::query_as("SELECT result,completed FROM scarlett_session_pull_receipts")
            .fetch_one(&native.storage.pool)
            .await?;
    assert_eq!(
        result,
        json!({"number":2622,"url":pull_url})
    );
    assert!(completed);
    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM audit_events WHERE factory_project_id=$1 AND project_repository_id=$2 AND action LIKE 'factory.git.%' ORDER BY action",
    )
    .bind(PROJECT)
    .bind(LINK)
    .fetch_all(&native.storage.pool)
    .await?;
    assert_eq!(
        actions,
        [
            "factory.git.commit",
            "factory.git.pr_opened",
            "factory.git.push"
        ]
    );
    let subscribed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM integration_subscriptions WHERE org_id='local' AND integration_id='github' AND session_id=$1 AND thread_id=$1 AND resource_id=$2 AND data->>'changeRequestId'='2622' AND data->>'source'='factory-pr-create'",
    )
    .bind(PUBLIC)
    .bind(PROJECT)
    .fetch_one(&native.storage.pool)
    .await?;
    assert_eq!(subscribed, 1);
    server.abort();
    Ok(())
}
