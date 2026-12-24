use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Json, Router, routing::post};
use scarlett_runtime::turn::approval_park::ApprovalHub;
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};

use super::super::super::{
    lifecycle::{Session, ensure_thread},
    test_support::storage_at,
};
use super::super::{ProjectReads, TurnDisposition};
use super::fixture_runtime;

const PROJECT: &str = "b9100000-0000-4000-8000-000000000001";
const CONNECTION: &str = "b9100000-0000-4000-8000-000000000002";
const REPOSITORY: &str = "b9100000-0000-4000-8000-000000000003";
const SOURCE_SESSION: &str = "b9100000-0000-4000-8000-000000000004";
const PROVIDER: &str = "scope-fixture-provider";
const USER: &str = "scope-fixture-user";
const SESSION: &str = "scope-fixture-session";
const THREAD: &str = SESSION;
const API_KEY: &str = "scope-fixture-private-key";
const MODEL: &str = "scope-fixture-provider/alpha";
const STREAM: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"unexpected provider effect\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

struct ProviderServer {
    url: String,
    requests: Arc<AtomicUsize>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Drop for ProviderServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn provider_server() -> TestResult<ProviderServer> {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let router = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    STREAM,
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(ProviderServer {
        url: format!("http://{address}/v1"),
        requests,
        task,
    })
}

async fn scoped_storage(provider_url: &str) -> TestResult<(replay_db_rs::ReplayDb, ProjectReads)> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let mut storage = storage_at(&db.url());
    storage.integrations = &["github"];
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    crate::units::factory_custom_provider_readiness::ensure_schema(&storage.pool).await?;
    sqlx::raw_sql(&format!(
        r#"INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,default_model_id,created_at,updated_at)
         VALUES ('{PROJECT}','local','local','credential scope revocation','user','{MODEL}',now(),now());
         INSERT INTO factory_project_source_control_connections
         (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
         VALUES ('{CONNECTION}','{PROJECT}','github','fixture','local',now());
         INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at)
         VALUES ('{REPOSITORY}','{CONNECTION}','repo-fixture',now(),now());
         INSERT INTO source_control_sessions
         (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,sandbox_workdir,materialized_at,created_at,updated_at)
         VALUES ('{SOURCE_SESSION}','{SESSION}','{REPOSITORY}','{PROJECT}','local','{USER}','work','main','shared','/unused',now(),now(),now());
         INSERT INTO user_default_models (id,org_id,user_id,model_id,thinking_level,model_packs,default_model_pack_id,updated_at)
         VALUES ('b9100000-0000-4000-8000-000000000007','local','{USER}','{MODEL}','medium',
                 '[{{"id":"scope-pack","name":"Scope pack","models":[{{"modelId":"{MODEL}","thinkingLevel":"medium"}}]}}]'::jsonb,
                 'scope-pack',now());"#
    ))
    .execute(&storage.pool)
    .await?;
    ensure_thread(&storage.pool, THREAD, PROJECT, REPOSITORY).await?;
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb WHERE id=$1"#)
        .bind(THREAD)
        .bind(json!({
            "factorySessionId": SESSION,
            "currentModelId": MODEL,
            "factoryModelSelection": {"kind":"pack", "packId":"scope-pack"}
        }))
        .execute(&storage.pool)
        .await?;
    let user_key = storage.sandbox_env_key.encrypt(&API_KEY)?;
    let factory_key = storage
        .sandbox_env_key
        .encrypt(&"factory-scope-private-key")?;
    for (table, id, owner, key) in [
        (
            "user_custom_providers",
            "b9100000-0000-4000-8000-000000000005",
            Some(USER),
            user_key,
        ),
        (
            "custom_providers",
            "b9100000-0000-4000-8000-000000000006",
            Some("local"),
            factory_key,
        ),
    ] {
        let query = match table {
            "user_custom_providers" => {
                "INSERT INTO user_custom_providers (id,org_id,user_id,created_by,provider_id,name,url,api_key,auth_scheme,models,created_at,updated_at) VALUES ($1::uuid,'local',$2,$3,'scope-fixture-provider','Scope fixture',$4,$5,'bearer','[\"alpha\"]'::jsonb,now(),now())"
            }
            _ => {
                "INSERT INTO custom_providers (id,org_id,created_by,provider_id,name,url,api_key,auth_scheme,models,created_at,updated_at) VALUES ($1::uuid,'local',$2,'scope-fixture-provider','Scope fixture',$3,$4,'bearer','[\"alpha\"]'::jsonb,now(),now())"
            }
        };
        if table == "user_custom_providers" {
            let owner = owner.expect("personal provider fixture has an owner");
            sqlx::query(query)
                .bind(id)
                .bind(owner)
                .bind(owner)
                .bind(provider_url)
                .bind(key)
                .execute(&storage.pool)
                .await?;
        } else {
            sqlx::query(query)
                .bind(id)
                .bind(owner.expect("factory provider fixture has an org owner"))
                .bind(provider_url)
                .bind(key)
                .execute(&storage.pool)
                .await?;
        }
    }
    Ok((db, storage))
}

