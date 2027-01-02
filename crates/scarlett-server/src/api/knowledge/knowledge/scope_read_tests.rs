use super::*;
use crate::units::contract::{CredentialKind, CredentialStore, IssueCredential};

const BASE: &str = "/api/knowledge/main";

async fn issue(fixture: &Fixture, user: &str, project: uuid::Uuid) -> TestResult<String> {
    let now = jiff::Timestamp::now();
    let credential = CredentialStore::new(fixture.pool.clone()).issue(IssueCredential {
        kind: CredentialKind::Token,
        org_id: "local",
        user_id: user,
        project_ids: &[project],
        default_project_id: None,
        run_id: None,
        sandbox_inventory: false,
        run_tools: false,
        expires_at: now.checked_add(jiff::Span::new().hours(1))?,
        now,
    }).await?;
    Ok(credential.token)
}

async fn credentialed(fixture: &Fixture, token: &str, path: &str) -> TestResult<(u16, Value)> {
    let request = AxumRequest::builder()
        .uri(format!("{BASE}/{path}"))
        .header("Host", "localhost")
        .header("Origin", "http://localhost")
        .header("X-Scarlett-Project", &fixture.project)
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())?;
    let response = fixture.router.clone().oneshot(request).await?;
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed_pages(fixture: &Fixture) -> TestResult {
    for (key, config) in [
        ("resource:$resourceId", json!({})),
        ("area:$areaId", json!({"access":[{"principal":"resource:reader","role":"viewer"}]})),
        ("area:public", json!({"access":[{"principal":"resource:limited","role":"viewer"}]})),
    ] {
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main',$2,$3)")
            .bind(&fixture.project).bind(key).bind(config).execute(&fixture.pool).await?;
    }
    scope(fixture, "a-private", None, "Private").await?;
    scope(fixture, "z-public", None, "Public").await?;
    scope(fixture, "private-child", Some("z-public"), "Private child").await?;
    for (id, address) in [("a-private", "area:private"), ("z-public", "area:public"), ("private-child", "area:child")] {
        sqlx::query("UPDATE scarlett_knowledge_pages SET address=$3 WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id=$2")
            .bind(&fixture.project).bind(id).bind(address).execute(&fixture.pool).await?;
    }
    page(fixture, "a-secret", Some("a-private"), "a-private", "Secret page").await?;
    page(fixture, "z-feed", Some("z-public"), "z-public", "Feed page").await?;
    page(fixture, "z-peer", Some("a-private"), "z-public", "Peer page").await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET key='feed' WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id='z-feed'")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    Ok(())
}

async fn seed_content(fixture: &Fixture) -> TestResult {
    for sql in [
        "INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,text,mentions,stamp_scope_ids) VALUES ('local',$1,'main','visible-note','z-feed','Visible note',ARRAY['a-secret','z-peer'],ARRAY['a-private','z-public']),('local',$1,'main','secret-note','a-secret','Private note',ARRAY['z-feed'],'{}'),('local',$1,'main','peer-note','z-peer','Peer note',ARRAY['z-feed'],'{}')",
        "INSERT INTO scarlett_knowledge_activity (org_id,project_id,instance_key,id,action,scope_id,page_id,note_id,created_at) VALUES ('local',$1,'main','event-private','create','a-private','a-secret','secret-note','2027-01-02T00:00:00Z'),('local',$1,'main','event-public','create','z-public','z-feed','visible-note','2027-01-01T00:00:00Z')",
        "INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id) VALUES ('local',$1,'main','z-feed'),('local',$1,'main','a-secret')",
        "INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,title,occurred_at,page_id) VALUES ('local',$1,'main','visible-item','z-feed','1','Visible needle','2027-01-01T00:00:00Z',NULL),('local',$1,'main','hidden-item','z-feed','2','Private needle','2027-01-02T00:00:00Z','a-secret'),('local',$1,'main','secret-item','a-secret','1','Private sequence','2027-01-02T00:00:00Z',NULL)",
        "INSERT INTO scarlett_knowledge_links (org_id,project_id,instance_key,source_page_id,source_item_id,kind,to_page_id,to_item_id,count) VALUES ('local',$1,'main','z-feed','visible-item','body','a-secret','secret-item',2),('local',$1,'main','z-feed','visible-item','body','z-peer',NULL,3),('local',$1,'main','z-feed','hidden-item','body','z-peer',NULL,100),('local',$1,'main','a-secret','secret-item','body','z-feed','visible-item',5),('local',$1,'main','z-peer',NULL,'body','z-feed','visible-item',7),('local',$1,'main','z-peer',NULL,'body','z-feed','hidden-item',100)",
    ] {
        sqlx::query(sql).bind(&fixture.project).execute(&fixture.pool).await?;
    }
    sqlx::query("UPDATE scarlett_knowledge_sequence_items SET stamp_scope_ids=ARRAY['a-private','z-public'] WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND sequence_id='z-feed' AND id='visible-item'")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    Ok(())
}

