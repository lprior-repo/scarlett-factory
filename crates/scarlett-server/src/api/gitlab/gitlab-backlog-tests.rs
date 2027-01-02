use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::{Path, Query, State};
use axum::routing::{get, put};
use replay_db_rs::{ReplayDb, ToolPaths};
use tower::ServiceExt as _;

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Listings = Arc<Mutex<HashMap<String, Vec<Value>>>>;

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";
/// The repository ids sort 98 before 99, so the failing one is polled first.
const BROKEN: &str = "98";
const WORKING: &str = "99";

struct Lab {
    storage: ProjectReads,
    listings: Listings,
    notes: Arc<Mutex<Vec<String>>>,
    host: String,
    project: String,
    server: tokio::task::JoinHandle<()>,
    _db: ReplayDb,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn merge_request(iid: u64, sha: &str) -> Value {
    json!({
        "iid": iid, "title": format!("Change {iid}"), "description": "Fixes #4", "state": "opened",
        "draft": false, "sha": sha, "web_url": format!("https://gitlab.example/octo/repo/-/merge_requests/{iid}"),
        "source_branch": format!("feature-{iid}"), "target_branch": "main",
        "source_project_id": 99, "target_project_id": 99,
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z",
        "author": {"id": 5, "username": "alice"}, "labels": ["bug"], "assignees": [], "reviewers": []
    })
}

async fn list(
    State(listings): State<Listings>,
    Path(project): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> (StatusCode, axum::Json<Value>) {
    assert_eq!(query["state"], "opened");
    let size: usize = query["per_page"].parse().unwrap();
    let page: usize = query["page"].parse().unwrap();
    match listings.lock().unwrap().get(&project) {
        Some(all) => {
            let page: Vec<_> = all.iter().skip((page - 1) * size).take(size).collect();
            (StatusCode::OK, axum::Json(json!(page)))
        }
        None => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"message":"broken"})),
        ),
    }
}

async fn one(
    State(listings): State<Listings>,
    Path((project, iid)): Path<(String, u64)>,
) -> axum::Json<Value> {
    let listings = listings.lock().unwrap();
    axum::Json(
        listings[&project]
            .iter()
            .find(|mr| mr["iid"] == iid)
            .unwrap()
            .clone(),
    )
}

fn note_routes(notes: &Arc<Mutex<Vec<String>>>) -> axum::Router<Listings> {
    let base = "/api/v4/projects/{project}/merge_requests/{iid}/notes";
    let (listed, created, updated) = (Arc::clone(notes), Arc::clone(notes), Arc::clone(notes));
    axum::Router::new()
        .route(
            base,
            get(async move || {
                let notes = listed.lock().unwrap();
                axum::Json(notes.iter().enumerate().map(|(id, body)| {
                    json!({"id": id, "body": body, "system": false, "author": {"username": "scarlett"}})
                }).collect::<Value>())
            })
            .post(async move |axum::Json(note): axum::Json<Value>| {
                created.lock().unwrap().push(note["body"].as_str().unwrap().to_owned());
                axum::Json(json!({}))
            }),
        )
        .route(
            &format!("{base}/{{note}}"),
            put(
                async move |Path((_, _, id)): Path<(String, u64, usize)>, axum::Json(note): axum::Json<Value>| {
                    updated.lock().unwrap()[id] = note["body"].as_str().unwrap().to_owned();
                    axum::Json(json!({}))
                },
            ),
        )
}

async fn create_project(storage: &ProjectReads, name: &str) -> TestResult<String> {
    let (_shutdown, shutdown) = tokio::sync::watch::channel(false);
    let app = crate::units::router(
        storage.clone(),
        Arc::default(),
        Arc::default(),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown),
    );
    let created = app
        .oneshot(
            axum::http::Request::post("/web/factory/projects")
                .extension(crate::connection_metadata::loopback())
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(json!({"name":name}).to_string()))?,
        )
        .await?;
    let status = created.status();
    let created: Value = serde_json::from_slice(&to_bytes(created.into_body(), 65_536).await?)?;
    let project = created["project"]["id"]
        .as_str()
        .ok_or_else(|| format!("project id missing: HTTP {status}: {created}"))?
        .to_owned();
    Ok(project)
}

