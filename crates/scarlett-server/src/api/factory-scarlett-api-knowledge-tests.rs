use super::Original;
use super::factory_scarlett_api_agent_controller::test_support::storage_at;
use super::factory_scarlett_api_knowledge::handle;
use axum::{Extension, Router, body::Body, http::Request as AxumRequest};
use http_body_util::BodyExt;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    _db: ReplayDb,
    pool: PgPool,
    router: Router,
    project: String,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    sqlx::raw_sql("CREATE TABLE factory_projects (id uuid PRIMARY KEY, org_id text NOT NULL)")
        .execute(&pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0210-knowledge.sql"))
        .execute(&pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0490-knowledge.sql"))
        .execute(&pool)
        .await?;
    let project = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO factory_projects (id,org_id) VALUES ($1,'local')")
        .bind(uuid::Uuid::parse_str(&project)?)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_knowledge_instances (org_id,project_id,knowledge_key,id) VALUES ('local',$1,'main','kb')")
        .bind(&project)
        .execute(&pool)
        .await?;
    let router = Router::<Original>::new()
        .route("/api/knowledge", axum::routing::any(handle))
        .route("/api/knowledge/{*path}", axum::routing::any(handle))
        .layer(Extension(storage_at(&db.url())))
        .with_state(Original::Disabled);
    Ok(Fixture {
        _db: db,
        pool,
        router,
        project,
    })
}

async fn page(
    fixture: &Fixture,
    id: &str,
    parent: Option<&str>,
    scope: &str,
    name: &str,
) -> TestResult {
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,parent_id,is_scope,name,position) VALUES ('local',$1,'main',$2,$3,$4,FALSE,$5,'10')")
        .bind(&fixture.project)
        .bind(id)
        .bind(scope)
        .bind(parent)
        .bind(name)
        .execute(&fixture.pool)
        .await?;
    Ok(())
}

async fn scope(fixture: &Fixture, id: &str, parent: Option<&str>, name: &str) -> TestResult {
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,parent_id,is_scope,name,position) VALUES ('local',$1,'main',$2,$2,$3,TRUE,$4,'10')")
        .bind(&fixture.project)
        .bind(id)
        .bind(parent)
        .bind(name)
        .execute(&fixture.pool)
        .await?;
    Ok(())
}

async fn request(fixture: &Fixture, uri: &str) -> TestResult<(u16, Value)> {
    let request = AxumRequest::builder()
        .uri(uri)
        .header("Host", "localhost")
        .header("Origin", "http://localhost")
        .header("X-Scarlett-Project", &fixture.project)
        .body(Body::empty())?;
    let response = fixture.router.clone().oneshot(request).await?;
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, body))
}

async fn sequence_walk(fixture: &Fixture, path: &str) -> TestResult<Vec<Value>> {
    let mut items = Vec::new();
    let mut cursor = String::new();
    for _ in 0..8 {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(fixture, &format!("{path}{suffix}")).await?;
        assert_eq!(status, 200);
        let page = body["items"].as_array().unwrap();
        if page.is_empty() {
            break;
        }
        let next = body["nextCursor"].as_str().map(str::to_owned);
        for item in page {
            items.push(json!({
                "id":item["id"].clone(),
                "occurredAt":item["occurredAt"].clone(),
                "nextCursor":next.clone()
            }));
        }
        match next {
            Some(next) => cursor = next,
            None => break,
        }
    }
    Ok(items)
}

fn walk_ids(items: &[Value]) -> Vec<&str> {
    items
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect()
}

fn names(body: &Value) -> Vec<&str> {
    body["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|page| page["name"].as_str())
        .collect()
}

#[tokio::test]
async fn knowledge_instances_are_tenant_scoped() -> TestResult {
    let fixture = fixture().await?;
    let (status, body) = request(&fixture, "/api/knowledge").await?;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"instances":[{"key":"main","id":"kb"}]}));
    let other = AxumRequest::builder()
        .uri("/api/knowledge/main/tree")
        .header("Host", "localhost")
        .header("Origin", "http://localhost")
        .header("X-Scarlett-Project", "other")
        .body(Body::empty())?;
    let response = fixture.router.clone().oneshot(other).await?;
    assert_eq!(response.status().as_u16(), 404);
    let missing = AxumRequest::builder()
        .uri("/api/knowledge")
        .header("Host", "localhost")
        .header("Origin", "http://localhost")
        .body(Body::empty())?;
    let response = fixture.router.clone().oneshot(missing).await?;
    assert_eq!(response.status().as_u16(), 400);
    Ok(())
}