struct Readers<'a> {
    fixture: &'a Fixture,
    allowed: String,
    limited: String,
    outside: String,
}

impl Readers<'_> {
    async fn get(&self, path: &str) -> TestResult<(Value, Value)> {
        let (allowed_status, allowed) = credentialed(self.fixture, &self.allowed, path).await?;
        let (limited_status, limited) = credentialed(self.fixture, &self.limited, path).await?;
        let (outside_status, outside) = credentialed(self.fixture, &self.outside, path).await?;
        assert_eq!(allowed_status, 200, "{path}: {allowed}");
        assert_eq!(limited_status, 200, "{path}: {limited}");
        assert_eq!((outside_status, outside["code"].as_str()), (404, Some("project_not_found")), "{path}");
        Ok((allowed, limited))
    }

    async fn missing(&self, path: &str) -> TestResult {
        assert_eq!(credentialed(self.fixture, &self.allowed, path).await?.0, 200, "{path}");
        assert_eq!(credentialed(self.fixture, &self.limited, path).await?.0, 404, "{path}");
        Ok(())
    }
}

#[tokio::test]
async fn seven_knowledge_reads_filter_scopes_before_returning_results() -> TestResult {
    let fixture = fixture().await?;
    for sql in [
        include_str!("../../../../../../migrations/0310-api-credentials.sql"),
        include_str!("../../../../../../migrations/0430-agent-run-tools.sql"),
        include_str!("../../../../../../migrations/0440-agent-run-tools-scope.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&fixture.pool).await?;
    }
    seed_pages(&fixture).await?;
    seed_content(&fixture).await?;
    let project = uuid::Uuid::parse_str(&fixture.project)?;
    let other = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id,org_id) VALUES ($1,'local')").bind(other).execute(&fixture.pool).await?;
    let readers = Readers {
        fixture: &fixture,
        allowed: issue(&fixture, "reader", project).await?,
        limited: issue(&fixture, "limited", project).await?,
        outside: issue(&fixture, "reader", other).await?,
    };
    activity(&readers).await?;
    counts(&readers).await?;
    page_details(&readers).await?;
    item_links(&readers).await?;
    page_links(&readers).await?;
    sequence(&readers).await?;
    tree(&readers).await
}

async fn activity(readers: &Readers<'_>) -> TestResult {
    let (all, restricted) = readers.get("activity?limit=1").await?;
    assert_eq!(all["events"][0]["id"], "event-private");
    assert!(all["nextCursor"].is_string());
    assert_eq!(restricted["events"][0]["id"], "event-public");
    assert!(restricted["nextCursor"].is_null());
    let (_, restricted) = readers.get("activity?scopeId=a-private").await?;
    assert_eq!(restricted["events"], json!([]));
    Ok(())
}

async fn counts(readers: &Readers<'_>) -> TestResult {
    let (all, restricted) = readers.get("link-counts?pageId=z-feed&pageId=a-secret").await?;
    assert_eq!(all["counts"], json!({"z-feed":{"in":2,"out":2},"a-secret":{"in":1,"out":1}}));
    assert_eq!(restricted["counts"], json!({"z-feed":{"in":1,"out":1},"a-secret":{"in":0,"out":0}}));
    Ok(())
}

