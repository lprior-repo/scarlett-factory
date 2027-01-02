use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HEAD: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";
const PROJECT: &str = "f5000000-0000-4000-8000-000000000001";
const FIRST: &str = "2026-01-01T00:00:00.000Z";
const SECOND: &str = "2026-01-02T00:00:00.000Z";

/// Merge requests by iid as (state, head), and every note with its request.
#[derive(Default)]
struct Forge {
    requests: HashMap<u64, (&'static str, &'static str)>,
    notes: Vec<(u64, String)>,
    push_on_listing: bool,
    calls: usize,
}
type Shared = Arc<Mutex<Forge>>;

struct Lab {
    storage: ProjectReads,
    forge: Shared,
    host: String,
    server: tokio::task::JoinHandle<()>,
    _db: ReplayDb,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn request(
    State(forge): State<Shared>,
    Path((_, iid)): Path<(String, u64)>,
) -> Result<(axum::http::StatusCode, Json<Value>), String> {
    let mut forge = forge.lock().map_err(|e| e.to_string())?;
    forge.calls += 1;
    Ok(match forge.requests.get(&iid) {
        Some((state, sha)) => (
            axum::http::StatusCode::OK,
            Json(json!({"iid": iid, "state": state, "sha": sha})),
        ),
        None => (axum::http::StatusCode::BAD_GATEWAY, Json(json!({}))),
    })
}

async fn notes(State(forge): State<Shared>, Path((_, iid)): Path<(String, u64)>) -> Result<Json<Value>, String> {
    let mut forge = forge.lock().map_err(|e| e.to_string())?;
    forge.calls += 1;
    if forge.push_on_listing {
        forge.requests.insert(iid, ("opened", OTHER));
    }
    let notes: Vec<Value> = forge
        .notes
        .iter()
        .enumerate()
        .filter(|(_, (of, _))| *of == iid)
        .map(|(id, (_, body))| json!({"id": id, "body": body, "system": false, "author": {"username": "scarlett"}}))
        .collect();
    Ok(Json(json!(notes)))
}

async fn create(
    State(forge): State<Shared>,
    Path((_, iid)): Path<(String, u64)>,
    Json(note): Json<Value>,
) -> Result<(axum::http::StatusCode, Json<Value>), String> {
    let body = note["body"].as_str().ok_or("body")?.to_owned();
    let mut forge = forge.lock().map_err(|e| e.to_string())?;
    forge.calls += 1;
    forge.notes.push((iid, body));
    Ok((axum::http::StatusCode::CREATED, Json(json!({}))))
}

async fn update(
    State(forge): State<Shared>,
    Path((_, _, id)): Path<(String, u64, usize)>,
    Json(note): Json<Value>,
) -> Result<Json<Value>, String> {
    let mut forge = forge.lock().map_err(|e| e.to_string())?;
    forge.calls += 1;
    let body = note["body"].as_str().ok_or("missing GitLab note body")?;
    forge.notes.get_mut(id).ok_or_else(|| format!("unknown GitLab note {id}"))?.1 = body.to_owned();
    Ok(Json(json!({})))
}

async fn lab() -> TestResult<Lab> {
    let forge = Shared::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = listener.local_addr()?.to_string();
    let base = "/api/v4/projects/{project}/merge_requests/{iid}";
    let router = Router::new()
        .route(
            "/api/v4/user",
            get(|State(forge): State<Shared>| async move {
                forge.lock().map_err(|e| e.to_string())?.calls += 1;
                Ok::<_, String>(Json(json!({"id": 1, "username": "scarlett"})))
            }),
        )
        .route(base, get(request))
        .route(&format!("{base}/notes"), get(notes).post(create))
        .route(&format!("{base}/notes/{{note}}"), put(update))
        .with_state(Arc::clone(&forge));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.gitlab = Some(Arc::new(crate::units::gitlab::DirectGitLab::new(
        &format!("http://{host}"),
        "fixture",
    )?));
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let mut tx = storage.pool.begin().await?;
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Review fixture',now(),now())")
        .bind(PROJECT).execute(&mut *tx).await?;
    sqlx::query("WITH installation AS (
        INSERT INTO source_control_installations (id,integration_id,org_id,connected_by_user_id,external_id,account_name,account_type,provider_metadata,created_at)
        VALUES (gen_random_uuid(),'gitlab','local','local','direct','Test','GitLab',jsonb_build_object('host',$2::text),now()) RETURNING id),
      repository AS (INSERT INTO source_control_repositories (id,installation_id,external_id,slug,provider_metadata,created_at,updated_at)
        SELECT gen_random_uuid(),id::text,'99','test/review','{}',now(),now() FROM installation RETURNING id),
      connection AS (INSERT INTO factory_project_source_control_connections (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
        SELECT gen_random_uuid(),$1,'gitlab',id::text,'local',now() FROM installation RETURNING id)
      INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at)
      SELECT gen_random_uuid(),connection.id::text,repository.id::text,now(),now() FROM connection CROSS JOIN repository")
        .bind(PROJECT).bind(&host).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Lab {
        storage,
        forge,
        host,
        server,
        _db: db,
    })
}