#[tokio::test]
async fn knowledge_tree_and_page_expose_hierarchy() -> TestResult {
    let fixture = fixture().await?;
    scope(&fixture, "support", None, "Support").await?;
    page(&fixture, "refunds", Some("support"), "support", "Refunds").await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/tree?parentId=support").await?;
    assert_eq!(status, 200);
    assert_eq!(names(&body), vec!["Refunds"]);
    assert_eq!(body["pages"][0]["childCount"], 0);
    let (status, body) = request(&fixture, "/api/knowledge/main/pages/refunds").await?;
    assert_eq!(status, 200);
    assert_eq!(body["page"]["name"], "Refunds");
    assert_eq!(body["page"]["scopeId"], "support");
    let (status, body) = request(&fixture, "/api/knowledge/main/pages/missing").await?;
    assert_eq!(status, 404);
    assert_eq!(body["error"], "Knowledge page not found");
    Ok(())
}

#[tokio::test]
async fn knowledge_links_and_graph_follow_readable_pages() -> TestResult {
    let fixture = fixture().await?;
    scope(&fixture, "support", None, "Support").await?;
    page(&fixture, "refunds", Some("support"), "support", "Refunds").await?;
    page(&fixture, "roadmap", Some("refunds"), "support", "Roadmap").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,mentions) VALUES ('local',$1,'main','n1','refunds',ARRAY['roadmap','missing'])")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pins (org_id,project_id,instance_key,id,page_id,kind) VALUES ('local',$1,'main','pin1','roadmap','page')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_links (org_id,project_id,instance_key,source_page_id,kind,to_page_id,count) VALUES ('local',$1,'main','refunds','body','roadmap',2)")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/refunds/links?direction=out",
    )
    .await?;
    assert_eq!(status, 200);
    let edges = body["edges"].as_array().unwrap();
    let body_edge = edges.iter().find(|edge| edge["kind"] == "body").unwrap();
    assert_eq!(body_edge["count"], 2);
    assert_eq!(body_edge["fromPageId"], "refunds");
    assert_eq!(body_edge["toPageId"], "roadmap");
    assert_eq!(edges.len(), 2);
    assert!(edges.iter().any(|edge| edge["kind"] == "note"
        && edge["fromPageId"] == "refunds"
        && edge["toPageId"] == "roadmap"
        && edge["count"] == 1));
    let (_, counts) = request(
        &fixture,
        "/api/knowledge/main/link-counts?pageId=refunds&pageId=roadmap&pageId=missing",
    )
    .await?;
    assert_eq!(counts["counts"]["refunds"]["out"], 1);
    assert_eq!(counts["counts"]["roadmap"]["in"], 1);
    assert_eq!(counts["counts"]["missing"], json!({"in":0,"out":0}));
    let (status, body) = request(&fixture, "/api/knowledge/main/graph?rootId=support").await?;
    assert_eq!(status, 200);
    assert_eq!(body["pinnedIds"], json!(["roadmap"]));
    assert!(
        body["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["kind"] == "mention" && edge["target"] == "roadmap")
    );
    assert!(
        !body["outsideIds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == "missing")
    );
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/graph?rootId=support&maxPages=2",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["truncated"], true);
    assert!(body["pages"].as_array().unwrap().len() <= 3);
    let (status, _) = request(&fixture, "/api/knowledge/main/graph?rootId=missing").await?;
    assert_eq!(status, 404);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_paginates_and_validates_cursor() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','channel','timeline')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    for (id, at) in [
        ("m1", "2026-01-01T00:00:00Z"),
        ("m2", "2026-01-02T00:00:00Z"),
        ("m3", "2026-01-03T00:00:00Z"),
        ("m4", "2026-01-04T00:00:00Z"),
    ] {
        sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main',$2,'channel',$2,$3)")
            .bind(&fixture.project).bind(id).bind(at).execute(&fixture.pool).await?;
    }
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=3",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["m4", "m3", "m2"]
    );
    let cursor = body["nextCursor"].as_str().unwrap();
    let (status, body) = request(
        &fixture,
        &format!("/api/knowledge/main/pages/channel/sequence?limit=3&cursor={cursor}"),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["nextCursor"], Value::Null);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?itemId=m2",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "m2");
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?itemId=m2&limit=1",
    )
    .await?;
    assert_eq!(status, 400);
    assert_eq!(body["issues"][0]["field"], "root");
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?cursor=bad",
    )
    .await?;
    assert_eq!(status, 400);
    assert_eq!(body["error"], "Invalid sequence cursor");
    Ok(())
}

