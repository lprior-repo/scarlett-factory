use super::*;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
    routing::{get as route_get, post},
};
use std::{collections::HashMap, sync::Mutex};

type Calls = Arc<Mutex<Vec<Value>>>;

async fn configs(headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    if headers["x-api-key"] != "test-project" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let toolkit = &query["toolkit_slug"];
    let mut item = json!({"id":format!("config_{toolkit}"),"status":"ENABLED","toolkit":{"slug":toolkit},
        "expected_input_fields":[{"name":"subdomain","type":"string","displayName":"Site","required":true,"description":"Site name","user_visible":true},
        {"name":"internal","type":"string","displayName":"Hidden","required":false,"description":"Private","user_visible":false}],"credentials":{"redacted":"internal"}});
    let items = match toolkit.as_str() {
        "ambiguous" => vec![item.clone(), item],
        "disabled" => {
            item["status"] = json!("DISABLED");
            vec![item]
        }
        "redirect" => {
            return Redirect::temporary("/api/v3.1/auth_configs?toolkit_slug=sample")
                .into_response();
        }
        "large" => return "x".repeat(4 * 1024 * 1024 + 1).into_response(),
        _ => vec![item],
    };
    Json(json!({"items":items})).into_response()
}

async fn link(State(calls): State<Calls>, Json(body): Json<Value>) -> Response {
    match body["auth_config_id"].as_str() {
        Some("config_bad") => {
            return Json(json!({"connected_account_id":"ca_bad","redirect_url":"javascript:bad"}))
                .into_response();
        }
        Some("config_down") => {
            return (StatusCode::UNAUTHORIZED, "private provider error").into_response();
        }
        _ => {}
    }
    let mut calls = calls.lock().unwrap();
    calls.push(body);
    let id = format!("ca_{}", calls.len());
    (StatusCode::CREATED, Json(json!({"connected_account_id":id,"redirect_url":format!("https://connect.example/{id}"),"link_token":"internal"}))).into_response()
}

fn account(id: &str) -> Value {
    let status = match id {
        "ca_1" => "INITIATED",
        "ca_expired" => "EXPIRED",
        _ => "ACTIVE",
    };
    json!({"id":id,"toolkit":{"slug":"sample"},"status":status,"is_disabled":id == "ca_disabled","data":{"private":"internal"}})
}

async fn accounts(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
    let items = query["connected_account_ids"]
        .split(',')
        .filter(|id| *id != "ca_removed")
        .map(account)
        .collect::<Vec<_>>();
    Json(json!({"items":items,"next_cursor":null}))
}

