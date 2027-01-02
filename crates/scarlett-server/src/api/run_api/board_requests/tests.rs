use super::*;
use axum::{body::{Body, to_bytes}, extract::{Request, State}, http::Method};
use crate::{fresh_schema::tests::Lab, units::{agent_controller::test_support::storage_at, github_collaborator::GithubTokenAuth, gitlab::DirectGitLab}};
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const LANDED: &str = "abcdef0123456789abcdef0123456789abcdef01";
const HEAD: &str = "0123456789012345678901234567890123456789";
const NEXT_HEAD: &str = "1234567890123456789012345678901234567890";
const OLDER_HEAD: &str = "2345678901234567890123456789012345678901";
const GITHUB_BRANCH: &str = "scarlett/board-candidate";
const RUN_BRANCH: &str = "factory/issue-8";
const SECRET: &str = "board-candidate-fixture-only";
#[derive(Clone, Copy)]
enum Case { Success, LostReply, Rejected, FailedCheck, OutdatedHead, MergeRace, Webhook, Relinked, RelinkedReconciliation, RelinkedIssue }

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_github_board_request_merges_and_closes_origin_issue() -> TestResult {
    mounted("github", Case::Success).await
}
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_gitlab_board_request_merges_and_closes_origin_issue() -> TestResult {
    mounted("gitlab", Case::Success).await
}
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_board_request_reconciles_provider_commit_after_lost_reply() -> TestResult {
    mounted("github", Case::LostReply).await?;
    mounted("gitlab", Case::LostReply).await
}
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_board_request_rejected_review_never_calls_provider() -> TestResult {
    mounted("github", Case::Rejected).await?;
    mounted("gitlab", Case::Rejected).await
}
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_board_request_failed_checks_never_merge_or_close_issue() -> TestResult {
    mounted("github", Case::FailedCheck).await?;
    mounted("gitlab", Case::FailedCheck).await
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_board_request_relink_refuses_merge_reconciliation_and_issue_close() -> TestResult {
    for provider in ["github", "gitlab"] {
        for case in [Case::Relinked, Case::RelinkedReconciliation, Case::RelinkedIssue] {
            mounted(provider, case).await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_board_request_refuses_old_head_then_merges_new_review_once() -> TestResult {
    for provider in ["github", "gitlab"] {
        mounted(provider, Case::OutdatedHead).await?;
        mounted(provider, Case::MergeRace).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_published_candidate_rejects_foreign_claims_and_updates_only_on_current_push() -> TestResult {
    mounted("github", Case::Webhook).await?;
    mounted("gitlab", Case::Webhook).await
}

struct Remote {
    provider: &'static str, case: Case, binding: Uuid,
    reads: AtomicUsize, merges: AtomicUsize, closes: AtomicUsize, calls: AtomicUsize,
    merged: AtomicBool, closed: AtomicBool, reconciliation_reads: AtomicUsize,
}

async fn mounted(provider: &'static str, case: Case) -> TestResult {
    let Some(lab) = Lab::open("board_changes").await? else { return Ok(()); };
    let project = Uuid::new_v4();
    let card = Uuid::new_v4();
    let binding = Uuid::new_v4();
    let remote = Arc::new(Remote { provider, case, binding, reads: 0.into(), merges: 0.into(), closes: 0.into(), calls: 0.into(), merged: false.into(), closed: false.into(), reconciliation_reads: 0.into() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let host = address.to_string();
    let mut storage = storage_at("postgres://127.0.0.1:1/probe");
    storage.pool = lab.pool.clone();
    if matches!(case, Case::Webhook) {
        crate::units::intake_init::ensure_schema(&storage.pool).await.map_err(|error| error.to_string())?;
        storage.integrations = &["github", "gitlab"];
        storage.native_features = true;
        storage.github_configured = true;
        storage.github_webhook_secret = SECRET.to_owned();
        storage.gitlab_webhook_secret = SECRET.to_owned();
    }
    if provider == "github" {
        storage.github_endpoint = crate::github_endpoint::GithubEndpoint::configured(Some(&format!("http://{address}")), None, true)?;
        storage.github_token = Some(Arc::new(GithubTokenAuth::loopback_fixture(address)?));
    } else {
        storage.gitlab = Some(Arc::new(DirectGitLab::new(&format!("http://{host}"), "fixture-token")?));
    }
    let upstream = Router::new().fallback(exchange).with_state(remote.clone());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await });
    let result = exercise(storage, &remote, &host, project, card).await;
    server.abort();
    lab.finish().await?;
    result
}

async fn exercise(storage: ProjectReads, remote: &Remote, host: &str, project: Uuid, card: Uuid) -> TestResult {
    let pool = storage.pool.clone();
    let source = seed(&storage.github_endpoint, &pool, remote, host, project, card).await?;
    let app = crate::units::test_app(storage);
    let path = format!("/api/v1/runs/{}/board_change_request", remote.binding);
    let card_path = format!("/api/v1/board_items/{card}/change_request");
    let (status, view) = call(&app, project, Method::GET, &card_path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["binding_id"], remote.binding.to_string());
    assert_eq!(view["provider"], remote.provider);
    if matches!(remote.case, Case::Webhook) {
        return exercise_webhook(&pool, &app, remote, host, project, card, &path).await;
    }
    if matches!(remote.case, Case::Relinked | Case::RelinkedReconciliation | Case::RelinkedIssue) {
        return relinked(&pool, &app, remote, project, &path).await;
    }
    let mut before = card_snapshot(&pool, card).await?;
    let merge = |sha| call(&app, project, Method::POST, &path, json!({"expected_head_sha":sha}));
    let (status, result) = merge(HEAD).await?;
    let (status, result, head) = match remote.case {
        Case::OutdatedHead | Case::MergeRace => {
            assert_eq!(status, StatusCode::CONFLICT, "{result}");
            assert_eq!(remote.merges.load(Ordering::SeqCst), 0);
            let declined = card_snapshot(&pool, card).await?;
            assert_eq!((&declined.0, &declined.1, declined.2), (&before.0, &before.1, before.2 + 1));
            assert_unreviewed(&pool, &app, project, card, &path).await?;
            sqlx::query("UPDATE factory_board_items SET metadata=metadata || jsonb_build_object(
                'reviewedHeadSha',$2::text,'reviewVerdict','approve','reviewedPullRequestNumber',4) WHERE id=$1")
                .bind(card).bind(NEXT_HEAD).execute(&pool).await?;
            before = declined;
            let (status, result) = merge(NEXT_HEAD).await?;
            (status, result, NEXT_HEAD)
        }
        Case::LostReply => {
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{result}");
            assert_eq!(card_snapshot(&pool, card).await?, before);
            assert_eq!(remote.merges.load(Ordering::SeqCst), 1);
            let (_, pending) = call(&app, project, Method::GET, &path, Value::Null).await?;
            assert_eq!(pending["head_sha"], HEAD);
            assert_eq!(pending["merged_sha"], Value::Null);
            let (status, result) = merge(HEAD).await?;
            (status, result, HEAD)
        }
        Case::Rejected | Case::FailedCheck => {
            assert_eq!(status, StatusCode::CONFLICT, "{result}");
            assert_eq!(remote.merges.load(Ordering::SeqCst), 0);
            assert_eq!(remote.closes.load(Ordering::SeqCst), 0);
            if matches!(remote.case, Case::Rejected) { assert_eq!(remote.reads.load(Ordering::SeqCst), 0); }
            return Ok(());
        }
        _ => (status, result, HEAD),
    };
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["merged_sha"], head);
    let evidence: (String,String) = sqlx::query_as("SELECT c.merge_commit_sha,l.merge_commit_sha FROM scarlett_post_merge_checks c
        JOIN factory_work_item_landings l ON l.org_id=c.org_id AND l.factory_project_id=c.project_id AND l.run_id=c.run_id AND l.work_item_id=c.work_item_id
        WHERE c.org_id='local' AND c.project_id=$1 AND c.run_id=$2 AND c.board_card_id=$3 AND c.check_kind='specification'")
        .bind(project.to_string()).bind(remote.binding).bind(card).fetch_one(&pool).await?;
    assert_eq!((evidence.0.as_str(),evidence.1.as_str()),(LANDED,LANDED));
    assert_eq!(result["issue_updated"], true);
    let done = card_snapshot(&pool, card).await?;
    assert_eq!(done.0, json!(["done"]));
    assert_eq!(done.1[1]["stage"], "done");
    assert_eq!(done.1.as_array().map(Vec::len), Some(2));
    assert_eq!(done.1[0]["exitedAt"], done.1[1]["enteredAt"]);
    assert_eq!(done.2, before.2 + 1);
    let calls = remote.calls.load(Ordering::SeqCst);
    assert_eq!(merge(head).await?, (StatusCode::OK, result));
    assert_eq!(remote.calls.load(Ordering::SeqCst), calls);
    assert_eq!(card_snapshot(&pool, card).await?, done);
    assert_eq!(remote.merges.load(Ordering::SeqCst), 1);
    assert_eq!(remote.closes.load(Ordering::SeqCst), 1);
    let state: String = sqlx::query_scalar("SELECT state FROM factory_work_item_sources WHERE id=$1").bind(source).fetch_one(&pool).await?;
    assert_eq!(state, "closed");
    Ok(())
}

async fn card_snapshot(pool: &sqlx::PgPool, card: Uuid) -> Result<(Value, Value, i32), sqlx::Error> {
    sqlx::query_as("SELECT stages, stage_history, revision FROM factory_board_items WHERE id=$1")
        .bind(card).fetch_one(pool).await
}

async fn relinked(pool: &sqlx::PgPool, app: &Router, remote: &Remote, project: Uuid, path: &str) -> TestResult {
    if matches!(remote.case, Case::RelinkedReconciliation | Case::RelinkedIssue) {
        sqlx::query("UPDATE factory_board_run_change_requests SET merge_head=$2,
            merged_sha=CASE WHEN $3 THEN $2 ELSE NULL END WHERE binding_id=$1")
            .bind(remote.binding).bind(HEAD).bind(matches!(remote.case, Case::RelinkedIssue))
            .execute(pool).await?;
        remote.merged.store(true, Ordering::SeqCst);
    }
    sqlx::query("WITH replacement AS (UPDATE factory_project_source_control_connections
        SET id=gen_random_uuid() WHERE factory_project_id=$1 RETURNING id)
        UPDATE factory_project_repositories SET connection_id=replacement.id::text FROM replacement
        WHERE repository_id IN (SELECT id::text FROM source_control_repositories WHERE external_id='9901')")
        .bind(project.to_string()).execute(pool).await?;
    let body = json!({"expected_head_sha":HEAD});
    for _ in 0..2 {
        let (status, result) = call(app, project, Method::POST, path, body.clone()).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{result}");
        assert_eq!(remote.calls.load(Ordering::SeqCst), 0);
    }
    let (status, view) = call(app, project, Method::GET, path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["delivery_error"], CONNECTION_REVOKED);
    assert_eq!(view["eligible"], false);
    assert_eq!(view["issue_updated"], false);
    Ok(())
}

async fn seed(github: &crate::github_endpoint::GithubEndpoint, pool: &sqlx::PgPool, remote: &Remote, host: &str, project: Uuid, card: Uuid) -> Result<Uuid, Box<dyn std::error::Error>> {
    crate::units::router::ensure_github_project_schema(pool).await.map_err(|error| std::io::Error::other(error.to_string()))?;
    let provider = remote.provider;
    let project_text = project.to_string();
    let mut tx = pool.begin().await?;
    let installation = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','board changes',now(),now())").bind(project).execute(&mut *tx).await?;
    tx.commit().await?;
    crate::units::intake_registry::seed_new_project(pool, "local", &project_text).await?;
    let mut tx = pool.begin().await?;
    let external = if provider == "github" { "7101" } else { "direct" };
    sqlx::query("INSERT INTO source_control_installations(id,integration_id,org_id,connected_by_user_id,external_id,account_name,account_type,provider_metadata,created_at) VALUES ($1,$2,'local','local',$3,'octo','Organization',$4,now())").bind(installation).bind(provider).bind(external).bind(json!({"host":host})).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO source_control_repositories(id,installation_id,external_id,slug,provider_metadata,created_at,updated_at) VALUES ($1,$2,'9901','octo/repo','{}',now(),now())").bind(repository).bind(installation.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_project_source_control_connections(id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at) VALUES ($1,$2,$3,$4,'local',now())").bind(connection).bind(&project_text).bind(provider).bind(installation.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_project_repositories(id,connection_id,repository_id,created_at,updated_at) VALUES (gen_random_uuid(),$1,$2,now(),now())").bind(connection.to_string()).bind(repository.to_string()).execute(&mut *tx).await?;
    let work = Uuid::new_v4();
    let source = Uuid::new_v4();
    let (url, key) = if provider == "github" {
        (github.pull_url("octo/repo", 4), "github:9901:issue:8".to_owned())
    } else {
        let key = scarlett_core::contracts::gitlab_reference::encode_issue_reference(&json!({"host":host,"projectId":"9901","issueIid":8})).map_err(|error| std::io::Error::other(format!("{error:?}")))?;
        (format!("http://{host}/octo/repo/-/merge_requests/4"), key)
    };
    sqlx::query("INSERT INTO factory_work_items(id,org_id,factory_project_id,title,created_at,updated_at) VALUES ($1,'local',$2,'Issue',now(),now())").bind(work).bind(&project_text).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_work_item_sources(id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,state,labels,role,created_at,updated_at) VALUES ($1,'local',$2,$3,$4,$4,'issue',$5,'open','[]','origin',now(),now())").bind(source).bind(&project_text).bind(work.to_string()).bind(provider).bind(format!("issue:{key}")).execute(&mut *tx).await?;
    sqlx::query(r#"INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at) VALUES ($1,'local',$2,$3,'work','["pr-review"]','[{"stage":"pr-review","enteredAt":"2026-01-01T00:00:00Z","by":"local"}]','{}','{}','local',now(),now(),now())"#).bind(card).bind(&project_text).bind(work.to_string()).execute(&mut *tx).await?;
    let run_branch = if provider == "github" { RUN_BRANCH } else { "candidate" };
    add_binding(&mut tx, remote.binding, &project_text, card, run_branch).await?;
    let run = if provider == "github" {
        Some(seed_publication(github, &mut tx, remote, &project_text, card, &url).await?)
    } else {
        preflight(&mut tx, "local", &project_text, &remote.binding.to_string(), 9901, "candidate").await?;
        None
    };
    let branch = if provider == "github" { GITHUB_BRANCH } else { "candidate" };
    associate(github, &mut tx, "local", &project_text, &remote.binding.to_string(), provider, 9901, 4, &url, branch, HEAD, run.as_deref()).await?;
    let verdict = if matches!(remote.case, Case::Rejected) { "reject" } else { "approve" };
    sqlx::query("UPDATE factory_board_items SET metadata=$2 WHERE id=$1").bind(card).bind(json!({"openPullRequestNumber":4,"reviewedPullRequestNumber":4,"pullRequestHeadSha":HEAD,"reviewedHeadSha":HEAD,"reviewVerdict":verdict})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(source)
}

async fn add_binding(tx: &mut PgConnection, binding: Uuid, project: &str, card: Uuid, branch: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO factory_run_bindings(id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
        VALUES ($1,'local',$2,$3,'execute','thread','resource','session',$4,'active',now())")
        .bind(binding).bind(project).bind(card.to_string()).bind(branch).execute(tx).await?;
    Ok(())
}

async fn seed_publication(github: &crate::github_endpoint::GithubEndpoint, tx: &mut Transaction<'_, Postgres>,
    remote: &Remote, project: &str, card: Uuid, url: &str) -> Result<String, Box<dyn std::error::Error>> {
    use scarlett_runtime::events::{Publish, Run, record_publish_on};
    let run_id = format!("fixture:{}", remote.binding);
    let item = card.to_string();
    let repo = format!("{}/octo/repo.git", github.git());
    sqlx::query("INSERT INTO factory_open_runs(kickoff_id,binding_id,role,started_by,org_id,factory_project_id,
        work_item_id,session_id,thread_id,branch,created_at) VALUES ($1,$2,'execute','local','local',$3,$4,'session','thread',$5,now())")
        .bind(&run_id).bind(remote.binding.to_string()).bind(project).bind(&item).bind(RUN_BRANCH)
        .execute(&mut **tx).await?;
    let run = Run { run_id: &run_id, org_id: "local", factory_project_id: project, work_item_id: &item, role: "execute", attempt: 1 };
    if matches!(remote.case, Case::Webhook) {
        let other = Uuid::new_v4();
        add_binding(tx, other, project, card, RUN_BRANCH).await?;
        let bad_repo = format!("{}/octo/not-this-repository.git", github.git());
        record_publish_on(&mut **tx, &run, chrono::Utc::now().timestamp_millis(),
            &Publish { kind: "candidate_branch", repository: &bad_repo, branch: GITHUB_BRANCH, commit: HEAD, tree: HEAD }).await?;
        let error = associate(github, tx, "local", project, &remote.binding.to_string(), "github", 9901, 4, url, GITHUB_BRANCH, HEAD, Some(&run_id)).await.expect_err("foreign repository publication linked");
        assert_eq!(error.status(), StatusCode::CONFLICT);
        sqlx::query("DELETE FROM scarlett.event WHERE idem_key=$1")
            .bind(scarlett_runtime::events::run::publish_key(&run_id)).execute(&mut **tx).await?;
        record_publish_on(&mut **tx, &run, chrono::Utc::now().timestamp_millis(),
            &Publish { kind: "candidate_branch", repository: &repo, branch: GITHUB_BRANCH, commit: HEAD, tree: HEAD }).await?;
        let error = associate(github, tx, "local", project, &other.to_string(), "github", 9901, 4, url, GITHUB_BRANCH, HEAD, Some(&run_id)).await.expect_err("another binding claimed the publication");
        assert_eq!(error.status(), StatusCode::CONFLICT);
    } else {
        record_publish_on(&mut **tx, &run, chrono::Utc::now().timestamp_millis(),
            &Publish { kind: "candidate_branch", repository: &repo, branch: GITHUB_BRANCH, commit: HEAD, tree: HEAD }).await?;
    }
    Ok(run_id)
}

async fn assert_unreviewed(pool: &sqlx::PgPool, app: &Router, project: Uuid, card: Uuid, path: &str) -> TestResult {
    let (status, view) = call(app, project, Method::GET, path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["head_sha"], NEXT_HEAD);
    assert_eq!(view["eligible"], false);
    let meta: Value = sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE id=$1")
        .bind(card).fetch_one(pool).await?;
    assert_eq!(meta["pullRequestHeadSha"], NEXT_HEAD);
    assert_eq!(meta["reviewVerdict"], Value::Null);
    assert_eq!(meta["reviewedHeadSha"], Value::Null);
    assert_eq!(meta["reviewedPullRequestNumber"], Value::Null);
    for head in [HEAD, NEXT_HEAD] {
        let (status, reply) = call(app, project, Method::POST, path, json!({"expected_head_sha":head})).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    }
    Ok(())
}

async fn exercise_webhook(pool: &sqlx::PgPool, app: &Router, remote: &Remote, host: &str, project: Uuid,
    card: Uuid, path: &str) -> TestResult {
    if remote.provider == "github" {
        let (run, published): (String, String) = sqlx::query_as("SELECT r.branch,a.published_branch
            FROM factory_run_bindings r JOIN factory_board_run_change_requests a ON a.binding_id=r.id WHERE r.id=$1")
            .bind(remote.binding).fetch_one(pool).await?;
        assert_eq!((run.as_str(), published.as_str()), (RUN_BRANCH, GITHUB_BRANCH));
    }
    let before = card_snapshot(pool, card).await?;
    for (delivery, repository, from, to) in [
        ("foreign-repo", 9902, HEAD, NEXT_HEAD), ("not-current", 9901, OLDER_HEAD, NEXT_HEAD),
    ] {
        deliver_push(app, remote.provider, host, delivery, repository, from, to).await?;
        assert_eq!(card_snapshot(pool, card).await?, before);
    }
    deliver_push(app, remote.provider, host, "current", 9901, HEAD, NEXT_HEAD).await?;
    let advanced = card_snapshot(pool, card).await?;
    assert_eq!(advanced.2, before.2 + 1);
    assert_unreviewed(pool, app, project, card, path).await?;
    for (delivery, from, to) in [("current", HEAD, NEXT_HEAD), ("replayed", HEAD, NEXT_HEAD), ("older", OLDER_HEAD, HEAD)] {
        deliver_push(app, remote.provider, host, delivery, 9901, from, to).await?;
        assert_eq!(card_snapshot(pool, card).await?, advanced);
    }
    assert_unreviewed(pool, app, project, card, path).await?;
    assert_eq!(remote.calls.load(Ordering::SeqCst), 0);
    Ok(())
}

async fn deliver_push(app: &Router, provider: &str, host: &str, delivery: &str, repository: i64,
    before: &str, after: &str) -> TestResult {
    let req = Request::builder().method(Method::POST).header("host", "localhost")
        .header("content-type", "application/json").extension(crate::connection_metadata::loopback());
    let request = if provider == "github" {
        let body = json!({"action":"synchronize","before":before,"after":after,"sender":{"login":"fixture"},
            "repository":{"id":repository,"full_name":"octo/repo"},"installation":{"id":7101},
            "pull_request":{"number":4,"state":"open","base":{"repo":{"id":repository}},
            "head":{"repo":{"id":repository},"ref":GITHUB_BRANCH,"sha":after}}}).to_string();
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, SECRET.as_bytes());
        let digest = ring::hmac::sign(&key, body.as_bytes());
        let hex = digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        req.uri("/web/github/webhook").header("x-github-event", "pull_request").header("x-github-delivery", delivery)
            .header("x-hub-signature-256", format!("sha256={hex}")).body(Body::from(body))?
    } else {
        let body = json!({"object_kind":"merge_request","user":{"id":5,"username":"fixture"},"project":{
            "id":repository,"path_with_namespace":"octo/repo","web_url":format!("http://{host}/octo/repo")},
            "object_attributes":{"iid":4,"action":"update","state":"opened","source_branch":"candidate",
            "source_project_id":repository,"target_project_id":repository,"oldrev":before,"last_commit":{"id":after}}}).to_string();
        req.uri("/web/gitlab/webhook").header("x-gitlab-event", "Merge Request Hook").header("idempotency-key", delivery)
            .header("x-gitlab-token", SECRET).body(Body::from(body))?
    };
    let response = app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::ACCEPTED, "{}", String::from_utf8_lossy(&to_bytes(response.into_body(), 8192).await?));
    Ok(())
}

async fn call(app: &Router, id: Uuid, method: Method, path: &str, body: Value) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app.clone().oneshot(Request::builder().method(method).uri(path)
        .header("content-type", "application/json").header("host", "localhost:4111")
        .header("origin", "http://localhost:4111").header("x-scarlett-project", id.to_string())
        .extension(crate::connection_metadata::loopback())
        .extension(ApiPrincipal::local(vec![id], Some(id))).extension(ProjectScope::new("local", id))
        .body(Body::from(body.to_string()))?).await?;
    let status = response.status();
    Ok((status, serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?))
}

async fn exchange(State(remote): State<Arc<Remote>>, request: Request) -> Response {
    remote.calls.fetch_add(1, Ordering::SeqCst);
    let (parts, body) = request.into_parts();
    let github = remote.provider == "github";
    let auth = if github { parts.headers.get("authorization").is_some_and(|v| v == "Bearer fixture-token") }
        else { parts.headers.get("private-token").is_some_and(|v| v == "fixture-token") };
    if !auth { return StatusCode::UNAUTHORIZED.into_response(); }
    let path = parts.uri.path();
    let pull = if github { "/repositories/9901/pulls/4" } else { "/api/v4/projects/9901/merge_requests/4" };
    let issue = if github { "/repositories/9901/issues/8" } else { "/api/v4/projects/9901/issues/8" };
    let check_status = if matches!(remote.case, Case::FailedCheck) { "failure" } else { "success" };
    let merged = remote.merged.load(Ordering::SeqCst);
    let head = if matches!(remote.case, Case::OutdatedHead) ||
        (matches!(remote.case, Case::MergeRace) && remote.reconciliation_reads.load(Ordering::SeqCst) != 0) {
        NEXT_HEAD
    } else { HEAD };
    let issue_state = |closed| if closed { "closed" } else { if github { "open" } else { "opened" } };
    let issue_response = |closed| json!({"number":8,"iid":8,"project_id":9901,"state":issue_state(closed)});
    let data = if parts.method == Method::GET {
        remote.reads.fetch_add(1, Ordering::SeqCst);
        if path == pull && merged && matches!(remote.case, Case::LostReply)
            && remote.reconciliation_reads.fetch_add(1, Ordering::SeqCst) == 0 {
            return (StatusCode::OK, "not json").into_response();
        }
        if path == pull && github {
            json!({"number":4,"base":{"repo":{"id":9901}},"head":{"ref":GITHUB_BRANCH,"sha":head},"state":if merged {"closed"} else {"open"},"draft":false,"merged":merged,"merge_commit_sha":LANDED})
        } else if path == pull {
            json!({"iid":4,"target_project_id":9901,"source_branch":"candidate","sha":head,"merge_commit_sha":LANDED,"draft":false,"state":if merged {"merged"} else {"opened"},"head_pipeline":{"sha":head,"status":check_status}})
        } else if path == issue { issue_response(remote.closed.load(Ordering::SeqCst)) }
        else if github && path == format!("/repositories/9901/commits/{head}/status") && parts.uri.query() == Some("per_page=1") {
            json!({"state":check_status,"total_count":1})
        } else if github && path == format!("/repositories/9901/commits/{head}/check-runs") && parts.uri.query() == Some("filter=latest&per_page=100") {
            json!({"total_count":1,"check_runs":[{"status":"completed","conclusion":"success"}]})
        } else { return StatusCode::NOT_FOUND.into_response(); }
    } else {
        let Ok(bytes) = to_bytes(body, 8192).await else { return StatusCode::BAD_REQUEST.into_response(); };
        let Ok(sent) = serde_json::from_slice::<Value>(&bytes) else { return StatusCode::BAD_REQUEST.into_response(); };
        if parts.headers.get("idempotency-key").and_then(|value| value.to_str().ok()) != Some(remote.binding.to_string().as_str()) { return StatusCode::BAD_REQUEST.into_response(); }
        if parts.method == Method::PUT && path == format!("{pull}/merge") && matches!(remote.case, Case::MergeRace)
            && sent["sha"] == HEAD {
            remote.reconciliation_reads.fetch_add(1, Ordering::SeqCst);
            return StatusCode::CONFLICT.into_response();
        }
        if parts.method == Method::PUT && path == format!("{pull}/merge") && sent == if github { json!({"sha":head,"merge_method":"merge"}) } else { json!({"sha":head}) } {
            remote.merges.fetch_add(1, Ordering::SeqCst);
            remote.merged.store(true, Ordering::SeqCst);
            if matches!(remote.case, Case::LostReply) { return StatusCode::GATEWAY_TIMEOUT.into_response(); }
            json!({"merged":true,"state":"merged","sha":if github {LANDED} else {head},"merge_commit_sha":LANDED})
        } else if path == issue && merged && (github && parts.method == Method::PATCH && sent == json!({"state":"closed","state_reason":"completed"}) || !github && parts.method == Method::PUT && sent == json!({"state_event":"close"})) {
            remote.closes.fetch_add(1, Ordering::SeqCst);
            remote.closed.store(true, Ordering::SeqCst);
            issue_response(true)
        } else { return StatusCode::BAD_REQUEST.into_response(); }
    };
    Json(data).into_response()
}