#[tokio::test]
async fn knowledge_item_links_split_limits_and_summarize_returned_edges() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    page(&fixture, "refunds", None, "channel", "Refunds").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id) VALUES ('local',$1,'main','channel')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    for id in ["m1", "m2", "m3"] {
        sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at,title,type) VALUES ('local',$1,'main',$2,'channel',$2,now(),$2,'deploy')")
            .bind(&fixture.project).bind(id).execute(&fixture.pool).await?;
    }
    sqlx::query("INSERT INTO scarlett_knowledge_links (org_id,project_id,instance_key,source_page_id,source_item_id,kind,to_page_id) VALUES ('local',$1,'main','channel','m1','body','refunds'),('local',$1,'main','refunds',NULL,'body','channel')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("UPDATE scarlett_knowledge_links SET to_item_id='m1' WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND source_page_id='refunds'")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/item-links?itemId=m1&itemId=m3&limit=2",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    assert_eq!(body["items"][0]["itemId"], "m1");
    assert_eq!(
        body["items"][0]["out"]["edges"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        body["items"][0]["out"]["edges"][0]["to"]["pageId"],
        "refunds"
    );
    assert_eq!(body["items"][0]["out"]["more"], false);
    assert_eq!(body["items"][0]["in"]["edges"].as_array().unwrap().len(), 1);
    assert_eq!(
        body["items"][0]["in"]["edges"][0]["from"]["pageId"],
        "refunds"
    );
    assert_eq!(body["items"][0]["in"]["more"], false);
    assert_eq!(body["pages"].as_array().unwrap().len(), 1);
    assert_eq!(body["pages"][0]["id"], "refunds");
    let (status, _) = request(&fixture, "/api/knowledge/main/pages/channel/item-links").await?;
    assert_eq!(status, 400);
    let (status, _) = request(
        &fixture,
        "/api/knowledge/main/pages/refunds/item-links?itemId=m1",
    )
    .await?;
    assert_eq!(status, 404);
    Ok(())
}

#[tokio::test]
async fn knowledge_item_links_skip_requested_item_ends() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    page(&fixture, "refunds", None, "channel", "Refunds").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id) VALUES ('local',$1,'main','channel')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    for id in ["m1", "m2", "m3"] {
        sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at,title,type) VALUES ('local',$1,'main',$2,'channel',$2,now(),$2,'deploy')")
            .bind(&fixture.project).bind(id).execute(&fixture.pool).await?;
    }
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at,title,type) VALUES ('local',$1,'main','r1','refunds','r1',now(),'Refund','ticket')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_links (org_id,project_id,instance_key,source_page_id,source_item_id,kind,to_page_id,to_item_id) VALUES ('local',$1,'main','channel','m1','body','channel','m1'),('local',$1,'main','channel','m1','body','channel','m2'),('local',$1,'main','channel','m1','body','channel','m3'),('local',$1,'main','channel','m1','body','refunds','r1')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/item-links?itemId=m1&itemId=m2",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        body["items"][0]["out"]["edges"].as_array().unwrap().len(),
        4
    );
    assert_eq!(
        body["endItems"],
        json!([
            {"pageId":"channel","itemId":"m3","title":"m3","type":"deploy"},
            {"pageId":"refunds","itemId":"r1","title":"Refund","type":"ticket"}
        ])
    );
    Ok(())
}

