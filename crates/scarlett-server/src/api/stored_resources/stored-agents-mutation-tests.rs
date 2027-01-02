use std::{error::Error, time::Duration};

use axum::http::{Method, StatusCode};
use replay_db_rs::{ReplayDb, ToolPaths};
use rig_reqwest::reqwest::Client;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

const AGENTS: &str = "/api/stored/agents";
const AGENT: &str = "/api/stored/agents/subject";
const VERSIONS: &str = "/api/stored/agents/subject/versions";
const GATE: i64 = 1427;
const INSERT_GATE: &str = r#"
    CREATE FUNCTION wait_for_version_insert() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        PERFORM pg_advisory_xact_lock(1427);
        RETURN NEW;
    END $$;
    CREATE TRIGGER wait_for_version_insert BEFORE INSERT ON scarlett_agent_versions
        FOR EACH ROW EXECUTE FUNCTION wait_for_version_insert();
"#;
const DELETE_GATE: &str = r#"
    CREATE FUNCTION wait_for_version_delete() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        PERFORM pg_advisory_xact_lock(1427);
        RETURN OLD;
    END $$;
    CREATE TRIGGER wait_for_version_delete BEFORE DELETE ON scarlett_agent_versions
        FOR EACH ROW EXECUTE FUNCTION wait_for_version_delete();
"#;
const ACTIVATE_GATE: &str = r#"
    CREATE FUNCTION wait_for_activation() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        PERFORM pg_advisory_xact_lock(1427);
        RETURN NEW;
    END $$;
    CREATE TRIGGER wait_for_activation BEFORE UPDATE OF "activeVersionId" ON scarlett_agents
        FOR EACH ROW EXECUTE FUNCTION wait_for_activation();
"#;
const FAIL_INSERT: &str = r#"
    CREATE FUNCTION fail_version_insert() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        RAISE EXCEPTION 'test refusal of version insert';
    END $$;
    CREATE TRIGGER fail_version_insert BEFORE INSERT ON scarlett_agent_versions
        FOR EACH ROW WHEN (NEW."agentId" IN ('subject','rejected'))
        EXECUTE FUNCTION fail_version_insert();
"#;
const FAIL_PUBLISH: &str = r#"
    CREATE FUNCTION fail_agent_publish() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        RAISE EXCEPTION 'test refusal of publish';
    END $$;
    CREATE TRIGGER fail_agent_publish BEFORE UPDATE OF "activeVersionId" ON scarlett_agents
        FOR EACH ROW WHEN (NEW.id IN ('subject','rejected'))
        EXECUTE FUNCTION fail_agent_publish();
"#;

type TestError = Box<dyn Error>;
type Reply = (StatusCode, Value);

struct Mounted {
    server: JoinHandle<std::io::Result<()>>,
    client: Client,
    origin: String,
    pool: PgPool,
    _db: ReplayDb,
}