impl Lab {
    async fn card(&self, iid: u64, verdict: &str, findings: &str) -> TestResult<String> {
        let reference =
            json!({"version": 1, "host": self.host, "projectId": 99, "mergeRequestIid": iid});
        let key = format!(
            "gitlab-pr:{}",
            URL_SAFE_NO_PAD.encode(reference.to_string())
        );
        let pin = SourceControlTarget::capture(&mut *self.storage.pool.acquire().await?, ("local", PROJECT), "gitlab", &self.host, "99").await?.ok_or("missing review target")?;
        let metadata = json!({"reviewVerdict": verdict, "reviewedHeadSha": HEAD, "reviewedAt": FIRST,
            "pullRequestHeadSha": HEAD, "reviewFindings": findings, "reviewCommentTarget":pin, "reviewedPullRequestNumber":iid});
        Ok(sqlx::query_scalar("WITH work AS (INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at)
              VALUES (gen_random_uuid(),'local',$1,'Card',1,now(),now()) RETURNING id),
            origin AS (INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,labels,metadata,role,revision,created_at,updated_at)
              SELECT gen_random_uuid(),'local',$1,id::text,'gitlab','gitlab','pull-request','pull-request:' || $2,'gitlab:pull-request:' || $2,'[]','{}','origin',1,now(),now() FROM work RETURNING work_item_id)
            INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
              SELECT gen_random_uuid(),'local',$1,work_item_id,'review','[\"pr-review\"]','[]','{}',$3::jsonb,1,'local',now(),now(),now() FROM origin RETURNING id::text")
            .bind(PROJECT).bind(key).bind(metadata.to_string()).fetch_one(&self.storage.pool).await?)
    }

    fn request(&self, iid: u64, state: &'static str, head: &'static str) -> Result<(), Box<dyn std::error::Error>> {
        self.forge
            .lock()
            .map_err(|e| e.to_string())?
            .requests
            .insert(iid, (state, head));
        Ok(())
    }

    fn notes(&self) -> Result<Vec<(u64, String)>, Box<dyn std::error::Error>> {
        Ok(self.forge.lock().map_err(|e| e.to_string())?.notes.clone())
    }

    async fn pass(&self) -> u64 {
        let allowed = allowed(Some(&format!(" GitLab:{}/99 ", self.host)));
        pass(&self.storage, &allowed, &mut String::new()).await
    }

    async fn posted(&self, card: &str) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT metadata->>'reviewCommentPosted' FROM factory_board_items WHERE id::text=$1",
        )
        .bind(card)
        .fetch_one(&self.storage.pool)
        .await?)
    }
}

#[tokio::test]
async fn review_comment_is_posted_once_and_rewritten_by_the_next_verdict() -> TestResult {
    let lab = lab().await?;
    lab.request(1, "opened", HEAD)?;
    let card = lab
        .card(1, "request changes", "src/a.rs:4 loses the last page")
        .await?;

    assert_eq!(lab.pass().await, 1);
    assert_eq!(lab.pass().await, 0);
    let notes = lab.notes()?;
    assert_eq!(notes.len(), 1);
    assert!(notes[0].1.contains("changes requested"), "{}", notes[0].1);
    assert!(notes[0].1.contains(HEAD) && notes[0].1.contains("src/a.rs:4 loses the last page"));
    assert_eq!(lab.posted(&card).await?.as_deref(), Some(FIRST));

    lab.request(1, "opened", OTHER)?;
    sqlx::query("UPDATE factory_board_items SET metadata=metadata || $2::jsonb WHERE id::text=$1")
        .bind(&card)
        .bind(json!({"reviewVerdict":"approve","reviewedHeadSha":OTHER,"pullRequestHeadSha":OTHER,"reviewedAt":SECOND}).to_string())
        .execute(&lab.storage.pool)
        .await?;
    assert_eq!(lab.pass().await, 1);
    let notes = lab.notes()?;
    assert_eq!(notes.len(), 1, "the old note is rewritten, not repeated");
    assert!(notes[0].1.contains("approved") && notes[0].1.contains(OTHER));
    assert_eq!(lab.posted(&card).await?.as_deref(), Some(SECOND));
    Ok(())
}

#[tokio::test]
async fn review_comment_waits_for_the_live_head_and_failures_do_not_block_others() -> TestResult {
    let lab = lab().await?;
    lab.request(1, "opened", OTHER)?;
    lab.request(3, "merged", HEAD)?;
    lab.request(4, "opened", HEAD)?;
    let moved = lab.card(1, "approve", "fine").await?;
    let unreachable = lab.card(2, "approve", "fine").await?;
    let merged = lab.card(3, "approve", "fine").await?;
    let open = lab.card(4, "approve", "fine").await?;

    assert_eq!(lab.pass().await, 1);
    assert_eq!(
        lab.notes()?.iter().map(|(iid, _)| *iid).collect::<Vec<_>>(),
        [4]
    );
    assert_eq!(lab.posted(&moved).await?, None);
    assert_eq!(lab.posted(&unreachable).await?, None);
    assert_eq!(lab.posted(&merged).await?, None);
    assert_eq!(lab.posted(&open).await?.as_deref(), Some(FIRST));
    Ok(())
}