#[tokio::test]
async fn knowledge_events_begin_live_and_filter_unknown_pages() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "refunds", None, "refunds", "Refunds").await?;
    let request = AxumRequest::builder()
        .uri("/api/knowledge/main/events")
        .header("Host", "localhost")
        .header("Origin", "http://localhost")
        .header("X-Scarlett-Project", &fixture.project)
        .body(Body::empty())?;
    let response = fixture.router.clone().oneshot(request).await?;
    assert_eq!(response.status().as_u16(), 200);
    let mut body = response.into_body();
    let first = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await?
        .ok_or("stream ended before connected frame")??;
    let text = String::from_utf8(
        first
            .into_data()
            .map_err(|_| "connected frame was not data")?
            .to_vec(),
    )?;
    assert!(text.contains(": connected"), "{text}");
    sqlx::query("INSERT INTO scarlett_knowledge_changes (org_id,project_id,instance_key,kind,op,page_id) VALUES ('local',$1,'main','page','create','refunds'),('local',$1,'main','page','update','missing')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let second = tokio::time::timeout(std::time::Duration::from_secs(3), body.frame())
        .await?
        .ok_or("stream ended before event frame")??;
    let text = String::from_utf8(
        second
            .into_data()
            .map_err(|_| "event frame was not data")?
            .to_vec(),
    )?;
    let payload: Value = serde_json::from_str(text.trim().trim_start_matches("data: "))?;
    assert_eq!(payload["kind"], "page");
    assert_eq!(payload["pageId"], "refunds");
    Ok(())
}

fn result_ids(body: &Value) -> Vec<&str> {
    body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|result| result["page"]["id"].as_str())
        .collect()
}

#[tokio::test]
async fn knowledge_search_reads_past_scan_window_and_skips_deleted() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,name,position) SELECT 'local',$1,'main','filler-'||lpad(g::text,5,'0'),'filler-'||lpad(g::text,5,'0'),FALSE,'plain '||g,'10' FROM generate_series(1,5000) AS g")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,name,position,deleted_at) VALUES ('local',$1,'main','zzz-needle','zzz-needle',FALSE,'needle','10',NULL),('local',$1,'main','zzz-other','zzz-elsewhere',FALSE,'needle','10',NULL),('local',$1,'main','zzz-gone','zzz-gone',FALSE,'needle two','10',now())")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/search?q=needle").await?;
    assert_eq!(status, 200);
    let ids = result_ids(&body);
    assert!(ids.contains(&"zzz-needle"), "{ids:?}");
    assert!(!ids.contains(&"zzz-gone"), "{ids:?}");
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/search?q=needle&scopeId=zzz-needle",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(result_ids(&body), vec!["zzz-needle"]);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_search_filters_live_typed_items() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','channel','timeline')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at,title,type,deleted_at) VALUES ('local',$1,'main','m1','channel','m1','2026-01-01T00:00:00Z','deploy needle','deploy',NULL),('local',$1,'main','m2','channel','m2','2026-01-02T00:00:00Z','needle note',NULL,NULL),('local',$1,'main','m3','channel','m3','2026-01-03T00:00:00Z','needle gone','deploy',now()),('local',$1,'main','m4','channel','m4','2026-01-04T00:00:00Z','unrelated','deploy',NULL)")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?q=needle",
    )
    .await?;
    assert_eq!(status, 200);
    let ids = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["m2", "m1"]);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?q=needle&type=deploy",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["id"], "m1");
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?q=needle&untyped=true",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["id"], "m2");
    Ok(())
}

#[tokio::test]
async fn knowledge_search_canonical_name_gets_tier_zero() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,name,body,updated_at) VALUES ('local',$1,'main','aa-x','aa-x',FALSE,'Other','refund ticket','2026-01-01T00:00:00Z'),('local',$1,'main','zz-w','zz-w',FALSE,'Ｒｅｆｕｎｄ ticket','refund ticket','2026-01-01T00:00:00Z')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/search?q=refund%20ticket&limit=1",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(result_ids(&body), vec!["zz-w"]);
    Ok(())
}