impl Drop for Mounted {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Mounted {
    async fn start() -> Result<Self, TestError> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = crate::units::agent_controller::test_support::storage_at(
            &db.url(),
        );
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let pool = storage.pool.clone();
        let project = "15000000-0000-4000-8000-000000000001";
        sqlx::query(r#"INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Agent mutations',now(),now()) ON CONFLICT (id) DO NOTHING"#)
            .bind(project)
            .execute(&pool)
            .await?;
        let router = crate::units::test_app(storage);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let client = Client::builder()
            .default_headers(axum::http::HeaderMap::from_iter([
                (axum::http::header::ORIGIN, axum::http::HeaderValue::from_str(&origin)?),
                (axum::http::HeaderName::from_static("x-scarlett-project"), axum::http::HeaderValue::from_static("15000000-0000-4000-8000-000000000001")),
            ]))
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()?;
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let mounted = Self {
            server,
            client,
            origin,
            pool,
            _db: db,
        };
        let (status, body) = mounted.send(Method::GET, AGENTS, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(mounted)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Reply, TestError> {
        let request = self
            .client
            .request(method, format!("{}{path}", self.origin));
        let request = match body {
            Some(value) => request.json(&value),
            None => request,
        };
        let response = request.send().await?;
        Ok((response.status(), response.json().await?))
    }

    async fn seed_agent(&self) -> Result<String, TestError> {
        let (status, created) = self
            .send(Method::POST, AGENTS, Some(agent_body("subject")))
            .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["status"], "published");
        assert_eq!(created["activeVersionId"], created["resolvedVersionId"]);
        Ok(created["activeVersionId"]
            .as_str()
            .ok_or("missing active version")?
            .to_owned())
    }

    async fn seed_draft(&self) -> Result<String, TestError> {
        let (status, draft) = self
            .send(
                Method::POST,
                VERSIONS,
                Some(json!({"changeMessage":"candidate"})),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{draft}");
        assert_eq!(draft["versionNumber"], 2);
        Ok(draft["id"]
            .as_str()
            .ok_or("missing candidate version")?
            .to_owned())
    }

    async fn install(&self, sql: &str) -> sqlx::Result<()> {
        sqlx::raw_sql(sql).execute(&self.pool).await?;
        Ok(())
    }

    async fn ordered(
        &self,
        first: (Method, &str, Option<Value>),
        second: (Method, &str, Option<Value>),
    ) -> Result<(Reply, Reply), TestError> {
        let mut gate = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(GATE)
            .execute(&mut *gate)
            .await?;
        let gate_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *gate)
            .await?;
        let leader = self.send(first.0, first.1, first.2);
        let follow = async {
            let leader_pid = wait_for_blocked(&self.pool, gate_pid).await?;
            let follower = self.send(second.0, second.1, second.2);
            let release_gate = async move {
                wait_for_blocked(&self.pool, leader_pid).await?;
                gate.commit().await?;
                Ok::<(), TestError>(())
            };
            let (reply, ()) = tokio::try_join!(follower, release_gate)?;
            Ok::<Reply, TestError>(reply)
        };
        tokio::try_join!(leader, follow)
    }

    async fn assert_active(&self, expected: &str) -> sqlx::Result<()> {
        let active: String = sqlx::query_scalar(
            r#"SELECT "activeVersionId" FROM scarlett_agents WHERE id='subject'"#,
        )
        .fetch_one(&self.pool)
        .await?;
        assert_eq!(active, expected);
        let invalid: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM scarlett_agents a
               LEFT JOIN scarlett_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
               WHERE a."activeVersionId" IS NOT NULL AND v.id IS NULL"#,
        )
        .fetch_one(&self.pool)
        .await?;
        assert_eq!(
            invalid, 0,
            "all active versions must resolve for their parent"
        );
        Ok(())
    }
}

async fn wait_for_blocked(pool: &PgPool, blocker: i32) -> Result<i32, TestError> {
    timeout(Duration::from_secs(5), async {
        loop {
            let waiting: Option<i32> = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity WHERE datname=current_database()
                 AND wait_event_type='Lock' AND $1=ANY(pg_blocking_pids(pid))",
            )
            .bind(blocker)
            .fetch_optional(pool)
            .await?;
            if let Some(pid) = waiting {
                return Ok::<_, sqlx::Error>(pid);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| format!("no request backend waiting on PostgreSQL backend {blocker}"))?
    .map_err(Into::into)
}

fn agent_body(id: &str) -> Value {
    json!({"id":id,"name":"Agent","instructions":"initial instructions",
           "model":{"provider":"openai","name":"gpt-4o-mini"},"metadata":{"original":true}})
}

async fn persisted_numbers(pool: &PgPool) -> sqlx::Result<Vec<i32>> {
    sqlx::query_scalar(
        r#"SELECT "versionNumber" FROM scarlett_agent_versions WHERE "agentId"='subject' ORDER BY 1"#,
    )
    .fetch_all(pool)
    .await
}

async fn snapshot(pool: &PgPool, id: &str) -> sqlx::Result<(Option<Value>, Vec<Value>)> {
    let agent = sqlx::query_scalar("SELECT to_jsonb(a) FROM scarlett_agents a WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let versions = sqlx::query_scalar(
        r#"SELECT to_jsonb(v) FROM scarlett_agent_versions v WHERE "agentId"=$1 ORDER BY "versionNumber",id"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok((agent, versions))
}

#[tokio::test]
async fn replayed_activation_and_patch_preserve_updated_at() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let initial = app.seed_agent().await?;
    let candidate = app.seed_draft().await?;
    sqlx::query(
        r#"UPDATE scarlett_agents SET "updatedAt"=TIMESTAMPTZ '2000-01-01 00:00:00+00'
           WHERE id='subject'"#,
    )
    .execute(&app.pool)
    .await?;
    let timestamp = |snapshot: &Option<Value>| {
        snapshot
            .as_ref()
            .and_then(|agent| agent["updatedAt"].as_str())
            .map(str::to_owned)
    };
    let before = timestamp(&snapshot(&app.pool, "subject").await?.0).ok_or("missing timestamp")?;
    sqlx::query(r#"UPDATE scarlett_agents SET metadata=NULL,"updatedAt"=TIMESTAMPTZ '2000-01-01 00:00:00+00' WHERE id='subject'"#)
        .execute(&app.pool)
        .await?;
    let older_before = snapshot(&app.pool, "subject").await?;
    assert_eq!(
        older_before.0.as_ref().map(|agent| &agent["metadata"]),
        Some(&Value::Null)
    );
    let older_timestamp = timestamp(&older_before.0).ok_or("missing legacy timestamp")?;
    let (status, older_patch) = app
        .send(
            Method::PATCH,
            AGENT,
            Some(json!({"instructions":"initial instructions"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{older_patch}");
    let older_after = snapshot(&app.pool, "subject").await?;
    assert_eq!(
        timestamp(&older_after.0).as_deref(),
        Some(older_timestamp.as_str())
    );
    assert_eq!(
        older_after.0.as_ref().map(|agent| &agent["metadata"]),
        Some(&Value::Null)
    );
    assert_eq!(older_after.1, older_before.1);

    let patch = json!({
        "instructions":"changed once",
        "metadata":{"original":true,"added":true},
        "autoPublish":false
    });
    let (status, first_patch) = app.send(Method::PATCH, AGENT, Some(patch.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{first_patch}");
    let after_patch = snapshot(&app.pool, "subject").await?;
    let patched_agent = after_patch.0.as_ref().ok_or("agent missing after patch")?;
    assert_eq!(
        patched_agent["metadata"],
        json!({"original":true,"added":true})
    );
    assert_eq!(patched_agent["activeVersionId"], initial.as_str());
    let versioned_patch = after_patch
        .1
        .iter()
        .find(|version| version["versionNumber"] == 3)
        .ok_or("missing config patch version")?;
    assert_eq!(versioned_patch["instructions"], "changed once");
    assert_eq!(versioned_patch["changedFields"], json!(["instructions"]));
    assert_eq!(first_patch["resolvedVersionId"], versioned_patch["id"]);
    assert_eq!(first_patch["instructions"], "changed once");
    let patch_timestamp = timestamp(&after_patch.0).ok_or("missing timestamp after patch")?;
    assert_ne!(patch_timestamp, before);
    assert_eq!(after_patch.1.len(), 3);
    let (status, repeated_patch) = app.send(Method::PATCH, AGENT, Some(patch)).await?;
    assert_eq!(status, StatusCode::OK, "{repeated_patch}");
    let replayed_patch = snapshot(&app.pool, "subject").await?;
    assert_eq!(repeated_patch["resolvedVersionId"], versioned_patch["id"]);
    assert_eq!(repeated_patch["instructions"], "changed once");
    assert_eq!(replayed_patch, after_patch);

    let metadata_patch = json!({"metadata":{"added":false}});
    let (status, changed_metadata) = app
        .send(Method::PATCH, AGENT, Some(metadata_patch.clone()))
        .await?;
    assert_eq!(status, StatusCode::OK, "{changed_metadata}");
    let after_metadata = snapshot(&app.pool, "subject").await?;
    let updated_metadata_agent = after_metadata
        .0
        .as_ref()
        .ok_or("agent missing after metadata patch")?;
    assert_eq!(changed_metadata["instructions"], "changed once");
    assert_eq!(changed_metadata["resolvedVersionId"], versioned_patch["id"]);
    assert_eq!(
        updated_metadata_agent["metadata"],
        json!({"original":true,"added":false})
    );
    assert_eq!(after_metadata.1, after_patch.1);
    let metadata_timestamp = timestamp(&after_metadata.0).ok_or("missing metadata timestamp")?;
    assert_ne!(metadata_timestamp, patch_timestamp);
    let (status, repeated_metadata) = app.send(Method::PATCH, AGENT, Some(metadata_patch)).await?;
    assert_eq!(status, StatusCode::OK, "{repeated_metadata}");
    let replayed_metadata = snapshot(&app.pool, "subject").await?;
    assert_eq!(replayed_metadata, after_metadata);

    sqlx::query(
        r#"UPDATE scarlett_agents SET "updatedAt"=TIMESTAMPTZ '2000-01-01 00:00:00+00'
           WHERE id='subject'"#,
    )
    .execute(&app.pool)
    .await?;
    let before_activation = snapshot(&app.pool, "subject").await?;
    let before_activation_timestamp =
        timestamp(&before_activation.0).ok_or("missing pre-activation timestamp")?;
    let (status, activated) = app
        .send(
            Method::POST,
            &format!("{VERSIONS}/{candidate}/activate"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    let after_activation = snapshot(&app.pool, "subject").await?;
    let activation_timestamp =
        timestamp(&after_activation.0).ok_or("missing activation timestamp")?;
    assert_ne!(activation_timestamp, before_activation_timestamp);
    let (status, repeated_activation) = app
        .send(
            Method::POST,
            &format!("{VERSIONS}/{candidate}/activate"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{repeated_activation}");
    let replayed_activation = snapshot(&app.pool, "subject").await?;
    assert_eq!(after_activation.1, after_metadata.1);
    assert_eq!(replayed_activation, after_activation);
    assert_eq!(
        replayed_activation
            .0
            .as_ref()
            .map(|agent| agent["activeVersionId"].as_str()),
        Some(Some(candidate.as_str()))
    );
    assert_ne!(initial, candidate);
    Ok(())
}

#[tokio::test]
async fn editor_discovery_only_advertises_owned_stored_agent_operations() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    app.seed_agent().await?;

    let (status, listing) = app.send(Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["subject"]["source"], "stored");
    assert_eq!(
        listing["subject"]["editor"],
        json!({"instructions":true,"tools":{"description":true},"model":true}),
    );

    let unauthorized = app
        .client
        .patch(format!("{}{AGENT}", app.origin))
        .header(
            rig_reqwest::reqwest::header::ORIGIN,
            "https://foreign.example",
        )
        .json(&json!({"instructions":"cross-origin mutation"}))
        .send()
        .await?;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let (agent, versions) = snapshot(&app.pool, "subject").await?;
    assert_eq!(
        agent.as_ref().and_then(|value| value["authorId"].as_str()),
        Some("local")
    );
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0]["instructions"], "initial instructions");

    let (status, detail) = app
        .send(Method::GET, "/api/agents/subject?status=published", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["source"], "stored");
    assert_eq!(detail["editor"], listing["subject"]["editor"]);
    let (status, saved_override) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id":"code-agent",
                "name":"Stored code agent configuration",
                "instructions":"Persist without changing the registered agent",
                "autoPublish":false
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{saved_override}");
    assert_eq!(saved_override["status"], "draft");
    let (_, built_in) = app
        .send(Method::GET, "/api/agents/code-agent", None)
        .await?;
    assert_ne!(built_in["source"], "stored");

    let edit = json!({
        "instructions":"edited under the advertised contract",
        "tools":{"fixture":{"id":"fixture","description":"edited description"}},
        "model":{"provider":"openai","name":"gpt-4o"}
    });
    let (status, changed) = app.send(Method::PATCH, AGENT, Some(edit)).await?;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let (status, readback) = app
        .send(Method::GET, "/api/agents/subject?status=draft", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{readback}");
    assert_eq!(
        readback["instructions"],
        "edited under the advertised contract"
    );
    assert_eq!(
        readback["tools"]["fixture"]["description"],
        "edited description"
    );
    assert_eq!(readback["modelId"], "gpt-4o");
    assert_eq!(readback["provider"], "openai");
    assert!(readback.get("model").is_none());

    sqlx::query(r#"UPDATE scarlett_agents SET "authorId"='other-org' WHERE id='subject'"#)
        .execute(&app.pool)
        .await?;
    let (status, listing) = app.send(Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert!(listing.get("subject").is_none());
    let (status, catalog) = app.send(Method::GET, AGENTS, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(catalog["agents"], json!([]));
    assert_eq!(catalog["total"], 0);
    assert_eq!(catalog["page"], 0);
    assert_eq!(catalog["perPage"], 100);
    assert_eq!(catalog["hasMore"], false);
    let version_id = changed["resolvedVersionId"]
        .as_str()
        .ok_or("missing draft version id")?;
    for path in [
        AGENT.to_owned(),
        format!("{AGENT}?status=draft"),
        format!("{AGENT}/dependents"),
        VERSIONS.to_owned(),
        format!("{VERSIONS}/{version_id}"),
    ] {
        assert_eq!(
            app.send(Method::GET, &path, None).await?.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(
        app.send(Method::POST, &format!("{AGENT}/export"), Some(json!({})))
            .await?
            .0,
        StatusCode::NOT_FOUND,
    );
    sqlx::query(r#"UPDATE scarlett_agents SET visibility='public' WHERE id='subject'"#)
        .execute(&app.pool)
        .await?;
    let (status, published) = app.send(Method::GET, AGENT, None).await?;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["instructions"], "initial instructions");
    assert_eq!(
        app.send(Method::GET, &format!("{AGENT}?status=draft"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.send(Method::GET, "/api/agents/subject", None).await?.0,
        StatusCode::NOT_FOUND,
    );
    assert_eq!(
        app.send(
            Method::PATCH,
            AGENT,
            Some(json!({"instructions":"unauthorized"}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND,
    );
    assert_eq!(
        app.send(Method::DELETE, AGENT, None).await?.0,
        StatusCode::NOT_FOUND
    );
    let (agent, versions) = snapshot(&app.pool, "subject").await?;
    assert_eq!(
        agent.as_ref().and_then(|value| value["authorId"].as_str()),
        Some("other-org")
    );
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["instructions"], "initial instructions");
    assert_eq!(
        versions[1]["instructions"],
        "edited under the advertised contract"
    );
    assert_eq!(
        versions[1]["tools"]["fixture"]["description"],
        "edited description"
    );
    assert_eq!(versions[1]["model"]["name"], "gpt-4o");
    Ok(())
}

#[tokio::test]
async fn delete_before_activation_returns_not_found() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    let candidate = app.seed_draft().await?;
    let version = format!("{VERSIONS}/{candidate}");
    let activate = format!("{version}/activate");
    app.install(DELETE_GATE).await?;
    let (deleted, rejected) = app
        .ordered(
            (Method::DELETE, &version, None),
            (Method::POST, &activate, None),
        )
        .await?;
    assert_eq!(
        deleted,
        (
            StatusCode::OK,
            json!({"success":true,"message":"Version 2 deleted successfully"})
        ),
    );
    assert_eq!(rejected, missing_version(&candidate));
    assert_eq!(persisted_numbers(&app.pool).await?, [1]);
    app.assert_active(&active).await?;
    Ok(())
}

#[tokio::test]
async fn activation_before_delete_rejects_deleting_active_version() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    app.seed_agent().await?;
    let candidate = app.seed_draft().await?;
    let version = format!("{VERSIONS}/{candidate}");
    let activate = format!("{version}/activate");
    app.install(ACTIVATE_GATE).await?;
    let (activated, rejected) = app
        .ordered(
            (Method::POST, &activate, None),
            (Method::DELETE, &version, None),
        )
        .await?;
    assert_eq!(
        activated,
        (
            StatusCode::OK,
            json!({"success":true,"activeVersionId":candidate,"message":"Version 2 is now active"})
        ),
    );
    assert_eq!(
        rejected,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Cannot delete the active version. Activate a different version first."})
        ),
    );
    assert_eq!(persisted_numbers(&app.pool).await?, [1, 2]);
    app.assert_active(&candidate).await?;
    Ok(())
}

fn missing_version(version_id: &str) -> Reply {
    (
        StatusCode::NOT_FOUND,
        json!({"error": format!("Version with id {version_id} not found")}),
    )
}

#[tokio::test]
async fn second_concurrent_delete_does_not_report_success() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    let candidate = app.seed_draft().await?;
    let version = format!("{VERSIONS}/{candidate}");
    app.install(DELETE_GATE).await?;
    let (deleted, missing) = app
        .ordered(
            (Method::DELETE, &version, None),
            (Method::DELETE, &version, None),
        )
        .await?;
    assert_eq!(deleted.0, StatusCode::OK, "{}", deleted.1);
    assert_eq!(missing, missing_version(&candidate));
    assert_eq!(persisted_numbers(&app.pool).await?, [1]);
    app.assert_active(&active).await?;
    Ok(())
}

#[tokio::test]
async fn version_mutations_reject_versions_from_another_agent() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    let (status, other) = app
        .send(Method::POST, AGENTS, Some(agent_body("other")))
        .await?;
    assert_eq!(status, StatusCode::OK, "{other}");
    let foreign = other["activeVersionId"].as_str().ok_or("missing version")?;
    let version = format!("{VERSIONS}/{foreign}");
    let before = snapshot(&app.pool, "other").await?;
    for (method, path) in [
        (Method::POST, format!("{version}/activate")),
        (Method::POST, format!("{version}/restore")),
        (Method::DELETE, version),
    ] {
        assert_eq!(
            app.send(method, &path, None).await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":format!("Version with id {foreign} not found for agent subject")}),
            ),
        );
    }
    assert_eq!(snapshot(&app.pool, "other").await?, before);
    assert_eq!(persisted_numbers(&app.pool).await?, [1]);
    app.assert_active(&active).await?;
    Ok(())
}

#[tokio::test]
async fn delete_reports_not_found_when_postgres_deletes_no_row() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    let candidate = app.seed_draft().await?;
    let version = format!("{VERSIONS}/{candidate}");
    app.install(
        r#"
        CREATE FUNCTION skip_version_delete() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            RETURN NULL;
        END $$;
        CREATE TRIGGER skip_version_delete BEFORE DELETE ON scarlett_agent_versions
            FOR EACH ROW EXECUTE FUNCTION skip_version_delete();
        "#,
    )
    .await?;
    assert_eq!(
        app.send(Method::DELETE, &version, None).await?,
        missing_version(&candidate),
    );
    assert_eq!(persisted_numbers(&app.pool).await?, [1, 2]);
    app.assert_active(&active).await?;
    Ok(())
}

#[tokio::test]
async fn version_create_cannot_append_after_concurrent_agent_delete() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    app.seed_agent().await?;
    app.install(DELETE_GATE).await?;
    let (deleted, missing) = app
        .ordered(
            (Method::DELETE, AGENT, None),
            (Method::POST, VERSIONS, Some(json!({}))),
        )
        .await?;
    assert_eq!(deleted.0, StatusCode::OK, "{}", deleted.1);
    assert_eq!(
        missing,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Agent with id subject not found"})
        ),
    );
    assert_eq!(snapshot(&app.pool, "subject").await?, (None, vec![]));
    Ok(())
}

#[tokio::test]
async fn restore_rechecks_source_after_concurrent_delete() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    let candidate = app.seed_draft().await?;
    let version = format!("{VERSIONS}/{candidate}");
    let restore = format!("{version}/restore");
    app.install(DELETE_GATE).await?;
    let (deleted, missing) = app
        .ordered(
            (Method::DELETE, &version, None),
            (Method::POST, &restore, None),
        )
        .await?;
    assert_eq!(deleted.0, StatusCode::OK, "{}", deleted.1);
    assert_eq!(missing, missing_version(&candidate));
    assert_eq!(persisted_numbers(&app.pool).await?, [1]);
    app.assert_active(&active).await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_patch_and_version_create_use_fresh_draft_and_next_numbers()
-> Result<(), TestError> {
    let app = Mounted::start().await?;
    app.seed_agent().await?;
    app.install(
        r#"
        INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id)
        SELECT 'legacy-duplicate',"agentId","versionNumber",name,instructions,model,now(),org_id,project_id
        FROM scarlett_agent_versions WHERE "agentId"='subject';
        "#,
    )
    .await?;
    app.install(INSERT_GATE).await?;
    let (patched, appended) = app
        .ordered(
            (
                Method::PATCH,
                AGENT,
                Some(json!({"instructions":"changed under lock","autoPublish":true})),
            ),
            (
                Method::POST,
                VERSIONS,
                Some(json!({"changeMessage":"copy current draft"})),
            ),
        )
        .await?;
    assert_eq!(patched.0, StatusCode::OK, "{}", patched.1);
    assert_eq!(appended.0, StatusCode::OK, "{}", appended.1);
    assert_eq!(appended.1["versionNumber"], 3);
    assert_eq!(appended.1["instructions"], "changed under lock");
    assert_eq!(persisted_numbers(&app.pool).await?, [1, 1, 2, 3]);
    let rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT id,instructions FROM scarlett_agent_versions WHERE "agentId"='subject' AND "versionNumber">1 ORDER BY "versionNumber""#,
    )
    .fetch_all(&app.pool)
    .await?;
    let [(published, patch), (draft, copy)] = rows.as_slice() else {
        return Err("missing versions 2 and 3".into());
    };
    assert_eq!(patch, "changed under lock");
    assert_eq!(copy, patch);
    assert_eq!(appended.1["id"], *draft);
    assert_eq!(patched.1["resolvedVersionId"], *published);
    app.assert_active(published).await?;
    Ok(())
}

#[tokio::test]
async fn second_patch_reads_config_and_metadata_after_first_patch_commits() -> Result<(), TestError>
{
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    app.install(INSERT_GATE).await?;
    let (first, second) = app
        .ordered(
            (
                Method::PATCH,
                AGENT,
                Some(json!({"instructions":"first patch","metadata":{"first":true}})),
            ),
            (
                Method::PATCH,
                AGENT,
                Some(json!({"description":"second patch","metadata":{"second":true}})),
            ),
        )
        .await?;
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    let (parent, versions) = snapshot(&app.pool, "subject").await?;
    let parent = parent.ok_or("parent missing after patches")?;
    assert_eq!(
        parent["metadata"],
        json!({"original":true,"first":true,"second":true}),
    );
    let [_, first_draft, second_draft] = versions.as_slice() else {
        return Err("expected initial version and two patches".into());
    };
    assert_eq!(first_draft["versionNumber"], 2);
    assert_eq!(second_draft["versionNumber"], 3);
    assert_eq!(second_draft["instructions"], "first patch");
    assert_eq!(second_draft["description"], "second patch");
    assert_eq!(second.1["resolvedVersionId"], second_draft["id"]);
    app.assert_active(&active).await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_version_create_and_restore_allocate_distinct_numbers() -> Result<(), TestError>
{
    let app = Mounted::start().await?;
    let initial = app.seed_agent().await?;
    let (status, patched) = app
        .send(
            Method::PATCH,
            AGENT,
            Some(json!({"instructions":"later draft"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    app.install(INSERT_GATE).await?;
    let restore = format!("{VERSIONS}/{initial}/restore");
    let (appended, restored) = app
        .ordered(
            (Method::POST, VERSIONS, Some(json!({}))),
            (Method::POST, &restore, None),
        )
        .await?;
    assert_eq!(appended.0, StatusCode::OK, "{}", appended.1);
    assert_eq!(appended.1["versionNumber"], 3);
    assert_eq!(appended.1["instructions"], "later draft");
    assert_eq!(restored.0, StatusCode::OK, "{}", restored.1);
    assert_eq!(restored.1["versionNumber"], 4);
    assert_eq!(restored.1["instructions"], "initial instructions");
    assert_eq!(restored.1["changeMessage"], "Restored from version 1");
    assert_eq!(persisted_numbers(&app.pool).await?, [1, 2, 3, 4]);
    let (_, versions) = snapshot(&app.pool, "subject").await?;
    let [_, _, copied, restored_version] = versions.as_slice() else {
        return Err("expected four committed versions".into());
    };
    assert_eq!(copied["id"], appended.1["id"]);
    assert_eq!(copied["instructions"], "later draft");
    assert_eq!(restored_version["id"], restored.1["id"]);
    assert_eq!(restored_version["instructions"], "initial instructions");
    app.assert_active(&initial).await?;
    Ok(())
}

async fn assert_create_and_patch_rollback(
    trigger: &str,
    drop_trigger: &str,
) -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let active = app.seed_agent().await?;
    let draft = app.seed_draft().await?;
    let before = snapshot(&app.pool, "subject").await?;
    app.install(trigger).await?;
    let failure = (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
    );
    assert_eq!(
        app.send(Method::POST, AGENTS, Some(agent_body("rejected")))
            .await?,
        failure,
    );
    assert_eq!(snapshot(&app.pool, "rejected").await?, (None, vec![]));
    let patch = json!({"metadata":{"updated":true},"instructions":"new config","autoPublish":true});
    assert_eq!(
        app.send(Method::PATCH, AGENT, Some(patch.clone())).await?,
        failure
    );
    assert_eq!(snapshot(&app.pool, "subject").await?, before);
    app.assert_active(&active).await?;
    let (status, current) = app
        .send(Method::GET, &format!("{AGENT}?status=draft"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{current}");
    assert_eq!(current["resolvedVersionId"], draft);
    assert_eq!(current["instructions"], "initial instructions");
    assert_eq!(current["metadata"], json!({"original":true}));
    app.install(drop_trigger).await?;
    let (retry_status, retried) = app
        .send(Method::POST, AGENTS, Some(agent_body("rejected")))
        .await?;
    assert_eq!(retry_status, StatusCode::OK, "{retried}");
    let (created, versions) = snapshot(&app.pool, "rejected").await?;
    let created = created.ok_or("parent missing after successful retry")?;
    let [initial] = versions.as_slice() else {
        return Err("expected one initial version after successful retry".into());
    };
    assert_eq!(created["activeVersionId"], initial["id"]);
    assert_eq!(initial["versionNumber"], 1);
    let (status, updated) = app.send(Method::PATCH, AGENT, Some(patch)).await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["instructions"], "new config");
    assert_eq!(updated["metadata"], json!({"original":true,"updated":true}));
    assert_eq!(updated["activeVersionId"], updated["resolvedVersionId"]);
    assert_eq!(persisted_numbers(&app.pool).await?, [1, 2, 3]);
    Ok(())
}

#[tokio::test]
async fn restore_accepts_valid_older_and_fresh_snapshots() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let older_data = app.seed_agent().await?;
    let older_snapshot = sqlx::query_scalar::<_, Value>(
        r#"SELECT to_jsonb(v) FROM scarlett_agent_versions v WHERE id=$1"#,
    )
    .bind(&older_data)
    .fetch_one(&app.pool)
    .await?;
    assert_eq!(older_snapshot["description"], Value::Null);
    let restore = format!("{AGENTS}/subject/versions/{older_data}/restore");
    let (status, restored_older) = app.send(Method::POST, &restore, None).await?;
    assert_eq!(status, StatusCode::OK, "{restored_older}");
    assert_eq!(
        restored_older["model"],
        json!({"provider":"openai","name":"gpt-4o-mini"})
    );
    assert_eq!(restored_older["instructions"], "initial instructions");
    assert_eq!(restored_older["changeMessage"], "Restored from version 1");
    let (_, older_versions) = snapshot(&app.pool, "subject").await?;
    assert_eq!(older_versions.len(), 2);
    assert_eq!(older_versions[1]["model"], older_snapshot["model"]);
    assert_eq!(older_versions[1]["instructions"], "initial instructions");

    let fresh = json!({
        "id":"fresh-restore",
        "name":"Fresh",
        "description":"description",
        "instructions":"fresh instructions",
        "model":{"provider":"openai","name":"gpt-4o"},
        "defaultOptions":{"temperature":0.2},
        "browser":false
    });
    let (status, created) = app.send(Method::POST, AGENTS, Some(fresh)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let initial = created["activeVersionId"]
        .as_str()
        .ok_or("missing initial version")?;
    let restore = format!("{AGENTS}/fresh-restore/versions/{initial}/restore");
    let (status, restored_fresh) = app.send(Method::POST, &restore, None).await?;
    assert_eq!(status, StatusCode::OK, "{restored_fresh}");
    assert_eq!(restored_fresh["name"], "Fresh");
    assert_eq!(restored_fresh["description"], "description");
    assert_eq!(restored_fresh["instructions"], "fresh instructions");
    assert_eq!(
        restored_fresh["model"],
        json!({"provider":"openai","name":"gpt-4o"})
    );
    assert_eq!(restored_fresh["defaultOptions"], json!({"temperature":0.2}));
    assert!(restored_fresh.get("browser").is_none());
    let (_, fresh_versions) = snapshot(&app.pool, "fresh-restore").await?;
    assert_eq!(fresh_versions.len(), 2);
    assert_eq!(
        fresh_versions[1]["model"],
        json!({"provider":"openai","name":"gpt-4o"})
    );
    assert_eq!(
        fresh_versions[1]["defaultOptions"],
        json!({"temperature":0.2})
    );
    Ok(())
}

#[tokio::test]
async fn restore_preserves_absent_model_from_initial_snapshot() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let (status, created) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id": "no-model-restore",
                "name": "No model",
                "instructions": "initial instructions"
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert!(created.get("model").is_none());
    let initial = created["activeVersionId"]
        .as_str()
        .ok_or("missing initial version")?;
    let initial_snapshot = sqlx::query_scalar::<_, Value>(
        r#"SELECT to_jsonb(v) FROM scarlett_agent_versions v WHERE id=$1"#,
    )
    .bind(initial)
    .fetch_one(&app.pool)
    .await?;
    assert_eq!(initial_snapshot["model"], json!({}));

    let restore = format!("{AGENTS}/no-model-restore/versions/{initial}/restore");
    let (status, restored) = app.send(Method::POST, &restore, None).await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert!(restored.get("model").is_none());
    assert_eq!(restored["instructions"], "initial instructions");
    assert_eq!(restored["changeMessage"], "Restored from version 1");

    let (_, versions) = snapshot(&app.pool, "no-model-restore").await?;
    assert_eq!(versions.len(), 2);
    let restored_version = versions
        .iter()
        .find(|version| version["id"] == restored["id"])
        .ok_or("restored version was not persisted")?;
    assert_eq!(restored_version["versionNumber"], 2);
    assert_eq!(restored_version["model"], initial_snapshot["model"]);

    let (status, readback) = app
        .send(Method::GET, "/api/stored/agents/no-model-restore", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{readback}");
    assert!(readback.get("model").is_none());
    Ok(())
}

#[tokio::test]
async fn restore_rejects_invalid_persisted_snapshot_without_appending_version()
-> Result<(), TestError> {
    let app = Mounted::start().await?;
    let version = app.seed_agent().await?;
    sqlx::query("UPDATE scarlett_agent_versions SET model=$2 WHERE id=$1")
        .bind(&version)
        .bind(json!("qwen4-35b-a3b"))
        .execute(&app.pool)
        .await?;
    let before = persisted_numbers(&app.pool).await?;
    let restore = format!("{VERSIONS}/{version}/restore");
    let (status, body) = app.send(Method::POST, &restore, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(persisted_numbers(&app.pool).await?, before);
    Ok(())
}

#[tokio::test]
async fn create_rejects_invalid_config_without_writing_rows() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let invalid = json!({
        "id":"invalid-instructions",
        "name":"Invalid Instructions",
        "instructions":45,
        "model":{"provider":"openai","name":"gpt-4o-mini"}
    });
    let (status, body) = app.send(Method::POST, AGENTS, Some(invalid)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        snapshot(&app.pool, "invalid-instructions").await?,
        (None, vec![])
    );
    let invalid_model = json!({
        "id":"invalid-model",
        "name":"Invalid Model",
        "instructions":"ok",
        "model":"qwen4-35b-a3b"
    });
    let (status, body) = app.send(Method::POST, AGENTS, Some(invalid_model)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(snapshot(&app.pool, "invalid-model").await?, (None, vec![]));
    let valid = agent_body("valid-create");
    let (status, created) = app.send(Method::POST, AGENTS, Some(valid)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["instructions"], "initial instructions");
    assert_eq!(snapshot(&app.pool, "valid-create").await?.1.len(), 1);
    Ok(())
}

#[tokio::test]
async fn stored_agent_versions_order_by_created_at_ascending_returns_requested_page()
-> Result<(), TestError> {
    let app = Mounted::start().await?;
    let mut created = vec![app.seed_agent().await?];
    for _ in 0..2 {
        let (status, version) = app.send(Method::POST, VERSIONS, Some(json!({}))).await?;
        assert_eq!(status, StatusCode::OK, "{version}");
        created.push(version["id"].as_str().unwrap().to_owned());
    }
    for (position, id) in created.iter().enumerate() {
        let day = [2_i32, 0, 1][position];
        sqlx::query("UPDATE scarlett_agent_versions SET \"createdAt\" = make_timestamp(2026, 12, 21, 12, 0, 0) + ($2::int * interval '1 day') WHERE id = $1")
            .bind(id)
            .bind(day)
            .execute(&app.pool)
            .await?;
    }
    let order = "orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC";
    let (status, first) = app
        .send(
            Method::GET,
            &format!("{VERSIONS}?page=0&perPage=1&{order}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["total"], 3);
    assert_eq!(first["page"], 0);
    assert_eq!(first["perPage"], 1);
    assert_eq!(first["hasMore"], true);
    assert_eq!(first["versions"].as_array().map(Vec::len), Some(1));
    assert_eq!(first["versions"][0]["id"], created[1]);
    assert!(first["versions"][0]["versionNumber"].is_number());
    assert!(first["versions"][0]["createdAt"].is_string());

    let (status, second) = app
        .send(
            Method::GET,
            &format!("{VERSIONS}?page=1&perPage=1&{order}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["total"], 3);
    assert_eq!(second["page"], 1);
    assert_eq!(second["perPage"], 1);
    assert_eq!(second["hasMore"], true);
    assert_eq!(second["versions"].as_array().map(Vec::len), Some(1));
    assert_eq!(second["versions"][0]["id"], created[2]);

    let (status, last) = app
        .send(
            Method::GET,
            &format!("{VERSIONS}?page=2&perPage=1&{order}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{last}");
    assert_eq!(last["total"], 3);
    assert_eq!(last["page"], 2);
    assert_eq!(last["perPage"], 1);
    assert_eq!(last["hasMore"], false);
    assert_eq!(last["versions"].as_array().map(Vec::len), Some(1));
    assert_eq!(last["versions"][0]["id"], created[0]);

    let (status, form_exploded) = app
        .send(
            Method::GET,
            &format!("{VERSIONS}?field=createdAt&direction=ASC&perPage=1"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{form_exploded}");
    assert_eq!(form_exploded["versions"][0]["id"], created[1]);

    let (status, default_field_ascending) = app
        .send(
            Method::GET,
            &format!("{VERSIONS}?orderBy%5Bdirection%5D=ASC"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{default_field_ascending}");
    assert_eq!(default_field_ascending["versions"][0]["versionNumber"], 1);
    assert_eq!(default_field_ascending["versions"][0]["id"], created[0]);

    for query in [
        "orderBy%5Bfield%5D=updatedAt",
        "orderBy%5Bfield%5D=createdAt&orderBy%5Bfield%5D=versionNumber",
        "field=createdAt&orderBy%5Bfield%5D=versionNumber",
        "perPage=0",
        "page=-1",
        "page=not-int",
        "perPage=not-int",
        "page=9007199254740991&perPage=9007199254740991",
    ] {
        let (status, _) = app
            .send(Method::GET, &format!("{VERSIONS}?{query}"), None)
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "query {query}");
    }
    Ok(())
}
#[tokio::test]
async fn create_and_patch_roll_back_when_version_insert_fails() -> Result<(), TestError> {
    assert_create_and_patch_rollback(
        FAIL_INSERT,
        "DROP TRIGGER fail_version_insert ON scarlett_agent_versions",
    )
    .await
}

#[tokio::test]
async fn create_and_patch_roll_back_when_publish_fails() -> Result<(), TestError> {
    assert_create_and_patch_rollback(
        FAIL_PUBLISH,
        "DROP TRIGGER fail_agent_publish ON scarlett_agents",
    )
    .await
}

#[tokio::test]
async fn draft_agent_is_patchable_deletable_and_publishable() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let (status, created) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id":"drafted","name":"Drafted","autoPublish":false,
                "instructions":"draft instructions",
                "model":{"provider":"openai","name":"gpt-4o-mini"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["status"], "draft");

    let (status, patched) = app
        .send(
            Method::PATCH,
            "/api/stored/agents/drafted",
            Some(json!({"instructions":"draft instructions v2"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["status"], "draft", "patch must not publish");
    assert_eq!(patched["instructions"], "draft instructions v2");

    let version_id = patched["resolvedVersionId"]
        .as_str()
        .ok_or("missing resolved version")?
        .to_owned();
    let (status, activated) = app
        .send(
            Method::POST,
            &format!("/api/stored/agents/drafted/versions/{version_id}/activate"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(activated["activeVersionId"], version_id);
    let (status, published) = app
        .send(Method::GET, "/api/stored/agents/drafted", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["status"], "published");

    let (status, deleted) = app
        .send(Method::DELETE, "/api/stored/agents/drafted", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    Ok(())
}

#[tokio::test]
async fn draft_agent_can_be_deleted_directly() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let (status, created) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id":"draft-only","name":"Draft Only","autoPublish":false,
                "instructions":"never published",
                "model":{"provider":"openai","name":"gpt-4o-mini"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, deleted) = app
        .send(Method::DELETE, "/api/stored/agents/draft-only", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_agents WHERE id='draft-only'")
            .fetch_one(&app.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
async fn deleting_referenced_agent_returns_conflict_with_dependents() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let (status, target) = app
        .send(Method::POST, AGENTS, Some(agent_body("ref-target")))
        .await?;
    assert_eq!(status, StatusCode::OK, "{target}");
    let (status, user) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id":"ref-user","name":"Ref User",
                "instructions":"delegates",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "agents":{"ref-target":{"id":"ref-target","name":"Agent"}}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{user}");
    let (status, refused) = app
        .send(Method::DELETE, "/api/stored/agents/ref-target", None)
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|message| message.contains("ref-user")),
        "{refused}"
    );
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_agents WHERE id='ref-target'")
            .fetch_one(&app.pool)
            .await?;
    assert_eq!(remaining, 1, "referenced agent must survive");
    let (status, removed) = app
        .send(Method::DELETE, "/api/stored/agents/ref-user", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{removed}");
    let (status, deleted) = app
        .send(Method::DELETE, "/api/stored/agents/ref-target", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    Ok(())
}

#[tokio::test]
async fn create_rejects_unknown_model_provider() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    let (status, rejected) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id":"bad-provider","name":"Bad Provider",
                "instructions":"x",
                "model":{"provider":"nonexistent-provider-xyz","name":"gpt-4o-mini"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert!(
        rejected["issues"][0]["message"]
            .as_str()
            .is_some_and(|message| message.contains("nonexistent-provider-xyz")),
        "{rejected}"
    );
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_agents WHERE id='bad-provider'")
            .fetch_one(&app.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
async fn create_accepts_custom_and_gateway_providers() -> Result<(), TestError> {
    let app = Mounted::start().await?;
    sqlx::query(
        "INSERT INTO user_custom_providers (id,org_id,user_id,created_by,provider_id,name,url,api_key,auth_scheme,models,created_at,updated_at) \
         VALUES ('e1000000-0000-4000-8000-0000000000c1','local','local','local','edge-relay','Edge Relay','https://edge.example','sk-test','bearer','[\"fast\"]'::jsonb,now(),now()) \
         ON CONFLICT (org_id,user_id,provider_id) DO NOTHING",
    )
    .execute(&app.pool)
    .await?;
    let (status, created) = app
        .send(
            Method::POST,
            AGENTS,
            Some(json!({
                "id":"custom-provider","name":"Custom Provider",
                "instructions":"x",
                "model":{"provider":"edge-relay","name":"fast"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, patched) = app
        .send(
            Method::PATCH,
            "/api/stored/agents/custom-provider",
            Some(json!({"model":{"provider":"also-missing","name":"m"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{patched}");
    let (status, deleted) = app
        .send(Method::DELETE, "/api/stored/agents/custom-provider", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    Ok(())
}