async fn lab() -> TestResult<Lab> {
    let listings: Listings = Arc::default();
    let notes = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = listener.local_addr()?.to_string();
    let router = axum::Router::new()
        .route("/api/v4/projects/{project}/merge_requests", get(list))
        .route("/api/v4/projects/{project}/merge_requests/{iid}", get(one))
        .route(
            "/api/v4/user",
            get(async || axum::Json(json!({"id": 1, "username": "scarlett"}))),
        )
        .merge(note_routes(&notes))
        .with_state(Arc::clone(&listings));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.integrations = &["gitlab"];
    storage.native_features = true;
    storage.gitlab = Some(Arc::new(crate::units::gitlab::DirectGitLab::new(
        &format!("http://{host}"),
        "fixture",
    )?));
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let project = create_project(&storage, "GitLab polling").await?;
    crate::units::intake_init::ensure_schema(&pool)
        .await
        .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    let installation = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO source_control_installations (id,integration_id,org_id,connected_by_user_id,external_id,account_name,account_type,provider_metadata,created_at) VALUES ($1::uuid,'gitlab','local','local','direct','octo','Group',$2::jsonb,now())")
        .bind(&installation).bind(json!({"host":host}).to_string()).execute(&pool).await?;
    let connection = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO factory_project_source_control_connections (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at) VALUES ($1::uuid,$2,'gitlab',$3,'local',now())")
        .bind(&connection).bind(&project).bind(&installation).execute(&pool).await?;
    let mut sources = Vec::new();
    for repository in [BROKEN, WORKING] {
        let source = encode_canonical_source_id(&host, repository);
        let id = |kind: u8| format!("f4{kind}00000-0000-4000-8000-0000000000{repository}");
        sqlx::query("INSERT INTO source_control_repositories (id,installation_id,external_id,slug,provider_metadata,created_at,updated_at) VALUES ($1::uuid,$2,$3,$4,'{}',now(),now())")
            .bind(id(2)).bind(&installation).bind(repository).bind(format!("octo/repo-{repository}")).execute(&pool).await?;
        sqlx::query("INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at) VALUES ($1::uuid,$2,$3,now(),now())")
            .bind(id(4)).bind(&connection).bind(id(2)).execute(&pool).await?;
        sqlx::query("INSERT INTO intake_source_subscriptions (id,org_id,integration_id,source_id,factory_project_id,created_at,updated_at) VALUES ($1::uuid,'local','gitlab',$2,$3,now(),now())")
            .bind(id(5)).bind(&source).bind(&project).execute(&pool).await?;
        sources.push(source);
    }
    sqlx::query("INSERT INTO intake_org_settings (id,org_id,config,created_at,updated_at) VALUES (gen_random_uuid(),'local',$1::jsonb,now(),now()) ON CONFLICT (org_id) DO UPDATE SET config=EXCLUDED.config")
        .bind(json!({"gitlab":{"enabled":true,"sourceIds":sources}}).to_string()).execute(&pool).await?;
    Ok(Lab {
        storage,
        listings,
        notes,
        host,
        project,
        server,
        _db: db,
    })
}

fn at_working_repository() -> Cursor {
    Cursor {
        repository: format!("f4200000-0000-4000-8000-0000000000{WORKING}"),
        page: 1,
        ..Cursor::default()
    }
}

impl Lab {
    fn serve(&self, mrs: Vec<Value>) {
        self.listings.lock().unwrap().insert(WORKING.into(), mrs);
    }