#[tokio::test]
async fn knowledge_search_full_width_phrase_does_not_match_canonical_name() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,name) VALUES ('local',$1,'main','aa-m','aa-m',FALSE,'Refund ticket'),('local',$1,'main','zz-w','zz-w',FALSE,'ticket Ｒｅｆｕｎｄ')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/search?q=%EF%BC%B2%EF%BD%85%EF%BD%86%EF%BD%95%EF%BD%8E%EF%BD%84%20ticket",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(result_ids(&body), vec!["zz-w", "aa-m"]);
    Ok(())
}

#[tokio::test]
async fn knowledge_graph_note_order_follows_walk_not_ids() -> TestResult {
    let fixture = fixture().await?;
    scope(&fixture, "root", None, "Root").await?;
    page(&fixture, "zzz", Some("root"), "root", "Zed").await?;
    page(&fixture, "aaa", Some("zzz"), "zzz", "Ay").await?;
    page(&fixture, "target-a", None, "root", "Target A").await?;
    page(&fixture, "target-z", None, "root", "Target Z").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,text,mentions) VALUES ('local',$1,'main','n-z1','zzz','zed note',ARRAY['target-z']),('local',$1,'main','n-a1','aaa','ay note',ARRAY['target-a'])")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/graph?rootId=root").await?;
    assert_eq!(status, 200);
    assert_eq!(body["outsideIds"], json!(["target-z", "target-a"]));
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_cursor_walks_nulls_and_ties_both_directions() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','channel','timeline')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','n1','channel','n1',NULL),('local',$1,'main','n2','channel','n2',NULL),('local',$1,'main','n3','channel','n3',NULL),('local',$1,'main','m1','channel','m1','2026-01-01T00:00:00Z'),('local',$1,'main','m2','channel','m2','2026-01-02T00:00:00Z'),('local',$1,'main','m3','channel','m3','2026-01-03T00:00:00Z'),('local',$1,'main','m4','channel','m4','2026-01-04T00:00:00Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(
            &fixture,
            &format!("/api/knowledge/main/pages/channel/sequence?limit=2&order=asc{suffix}"),
        )
        .await?;
        assert_eq!(status, 200);
        for item in body["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().to_owned());
        }
        match body["nextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(seen, vec!["m1", "m2", "m3", "m4", "n1", "n2", "n3"]);
    seen.clear();
    let mut cursor = String::new();
    loop {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(
            &fixture,
            &format!("/api/knowledge/main/pages/channel/sequence?limit=2&order=desc{suffix}"),
        )
        .await?;
        assert_eq!(status, 200);
        for item in body["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().to_owned());
        }
        match body["nextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(seen, vec!["n3", "n2", "n1", "m4", "m3", "m2", "m1"]);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_position_cursor_walks_nulls_and_ties() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "board", None, "board", "Board").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','board','position')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,position) VALUES ('local',$1,'main','p1','board','p1','a'),('local',$1,'main','p2','board','p2','a'),('local',$1,'main','p3','board','p3','b'),('local',$1,'main','p4','board','p4',NULL),('local',$1,'main','p5','board','p5',NULL),('local',$1,'main','p6','board','p6',NULL)")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(
            &fixture,
            &format!("/api/knowledge/main/pages/board/sequence?limit=2&order=asc{suffix}"),
        )
        .await?;
        assert_eq!(status, 200);
        for item in body["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().to_owned());
        }
        match body["nextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(seen, vec!["p1", "p2", "p3", "p4", "p5", "p6"]);
    seen.clear();
    let mut cursor = String::new();
    loop {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(
            &fixture,
            &format!("/api/knowledge/main/pages/board/sequence?limit=2&order=desc{suffix}"),
        )
        .await?;
        assert_eq!(status, 200);
        for item in body["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().to_owned());
        }
        match body["nextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(seen, vec!["p6", "p5", "p4", "p3", "p2", "p1"]);
    Ok(())
}

#[tokio::test]
async fn knowledge_graph_bounds_walk_and_skips_deleted_children() -> TestResult {
    let fixture = fixture().await?;
    scope(&fixture, "support", None, "Support").await?;
    page(&fixture, "a1", Some("support"), "support", "A1").await?;
    page(&fixture, "a2", Some("support"), "support", "A2").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,parent_id,is_scope,name,position,deleted_at) VALUES ('local',$1,'main','a3','support','support',FALSE,'A3','10',now())")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,mentions) VALUES ('local',$1,'main','n1','a1',ARRAY['a3'])")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/graph?rootId=support&maxPages=2",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["truncated"], true);
    let ids = body["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| page["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["support", "a1"]);
    assert!(body["outsideIds"].as_array().unwrap().is_empty());
    let (status, body) = request(&fixture, "/api/knowledge/main/graph?rootId=support").await?;
    assert_eq!(status, 200);
    assert_eq!(body["truncated"], false);
    let ids = body["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| page["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["support", "a1", "a2"]);
    assert!(body["outsideIds"].as_array().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn knowledge_search_normalizes_name_before_collapsing_whitespace() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,name,updated_at) VALUES ('local',$1,'main','aa-x','aa-x',FALSE,'Ticket refund','2026-01-01T00:00:00Z'),('local',$1,'main','zz-w','zz-w',FALSE,E'\\u00a0Refund\\u3000\\u3000ticket\\u00a0','2026-01-01T00:00:00Z')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/search?q=refund%20ticket&limit=2",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(result_ids(&body), vec!["zz-w", "aa-x"]);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_cursor_round_trips_sub_millisecond_ties() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','channel','timeline')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','s1','channel','s1','2026-01-01T00:00:00.000100Z'),('local',$1,'main','s2','channel','s2','2026-01-01T00:00:00.000900Z'),('local',$1,'main','s3','channel','s3','2026-01-01T00:00:00.001000Z')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let mut seen = Vec::new();
    let mut cursor = String::new();
    for _ in 0..5 {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(
            &fixture,
            &format!("/api/knowledge/main/pages/channel/sequence?limit=1&order=asc{suffix}"),
        )
        .await?;
        assert_eq!(status, 200);
        let items = body["items"].as_array().unwrap();
        if items.is_empty() {
            break;
        }
        seen.push(items[0]["id"].as_str().unwrap().to_owned());
        assert_eq!(items[0]["occurredAt"].as_str().unwrap().len(), 24);
        match body["nextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(seen, vec!["s1", "s2", "s3"]);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["occurredAt"], "2026-01-01T00:00:00.000Z");
    assert_eq!(body["nextCursor"], "t1767225600000_s1");
    seen.clear();
    let mut cursor = String::new();
    for _ in 0..5 {
        let suffix = if cursor.is_empty() {
            String::new()
        } else {
            format!("&cursor={cursor}")
        };
        let (status, body) = request(
            &fixture,
            &format!("/api/knowledge/main/pages/channel/sequence?limit=1&order=desc{suffix}"),
        )
        .await?;
        assert_eq!(status, 200);
        let items = body["items"].as_array().unwrap();
        if items.is_empty() {
            break;
        }
        seen.push(items[0]["id"].as_str().unwrap().to_owned());
        match body["nextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(seen, vec!["s3", "s2", "s1"]);
    Ok(())
}

async fn timeline_fixture() -> TestResult<Fixture> {
    let fixture = fixture().await?;
    page(&fixture, "channel", None, "channel", "Channel").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','channel','timeline')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    Ok(fixture)
}

#[tokio::test]
async fn knowledge_sequence_cursor_keeps_pre_epoch_sub_millisecond_rows() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','a','channel','a','1969-12-31T23:59:59.999600Z'),('local',$1,'main','z','channel','z','1969-12-31T23:59:59.999700Z'),('local',$1,'main','b','channel','b','1970-01-01T00:00:00.000200Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let ascending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(walk_ids(&ascending), vec!["a", "z", "b"]);
    assert_eq!(ascending[0]["occurredAt"], "1969-12-31T23:59:59.999Z");
    assert_eq!(ascending[1]["occurredAt"], "1969-12-31T23:59:59.999Z");
    assert_eq!(ascending[2]["occurredAt"], "1970-01-01T00:00:00.000Z");
    assert_eq!(ascending[0]["nextCursor"], "t-1_a");
    assert_eq!(ascending[1]["nextCursor"], "t-1_z");
    assert_eq!(ascending[2]["nextCursor"], Value::Null);
    let descending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=desc",
    )
    .await?;
    assert_eq!(walk_ids(&descending), vec!["b", "z", "a"]);
    assert_eq!(descending[0]["nextCursor"], "t0_b");
    assert_eq!(descending[1]["nextCursor"], "t-1_z");
    assert_eq!(descending[2]["nextCursor"], Value::Null);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?itemId=a",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["occurredAt"], "1969-12-31T23:59:59.999Z");
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_orders_pre_epoch_rows_before_epoch_ties() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','a','channel','a','1970-01-01T00:00:00Z'),('local',$1,'main','z','channel','z','1969-12-31T23:59:59.999600Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let ascending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(walk_ids(&ascending), vec!["z", "a"]);
    assert_eq!(ascending[0]["nextCursor"], "t-1_z");
    assert_eq!(ascending[1]["nextCursor"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_range_uses_the_same_millisecond_key_as_cursors() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','neg','channel','neg','1969-12-31T23:59:59.998100Z'),('local',$1,'main','zero','channel','zero','1970-01-01T00:00:00.000200Z'),('local',$1,'main','pos','channel','pos','2026-01-01T00:00:00.000200Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["zero", "pos"]
    );
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&until=1970-01-01T00%3A00%3A00Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "neg");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=1969-12-31T23%3A59%3A59.998600Z&until=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "neg");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["occurredAt"], "1969-12-31T23:59:59.998Z");
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=2026-01-01T00%3A00%3A00Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "pos");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_range_boundary_matches_the_floored_item_key() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','edge','channel','edge','1969-12-31T23:59:59.999000Z'),('local',$1,'main','older','channel','older','1969-12-31T23:59:59.998600Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&until=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(walk_ids(body["items"].as_array().unwrap()), vec!["older"]);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(walk_ids(body["items"].as_array().unwrap()), vec!["edge"]);
    assert_eq!(body["items"][0]["occurredAt"], "1969-12-31T23:59:59.999Z");
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_null_dates_follow_millisecond_ties_in_both_directions() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','a','channel','a','1970-01-01T00:00:00.000200Z'),('local',$1,'main','b','channel','b','1970-01-01T00:00:00.000400Z'),('local',$1,'main','n1','channel','n1',NULL),('local',$1,'main','n2','channel','n2',NULL)")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let ascending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(walk_ids(&ascending), vec!["a", "b", "n1", "n2"]);
    assert_eq!(ascending[0]["nextCursor"], "t0_a");
    assert_eq!(ascending[2]["nextCursor"], "nn1");
    assert_eq!(ascending[3]["nextCursor"], Value::Null);
    let descending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=desc",
    )
    .await?;
    assert_eq!(walk_ids(&descending), vec!["n2", "n1", "b", "a"]);
    assert_eq!(descending[0]["nextCursor"], "nn2");
    assert_eq!(descending[2]["nextCursor"], "t0_b");
    Ok(())
}

#[tokio::test]
async fn knowledge_search_collapses_ecmascript_whitespace_left_by_nfkc() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,name,updated_at) VALUES ('local',$1,'main','aa-x','aa-x',FALSE,'Ticket refund','2026-01-01T00:00:00Z'),('local',$1,'main','zz-w','zz-w',FALSE,E'Refund\\u2028\\u2029ticket','2026-01-01T00:00:00Z'),('local',$1,'main','yy-v','yy-v',FALSE,E'Refund\\uFEFFticket','2026-01-01T00:00:00Z'),('local',$1,'main','xx-u','xx-u',FALSE,E'Refund\\u1680ticket','2026-01-01T00:00:00Z'),('local',$1,'main','ww-t','ww-t',FALSE,E'Refund\\u0085ticket','2026-01-01T00:00:00Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/search?q=refund%20ticket&limit=10",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(
        result_ids(&body),
        vec!["xx-u", "yy-v", "zz-w", "aa-x", "ww-t"]
    );
    Ok(())
}