async fn page_details(readers: &Readers<'_>) -> TestResult {
    let (all, restricted) = readers.get("pages/area%3Apublic%23feed").await?;
    assert_eq!(restricted["page"]["id"], "z-feed");
    assert_eq!(all["notes"][0]["mentions"], json!(["a-secret", "z-peer"]));
    assert_eq!(restricted["notes"][0]["mentions"], json!(["z-peer"]));
    assert_eq!(restricted["notes"][0]["stampScopeIds"], json!(["z-public"]));
    assert_eq!(restricted["mentionedBy"].as_array().ok_or("missing backlinks")?.len(), 1);
    assert_eq!(restricted["mentionedBy"][0]["id"], "peer-note");
    assert_eq!(restricted["related"][0]["id"], "z-peer");
    assert!(restricted["related"][0]["parentId"].is_null());
    assert!(!restricted.to_string().contains("a-secret"));
    assert!(!restricted.to_string().contains("a-private"));
    readers.missing("pages/a-secret").await?;
    let (all, restricted) = readers.get("pages/z-peer").await?;
    assert_eq!(all["ancestors"][0]["id"], "a-private");
    assert_eq!(restricted["ancestors"], json!([]));
    assert_eq!(restricted["page"]["parentId"], Value::Null);
    Ok(())
}

async fn item_links(readers: &Readers<'_>) -> TestResult {
    let (all, restricted) = readers.get("pages/z-feed/item-links?itemId=visible-item&limit=1").await?;
    assert_eq!(all["items"][0]["out"]["edges"][0]["to"]["itemId"], "secret-item");
    assert_eq!(all["endItems"][0]["title"], "Private sequence");
    let item = &restricted["items"][0];
    assert_eq!(item["in"]["edges"][0]["from"]["pageId"], "z-peer");
    assert_eq!(item["out"]["edges"][0]["to"]["pageId"], "z-peer");
    assert_eq!(item["in"]["more"], false);
    assert_eq!(item["out"]["more"], false);
    assert_eq!(restricted["endItems"], json!([]));
    let (_, restricted) = readers.get("pages/z-feed/item-links?itemId=hidden-item").await?;
    assert_eq!(restricted["items"], json!([]));
    readers.missing("pages/a-secret/item-links?itemId=secret-item").await
}

async fn page_links(readers: &Readers<'_>) -> TestResult {
    let (all, restricted) = readers.get("pages/z-feed/links?direction=out&limit=2").await?;
    assert_eq!(all["edges"][0]["toPageId"], "a-secret");
    assert_eq!(restricted["edges"], json!([
        {"fromPageId":"z-feed","toPageId":"z-peer","kind":"body","count":3},
        {"fromPageId":"z-feed","toPageId":"z-peer","kind":"note","count":1}
    ]));
    assert_eq!(restricted["truncated"], false);
    assert_eq!(restricted["pages"][0]["id"], "z-peer");
    assert!(restricted["pages"][0]["parentId"].is_null());
    readers.missing("pages/a-secret/links").await
}

async fn sequence(readers: &Readers<'_>) -> TestResult {
    for query in ["limit=1", "limit=1&q=needle"] {
        let (all, restricted) = readers.get(&format!("pages/z-feed/sequence?{query}")).await?;
        assert_eq!(all["items"][0]["id"], "hidden-item");
        assert!(all["nextCursor"].is_string());
        assert_eq!(restricted["items"][0]["id"], "visible-item");
        assert_eq!(restricted["items"][0]["stampScopeIds"], json!(["z-public"]));
        assert_eq!(restricted["nextCursor"], Value::Null);
    }
    readers.missing("pages/z-feed/sequence?itemId=hidden-item").await?;
    readers.missing("pages/a-secret/sequence").await
}

async fn tree(readers: &Readers<'_>) -> TestResult {
    let (all, restricted) = readers.get("tree?limit=1").await?;
    assert_eq!(all["pages"][0]["id"], "a-private");
    assert_eq!(all["truncated"], true);
    assert_eq!(restricted["pages"][0]["id"], "z-public");
    assert_eq!(restricted["pages"][0]["childCount"], 1);
    assert_eq!(restricted["truncated"], false);
    let (all, restricted) = readers.get("tree?parentId=a-private").await?;
    assert_eq!(all["pages"][0]["id"], "a-secret");
    assert_eq!(restricted, json!({"pages":[],"truncated":false}));
    let (all, restricted) = readers.get("tree?parentId=z-public").await?;
    assert_eq!(all["pages"][0]["id"], "private-child");
    assert_eq!(all["pages"][1]["sequence"]["itemCount"], 2);
    assert_eq!(restricted["pages"][0]["id"], "z-feed");
    assert_eq!(restricted["pages"][0]["sequence"]["itemCount"], 1);
    Ok(())
}