pub(super) struct Fixture {
    _db: ReplayDb,
    _registry: tempfile::TempDir,
    server: tokio::task::JoinHandle<()>,
    calls: Calls,
    config: ProviderRegistryConfig,
    pool: sqlx::PgPool,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    pub(super) async fn start() -> Self {
        let db = start_db().await;
        let pool = storage_at(&db.url()).pool;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("registry.json");
        let toolkits = [
            "sample",
            "ambiguous",
            "disabled",
            "bad",
            "down",
            "large",
            "redirect",
        ]
        .map(|slug| json!({"slug":slug}));
        let registry = json!({"processorProviders":{},"toolProviders":{"composio":{
            "info":{"id":"composio","name":"Composio"},"capabilities":{"batchConnectionStatus":true},
            "sharedConnections":{"acl":{"allowedUserIds":["local"]}},"toolkits":{"data":toolkits},
            "authStatus":{"ca_private":"completed"},"connections":{"sample":{"items":[{"connectionId":"fake"}]}}
        }}});
        tokio::fs::write(&path, serde_json::to_vec(&registry).unwrap())
            .await
            .unwrap();
        let calls = Calls::default();
        let service = Router::new()
            .route("/api/v3.1/auth_configs", route_get(configs))
            .route("/api/v3.1/connected_accounts/link", post(link))
            .route(
                "/api/v3.1/connected_accounts/{id}",
                route_get(|Path(id): Path<String>| async move { Json(account(&id)) })
                    .delete(|headers: HeaderMap| async move {
                        assert!(headers.get("x-api-key").is_some_and(|key| key == "test-project"));
                        StatusCode::NO_CONTENT
                    }),
            )
            .route("/api/v3.1/connected_accounts", route_get(accounts))
            .route("/api/v3.1/tools/{slug}", route_get(|Path(slug): Path<String>| async move {
                Json(json!({"slug":slug,"toolkit":{"slug":"sample"}}))
            }))
            .route("/api/v3.1/tools/execute/{slug}", post(|Path(slug): Path<String>, Json(body): Json<Value>| async move {
                Json(json!({"successful":true,"data":{"tool":slug,"account":body["connected_account_id"],"result":body["arguments"]["value"]}}))
            }))
            .with_state(calls.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config =
            ProviderRegistryConfig::new(Some(path)).with_composio(listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
        Self {
            _db: db,
            _registry: dir,
            pool,
            calls,
            config,
            server,
        }
    }

    pub(super) fn db_url(&self) -> String {
        self._db.url()
    }

    pub(super) fn router(&self) -> Router {
        mounted(&self._db.url(), self.config.clone())
    }
}

const AUTHORIZE: &str = "/api/tool-providers/composio/authorize";
const BATCH: &str = "/api/tool-providers/composio/connection-status";
const LIST: &str = "/api/tool-providers/composio/connections?toolkit=sample";

#[tokio::test]
async fn oauth_links_persist_across_routers_and_reauthorization_preserves_the_pin() {
    let fixture = Fixture::start().await;
    let router = fixture.router();
    assert_eq!(
        get(
            &router,
            "/api/tool-providers/composio/connection-fields?toolkit=sample"
        )
        .await,
        (
            StatusCode::OK,
            json!({"fields":[{"name":"subdomain","displayName":"Site","description":"Site name","type":"string","required":true}]})
        )
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            AUTHORIZE,
            json!({"toolkit":"sample","label":"Office","config":{"subdomain":"team"}})
        )
        .await,
        (
            StatusCode::OK,
            json!({"authId":"ca_1","url":"https://connect.example/ca_1"})
        )
    );
    let router = fixture.router();
    assert_eq!(
        get(&router, "/api/tool-providers/composio/auth-status/ca_1").await,
        (StatusCode::OK, json!({"status":"pending"}))
    );
    assert_eq!(
        get(&router, LIST).await,
        (
            StatusCode::OK,
            json!({"items":[{"connectionId":"ca_1","status":"pending","authorId":"local","scope":"per-author","label":"Office"}],"pagination":{"page":1,"perPage":50,"hasMore":false}})
        )
    );
    let request = json!({"items":[{"connectionId":"ca_1","toolkit":"sample"}]});
    assert_eq!(
        send_json(&router, Method::POST, BATCH, request.clone())
            .await
            .1,
        json!({"items":{"ca_1":{"connected":false}}})
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            AUTHORIZE,
            json!({"toolkit":"sample","connectionId":"ca_1","label":"Work"})
        )
        .await,
        (
            StatusCode::OK,
            json!({"authId":"ca_2","url":"https://connect.example/ca_2"})
        )
    );
    let router = fixture.router();
    assert_eq!(
        get(&router, "/api/tool-providers/composio/auth-status/ca_2").await,
        (StatusCode::OK, json!({"status":"completed"}))
    );
    assert_eq!(
        get(&router, "/api/tool-providers/composio/auth-status/ca_1")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(&router, Method::POST, BATCH, request).await.1,
        json!({"items":{"ca_1":{"connected":true}}})
    );
    assert_eq!(
        get(&router, LIST).await.1["items"],
        json!([{"connectionId":"ca_1","status":"active","authorId":"local","scope":"per-author","label":"Work"}])
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            AUTHORIZE,
            json!({"toolkit":"sample","scope":"shared"})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        get(&router, &format!("{LIST}&scope=shared")).await.1["items"],
        json!([{"connectionId":"ca_3","status":"active","authorId":"shared","scope":"shared","label":null}])
    );
    assert_eq!(
        get(&router, &format!("{LIST}&perPage=1")).await.1["pagination"]["hasMore"],
        true
    );
    assert_eq!(
        get(&router, &format!("{LIST}&perPage=1&page=2")).await.1["items"][0]["connectionId"],
        "ca_1"
    );
    for page in ["page=0", "perPage=0", "perPage=-1", "perPage=1e30"] {
        assert_eq!(
            get(&router, &format!("{LIST}&{page}")).await.0,
            StatusCode::BAD_REQUEST,
            "{page}"
        );
    }
    assert_eq!(
        *fixture.calls.lock().unwrap(),
        vec![
            json!({"user_id":"local","auth_config_id":"config_sample","connection_data":{"subdomain":"team"}}),
            json!({"user_id":"ca_1","auth_config_id":"config_sample"}),
            json!({"user_id":"shared","auth_config_id":"config_sample","experimental":{"account_type":"SHARED","acl_config_for_shared":{"allowed_user_ids":["local"]}}})
        ]
    );
    assert_eq!(
        delete(&router, "/api/tool-providers/composio/connections/ca_1")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        get(&router, "/api/tool-providers/composio/auth-status/ca_2")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn account_status_requires_a_matching_owner_toolkit_and_live_enabled_account() {
    let fixture = Fixture::start().await;
    sqlx::query(r#"INSERT INTO scarlett_tool_provider_connections ("authorId","providerId","connectionId",toolkit,scope,org_id,project_id,"createdAt","updatedAt")
        SELECT owner,'composio',id,'sample',scope,'local','00000000-0000-4000-8000-000000000001',now(),now() FROM (VALUES ('local','ca_disabled','per-author'),('local','ca_expired','per-author'),
        ('local','ca_removed','per-author'),('another','ca_private','per-author'),('shared','ca_shared','shared'),('another','ca_spoof','shared')) AS seed(owner,id,scope)"#)
        .execute(&fixture.pool).await.unwrap();
    let router = fixture.router();
    let items = [
        "ca_disabled",
        "ca_expired",
        "ca_removed",
        "ca_private",
        "ca_shared",
        "ca_spoof",
    ]
    .map(|id| json!({"connectionId":id,"toolkit":"sample"}));
    assert_eq!(
        send_json(&router, Method::POST, BATCH, json!({"items":items})).await,
        (
            StatusCode::OK,
            json!({"items":{
        "ca_disabled":{"connected":false},"ca_expired":{"connected":false},"ca_removed":{"connected":false},"ca_private":{"connected":false},"ca_shared":{"connected":true},"ca_spoof":{"connected":false}}})
        )
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            BATCH,
            json!({"items":[{"connectionId":"ca_shared","toolkit":"other"}]})
        )
        .await
        .1,
        json!({"items":{"ca_shared":{"connected":false}}})
    );
    assert_eq!(
        get(
            &router,
            "/api/tool-providers/composio/auth-status/ca_expired"
        )
        .await
        .1,
        json!({"status":"failed"})
    );
    assert_eq!(
        get(
            &router,
            "/api/tool-providers/composio/auth-status/ca_private"
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    for id in ["ca_private", "ca_shared", "ca_spoof"] {
        assert_eq!(
            send_json(
                &router,
                Method::POST,
                AUTHORIZE,
                json!({"toolkit":"sample","connectionId":id})
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }
    assert!(fixture.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn connected_tool_execution_uses_only_the_project_account_and_matching_toolkit() {
    let fixture = Fixture::start().await;
    sqlx::query(r#"INSERT INTO scarlett_tool_provider_connections ("authorId","providerId","connectionId",toolkit,scope,org_id,project_id,"createdAt","updatedAt")
        VALUES ('local','composio','ca_active','sample','per-author','local','00000000-0000-4000-8000-000000000001',now(),now()),
               ('local','composio','ca_other','other','per-author','local','00000000-0000-4000-8000-000000000001',now(),now()),
               ('local','composio','ca_legacy','sample','per-author',NULL,NULL,now(),now())"#)
        .execute(&fixture.pool).await.unwrap();
    let router = fixture.router();
    let path = "/api/tool-providers/composio/tools/SAMPLE_TOOL/execute";
    assert_eq!(send_json(&router, Method::POST, path, json!({"connectionId":"ca_active","arguments":{"value":42}})).await,
        (StatusCode::OK, json!({"data":{"tool":"SAMPLE_TOOL","account":"ca_active","result":42}})));
    for id in ["ca_other", "ca_legacy", "missing"] {
        assert_eq!(send_json(&router, Method::POST, path, json!({"connectionId":id,"arguments":{}})).await.0, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn provider_accounts_are_invisible_to_other_projects() {
    let fixture = Fixture::start().await;
    let router = fixture.router();
    assert_eq!(send_json(&router, Method::POST, AUTHORIZE, json!({"toolkit":"sample"})).await.0, StatusCode::OK);
    let other = "00000000-0000-4000-8000-000000000002";
    sqlx::query("INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Other',now(),now())")
        .bind(other).execute(&fixture.pool).await.unwrap();
    for (method, path, body) in [
        (Method::GET, LIST, None),
        (Method::GET, "/api/tool-providers/composio/auth-status/ca_1", None),
        (Method::POST, AUTHORIZE, Some(json!({"toolkit":"sample","connectionId":"ca_1"}))),
        (Method::POST, "/api/tool-providers/composio/tools/SAMPLE_TOOL/execute", Some(json!({"connectionId":"ca_1","arguments":{}}))),
        (Method::PATCH, "/api/tool-providers/composio/connections/ca_1", Some(json!({"label":"stolen"}))),
        (Method::DELETE, "/api/tool-providers/composio/connections/ca_1?force=true", None),
    ] {
        let request = axum::http::Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method).uri(path).header("origin", "http://localhost")
            .header("host", "localhost").header("x-scarlett-project", other)
            .header("content-type", "application/json")
            .body(Body::from(body.map_or_else(Vec::new, |value| serde_json::to_vec(&value).unwrap())))
            .unwrap();
        let (status, response) = json_response(router.clone().oneshot(request).await.unwrap()).await;
        if path == LIST {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(response["items"], json!([]));
        } else {
            assert!(matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN), "{status} {response}");
        }
    }
    assert_eq!(get(&router, LIST).await.1["items"][0]["connectionId"], "ca_1");
}

#[tokio::test]
async fn rejected_or_invalid_oauth_links_do_not_create_connections_or_expose_provider_errors() {
    let fixture = Fixture::start().await;
    let mut config = fixture.config.clone();
    config.composio = None;
    let no_key = mounted(&fixture._db.url(), config);
    assert_eq!(
        send_json(
            &no_key,
            Method::POST,
            AUTHORIZE,
            json!({"toolkit":"sample"})
        )
        .await
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let router = fixture.router();
    for body in [
        json!({"toolkit":"ambiguous"}),
        json!({"toolkit":"disabled"}),
        json!({"toolkit":"sample","config":{"internal":"secret"}}),
        json!({"toolkit":"sample","scope":"shared","config":{"subdomain":"team"}}),
    ] {
        assert_eq!(
            send_json(&router, Method::POST, AUTHORIZE, body).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    for toolkit in ["bad", "down", "large", "redirect"] {
        assert_eq!(
            send_json(&router, Method::POST, AUTHORIZE, json!({"toolkit":toolkit})).await,
            (
                StatusCode::BAD_GATEWAY,
                json!({"error":"Invalid or unavailable tool provider response"})
            ),
            "{toolkit}"
        );
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_tool_provider_connections WHERE \"providerId\"='composio'",
    )
    .fetch_one(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}