    /// One poll of the working repository, starting right at it.
    async fn poll(&self) -> TestResult<Vec<ParsedGitLabWebhook>> {
        let mut cursor = at_working_repository();
        Ok(page(&self.storage, &mut cursor)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|delivery| delivery.event)
            .collect())
    }

    async fn card(&self, iid: u64, metadata: Value) -> TestResult {
        let event = opened(&merge_request(iid, OLD), &self.host, 99, "octo/repo-99").unwrap();
        let (key, _) = gitlab_mr_target(&event, &self.host).unwrap();
        sqlx::query("WITH work AS (INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at)
              VALUES (gen_random_uuid(),'local',$1,'Card',1,now(),now()) RETURNING id),
            origin AS (INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,labels,metadata,role,revision,created_at,updated_at)
              SELECT gen_random_uuid(),'local',$1,id::text,'gitlab','gitlab','pull-request','pull-request:' || $2,'gitlab:pull-request:' || $2,'[]','{}','origin',1,now(),now() FROM work RETURNING work_item_id)
            INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
              SELECT gen_random_uuid(),'local',$1,work_item_id,'work','[\"intake\"]','[]','{}',$3::jsonb,1,'local',now(),now(),now() FROM origin")
            .bind(&self.project).bind(key).bind(metadata.to_string()).execute(&self.storage.pool).await?;
        Ok(())
    }
}