async fn scope_change_before_send(revoke_user_credential: bool) -> TestResult {
    let provider = provider_server().await?;
    let (_db, storage) = scoped_storage(&provider.url).await?;
    let runtime = fixture_runtime(&storage, false);
    let (_shutdown, shutdown_receiver) = tokio::sync::watch::channel(false);
    let registry = super::super::super::lifecycle::Registry::new(shutdown_receiver);
    registry.shard(SESSION).lock().await.insert(
        SESSION.to_owned(),
        Session {
            resource: PROJECT.to_owned(),
            thread: THREAD.to_owned(),
            tags: serde_json::Map::new(),
            stream: None,
            hub: Arc::new(ApprovalHub::default()),
        },
    );

    let ready = runtime
        .ready_for_session(&registry, &storage, SESSION)
        .await
        .map_err(|error| std::io::Error::other(format!("readiness failed: {error:?}")))?;
    assert!(
        ready,
        "the fixture must have an authorized user-scoped provider before revocation"
    );
    let turn = runtime
        .start(
            &registry,
            &storage,
            SESSION,
            Some(THREAD),
            None,
            "scope-revocation-run",
            "Continue",
        )
        .await?;

    if revoke_user_credential {
        sqlx::query("DELETE FROM user_custom_providers WHERE org_id='local' AND user_id=$1 AND provider_id=$2")
            .bind(USER)
            .bind(PROVIDER)
            .execute(&storage.pool)
            .await?;
    } else {
        sqlx::query("UPDATE factory_projects SET model_scope='factory', updated_at=now() WHERE org_id='local' AND id=$1::uuid")
            .bind(PROJECT)
            .execute(&storage.pool)
            .await?;
    }

    let outcome = tokio::time::timeout(Duration::from_secs(5), turn).await?;
    let denial = match outcome {
        TurnDisposition::Unknown(detail) | TurnDisposition::Failed(detail) => detail,
        other => return Err(format!("revoked route unexpectedly completed: {other:?}").into()),
    };
    let expected = if revoke_user_credential {
        "session model authorization unavailable"
    } else {
        "session model authorization changed"
    };
    assert!(
        denial.contains(expected),
        "unexpected denial for a changed credential scope: {denial}"
    );
    assert_eq!(
        provider.requests.load(Ordering::SeqCst),
        0,
        "revocation after readiness must be rechecked before sending to the provider"
    );
    Ok(())
}

#[tokio::test]
async fn changed_model_scope_is_reauthorized_before_loopback_provider_effect() -> TestResult {
    scope_change_before_send(false).await
}

#[tokio::test]
async fn revoked_scoped_provider_credential_is_denied_before_loopback_provider_effect() -> TestResult
{
    scope_change_before_send(true).await
}