#[tokio::test]
async fn review_comment_is_never_posted_to_a_repository_that_is_not_allowed() -> TestResult {
    let lab = lab().await?;
    lab.request(1, "opened", HEAD)?;
    let card = lab.card(1, "approve", "fine").await?;
    for setting in [
        None,
        Some(String::new()),
        Some(format!("gitlab:{}/9", lab.host)),
    ] {
        let allowed = allowed(setting.as_deref());
        assert_eq!(pass(&lab.storage, &allowed, &mut String::new()).await, 0);
    }
    assert!(lab.notes()?.is_empty());
    assert_eq!(lab.posted(&card).await?, None);
    Ok(())
}

#[tokio::test]
async fn review_comment_mark_does_not_cover_a_newer_verdict() -> TestResult {
    let lab = lab().await?;
    let id = lab.card(1, "approve", "fine").await?;
    let card: Unposted = sqlx::query_as(UNPOSTED)
        .bind("")
        .bind(BATCH)
        .fetch_one(&lab.storage.pool)
        .await?;
    sqlx::query("UPDATE factory_board_items SET metadata=metadata || jsonb_build_object('reviewedAt',$2::text) WHERE id::text=$1")
        .bind(&id).bind(SECOND).execute(&lab.storage.pool).await?;
    let target = Target::of(&card, &lab.storage.github_endpoint);
    assert!(!settle(&lab.storage, &card, target.as_ref()).await?);
    assert_eq!(lab.posted(&id).await?, None);
    Ok(())
}

#[test]
fn review_comment_findings_cannot_act_on_the_forge() {
    let text = inert("ok\n  /merge\n/close\nask @alice <!-- scarlett-review -->");
    assert!(
        text.lines().all(|line| !line.trim_start().starts_with('/')),
        "{text}"
    );
    assert!(!text.contains("@alice") && !text.contains(MARKER));
    assert!(text.contains("merge") && text.contains("alice"));
    assert_eq!(
        inert(&"é".repeat(MAX_FINDINGS + 5)).chars().count(),
        MAX_FINDINGS + 1
    );
}

#[test]
fn review_comment_target_reads_github_links_only_from_github() -> TestResult {
    let card = |url: &str| Unposted {
        id: String::new(),
        org: String::from("local"),
        project: String::new(),
        integration: "github".into(),
        external_id: "pull-request:7".into(),
        url: Some(url.into()),
        verdict: "approve".into(),
        head: HEAD.into(),
        reviewed_at: FIRST.into(),
        findings: None,
        pin: None,
        number: None,
    };
    let target = Target::of(&card("https://github.com/o/r/pull/7"), &Default::default());
    assert_eq!(target.ok_or("target")?.repository(), "github:o/r");
    assert_eq!(Target::of(&card("https://evil.example/o/r/pull/7"), &Default::default()), None);
    assert_eq!(Target::of(&card("https://github.com/o/r/issues/7"), &Default::default()), None);
    Ok(())
}

#[tokio::test]
async fn deferred_review_refuses_relinked_repository() -> TestResult {
    let lab = lab().await?;
    lab.request(1, "opened", HEAD)?;
    let card = lab.card(1, "approve", "fine").await?;
    sqlx::query("WITH replacement AS (
            UPDATE factory_project_source_control_connections SET id=gen_random_uuid()
            WHERE factory_project_id=$1 RETURNING id)
        UPDATE factory_project_repositories SET connection_id=replacement.id::text
        FROM replacement WHERE repository_id IN (SELECT id::text FROM source_control_repositories WHERE external_id='99')")
        .bind(PROJECT).execute(&lab.storage.pool).await?;
    assert_eq!(lab.pass().await, 0);
    assert_eq!(lab.forge.lock().map_err(|e| e.to_string())?.calls, 0);
    let failure: Option<String> = sqlx::query_scalar("SELECT metadata->>'reviewCommentFailure' FROM factory_board_items WHERE id::text=$1")
        .bind(&card).fetch_one(&lab.storage.pool).await?;
    assert_eq!(failure.as_deref(), Some(CHANGED));
    Ok(())
}

#[tokio::test]
async fn review_comment_rechecks_after_note_lookup_and_retries_after_reopen() -> TestResult {
    let lab = lab().await?;
    let card = lab.card(1, "approve", "verified").await?;
    lab.request(1, "closed", HEAD)?;
    assert_eq!(lab.pass().await, 0);
    lab.request(1, "opened", HEAD)?;
    lab.forge.lock().map_err(|e| e.to_string())?.push_on_listing = true;
    assert_eq!(lab.pass().await, 0);
    assert!(lab.notes()?.is_empty());
    assert_eq!(lab.posted(&card).await?, None);
    lab.forge.lock().map_err(|e| e.to_string())?.push_on_listing = false;
    lab.request(1, "opened", HEAD)?;
    assert_eq!(lab.pass().await, 1);
    assert_eq!(lab.notes()?.len(), 1);
    assert_eq!(lab.posted(&card).await?.as_deref(), Some(FIRST));
    Ok(())
}