#[tokio::test]
async fn gitlab_backlog_sends_new_changed_and_unknown_heads_only() -> TestResult {
    let lab = lab().await?;
    let mut draft = merge_request(3, NEW);
    draft["draft"] = json!(true);
    lab.serve(vec![
        merge_request(1, NEW),
        merge_request(2, NEW),
        draft,
        merge_request(4, NEW),
        merge_request(5, NEW),
    ]);
    lab.card(2, json!({"pullRequestHeadSha": NEW.to_uppercase()}))
        .await?;
    lab.card(4, json!({"pullRequestHeadSha": OLD})).await?;
    lab.card(5, json!({})).await?;

    let sent: Vec<_> = lab
        .poll()
        .await?
        .into_iter()
        .map(|event| {
            let mr = &event.payload["object_attributes"];
            (
                mr["iid"].as_u64().unwrap(),
                mr["action"].as_str().unwrap().to_owned(),
                mr["oldrev"].as_str().map(str::to_owned),
                event.delivery_id.clone(),
            )
        })
        .collect();
    assert_eq!(
        sent,
        [
            (
                1,
                "open".into(),
                None,
                format!("backlog:99:1:{NEW}:2026-01-02T00:00:00Z")
            ),
            (
                4,
                "update".into(),
                Some(OLD.into()),
                format!("backlog:99:4:{NEW}:2026-01-02T00:00:00Z")
            ),
            (
                5,
                "update".into(),
                None,
                format!("backlog:99:5:{NEW}:2026-01-02T00:00:00Z")
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_marks_a_draft_ready_at_the_same_head_as_an_update() -> TestResult {
    let lab = lab().await?;
    lab.card(7, json!({"pullRequestHeadSha": NEW, "draft": true}))
        .await?;
    lab.serve(vec![merge_request(7, NEW)]);

    let events = lab.poll().await?;
    let [event] = events.as_slice() else {
        panic!("a ready merge request needs an update event");
    };
    let attributes = &event.payload["object_attributes"];
    assert_eq!(attributes["action"], "update");
    assert_eq!(attributes["draft"], false);
    assert!(attributes.get("oldrev").is_none());
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_event_is_read_by_the_webhook_intake() -> TestResult {
    let lab = lab().await?;
    lab.serve(vec![merge_request(1, NEW)]);
    let events = lab.poll().await?;
    let [event] = events.as_slice() else {
        return Err(format!("expected one event, got {}", events.len()).into());
    };
    let (host, repository, username) = gitlab_repository(event).ok_or("event not recognised")?;
    assert_eq!(
        (host.as_str(), repository.as_str(), username),
        (lab.host.as_str(), WORKING, "alice")
    );
    let arrival = untrusted_arrival(event, &host, username, "identity").ok_or("no arrival")?;
    assert_eq!(arrival["source"], "gitlab-pr");
    assert_eq!(arrival["metadata"]["author"], "alice");
    assert_eq!(arrival["metadata"]["headBranch"], "feature-1");
    assert_eq!(arrival["metadata"]["baseBranch"], "main");
    assert_eq!(arrival["metadata"]["labels"], json!(["bug"]));
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_continues_past_a_failing_repository_and_reads_every_page() -> TestResult {
    let lab = lab().await?;
    lab.serve((1..=31).map(|iid| merge_request(iid, NEW)).collect());
    let mut cursor = Cursor::default();
    assert!(page(&lab.storage, &mut cursor).await.is_err());
    let mut sizes = Vec::new();
    for _ in 0..3 {
        sizes.push(
            page(&lab.storage, &mut cursor)
                .await
                .map_err(|error| error.to_string())?
                .len(),
        );
    }
    assert_eq!(sizes, [30, 1, 0]);
    assert!(cursor.repository.is_empty(), "the next round starts over");
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_leaves_a_disabled_source_alone() -> TestResult {
    let lab = lab().await?;
    lab.serve(vec![merge_request(1, NEW)]);
    sqlx::query("UPDATE intake_org_settings SET config=jsonb_set(config::jsonb,'{gitlab,enabled}','false') WHERE org_id='local'")
        .execute(&lab.storage.pool)
        .await?;
    assert!(lab.poll().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_sends_the_same_merge_request_state_only_once() -> TestResult {
    let lab = lab().await?;
    // Without a review phase intake ignores merge requests and files no card.
    sqlx::query("DELETE FROM board_phases WHERE phase_key='pr-review'")
        .execute(&lab.storage.pool)
        .await?;
    lab.serve(vec![merge_request(1, NEW)]);
    let feed: Arc<Feed> = Arc::default();
    let mut cursor = at_working_repository();
    let round = async |cursor: &mut Cursor| {
        cursor.repository = at_working_repository().repository;
        cursor.page = 1;
        poll(&lab.storage, &feed, cursor).await;
        cursor.handled.clone()
    };
    let first = round(&mut cursor).await;
    assert_eq!(first.len(), 1);
    assert_eq!(round(&mut cursor).await, first, "it was sent again");

    let mut edited = merge_request(1, NEW);
    edited["updated_at"] = json!("2026-01-03T00:00:00Z");
    lab.serve(vec![edited]);
    assert_eq!(round(&mut cursor).await.len(), 2, "an edit is sent at once");
    Ok(())
}

/// The card a poll files must carry what the later steps look up: the target
/// branch the review diffs against and the merge request its verdict goes to.
#[tokio::test]
async fn gitlab_backlog_card_is_reviewed_and_commented_through_a_second_push() -> TestResult {
    use crate::units::{review_comments, turn_review};

    let lab = lab().await?;
    let pool = &lab.storage.pool;
    let feed: Arc<Feed> = Arc::default();
    let allowed = [format!("gitlab:{}/{WORKING}", lab.host)];
    let mut cursor = Cursor::default();
    for (day, head, target, verdict, shown) in [
        (2, OLD, "main", "request changes", "changes requested"),
        (3, NEW, "release/2", "approve", "approved"),
    ] {
        let mut mr = merge_request(7, head);
        mr["description"] = json!("Closes #12, see also #13");
        mr["target_branch"] = json!(target);
        mr["updated_at"] = json!(format!("2026-01-0{day}T00:00:00Z"));
        lab.serve(vec![mr]);
        cursor.repository = at_working_repository().repository;
        assert_eq!(poll(&lab.storage, &feed, &mut cursor).await, 1);

        let (card, recorded): (String, String) = sqlx::query_as(
            "SELECT id::text, metadata->>'pullRequestHeadSha' FROM factory_board_items
             WHERE factory_project_id=$1",
        )
        .bind(&lab.project)
        .fetch_one(pool)
        .await?;
        assert_eq!(recorded, head);
        let base =
            turn_review::merge_request_base_branch(pool, "local", &lab.project, &card).await?;
        assert_eq!(base.as_deref(), Some(target));

        let pin = scarlett_runtime::pg::source_control_target::SourceControlTarget::capture(
            &mut *pool.acquire().await?, ("local", &lab.project), "gitlab", &lab.host, WORKING,
        ).await?.ok_or("missing review target")?;
        sqlx::query(
            "UPDATE factory_board_items SET metadata=metadata || $2::jsonb WHERE id::text=$1",
        )
        .bind(&card)
        .bind(
            json!({"reviewVerdict": verdict, "reviewedHeadSha": head,
                "reviewedAt": format!("2026-01-0{day}T01:00:00.000Z"), "reviewFindings": "checked",
                "reviewCommentTarget":pin, "reviewedPullRequestNumber":1})
            .to_string(),
        )
        .execute(pool)
        .await?;
        let posted =
            review_comments::pass(&lab.storage, &allowed, &mut String::new()).await;
        assert_eq!(posted, 1);
        let notes = lab.notes.lock().unwrap().clone();
        assert_eq!(notes.len(), 1, "one note per merge request: {notes:?}");
        assert!(
            notes[0].contains(shown) && notes[0].contains(head),
            "{}",
            notes[0]
        );
    }
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_repairs_missing_and_failed_reviews_once_per_head() -> TestResult {
    let lab = lab().await?;
    let pool = &lab.storage.pool;
    let feed: Arc<Feed> = Arc::default();
    lab.serve(vec![merge_request(7, NEW)]);
    lab.card(7, json!({"pullRequestHeadSha": NEW, "authorTrusted":true}))
        .await?;
    sqlx::query("UPDATE board_phases SET auto_start=true WHERE phase_key='pr-review'")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE factory_board_items SET stages='[\"pr-review\"]'")
        .execute(pool)
        .await?;
    let round = async || poll(&lab.storage, &feed, &mut at_working_repository()).await;
    assert_eq!(round().await, 1, "missing start");
    assert_eq!(round().await, 0, "already pending");
    let mut push = merge_request(7, OLD);
    push["updated_at"] = json!("2026-01-03T00:00:00Z");
    lab.serve(vec![push.clone()]);
    assert_eq!(round().await, 1, "record a push while pending");
    for status in ["proposed", "dismissed", "succeeded", "failed"] {
        sqlx::query(
            "UPDATE factory_deferred_decisions SET status=$1 WHERE decision->>'role'='review'",
        )
        .bind(status)
        .execute(pool)
        .await?;
        assert_eq!(round().await, u64::from(status == "failed"), "{status}");
    }
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM factory_deferred_decisions WHERE decision->>'role'='review' ORDER BY status")
        .fetch_all(pool).await?;
    assert_eq!(statuses, ["failed", "pending"]);
    sqlx::query("UPDATE factory_deferred_decisions SET status='failed'")
        .execute(pool)
        .await?;
    push["updated_at"] = json!("2026-01-04T00:00:00Z");
    lab.serve(vec![push]);
    assert_eq!(round().await, 0, "edits and restarts must not loop");
    Ok(())
}

#[tokio::test]
async fn gitlab_backlog_a_current_card_does_not_hide_a_missing_project() -> TestResult {
    let lab = lab().await?;
    let pool = &lab.storage.pool;
    let feed: Arc<Feed> = Arc::default();
    lab.serve(vec![merge_request(7, NEW)]);
    let mut cursor = at_working_repository();
    assert_eq!(poll(&lab.storage, &feed, &mut cursor).await, 1);
    let second = create_project(&lab.storage, "Another subscriber").await?;
    let repo = at_working_repository().repository;
    sqlx::query("WITH linked AS (
         INSERT INTO factory_project_source_control_connections (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
         SELECT gen_random_uuid(),$1,'gitlab',installation_id,'local',now() FROM source_control_repositories WHERE id::text=$2 RETURNING id)
         INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at)
         SELECT gen_random_uuid(),id::text,$2,now(),now() FROM linked")
        .bind(&second).bind(&repo).execute(pool).await?;
    sqlx::query("INSERT INTO intake_source_subscriptions (id,org_id,integration_id,source_id,factory_project_id,created_at,updated_at) VALUES (gen_random_uuid(),'local','gitlab',$1,$2,now(),now())")
        .bind(encode_canonical_source_id(&lab.host, WORKING)).bind(&second).execute(pool).await?;
    cursor.repository = repo;
    assert_eq!(poll(&lab.storage, &feed, &mut cursor).await, 1);
    let projects: Vec<String> = sqlx::query_scalar("SELECT factory_project_id FROM factory_board_items WHERE metadata->>'pullRequestHeadSha'=$1").bind(NEW).fetch_all(pool).await?;
    assert_eq!(projects.len(), 2);
    assert!(projects.contains(&lab.project) && projects.contains(&second));
    assert_eq!(
        poll(&lab.storage, &feed, &mut at_working_repository()).await,
        0
    );
    Ok(())
}
