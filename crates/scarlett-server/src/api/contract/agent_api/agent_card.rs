use axum::{
    Json, Router,
    extract::{Extension, Path, Request},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};

use crate::units::{
    ProjectReads,
    contract::{ApiError, ApiPrincipal, ProjectScope, agent_api::stored_scope::StoredScope},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtocolVersion {
    V03,
    V1,
}

pub(crate) fn routes() -> Router {
    Router::new().route(
        "/api/.well-known/{agent_id}/agent-card.json",
        get(agent_card),
    )
}

async fn agent_card(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let Some(principal) = request.extensions().get::<ApiPrincipal>() else {
        let error = ApiError::unauthorized();
        return card_response(error.status(), error.encode_agent_api());
    };
    let Some(project) = request.extensions().get::<ProjectScope>() else {
        let error = ApiError::unauthorized();
        return card_response(error.status(), error.encode_agent_api());
    };
    let version = match protocol_version(request.headers()) {
        Ok(version) => version,
        Err(error) => {
            return card_response(
                StatusCode::BAD_REQUEST,
                Json(json!({"jsonrpc":"2.0","id":null,"error":error})).into_response(),
            );
        }
    };
    if agent_id.is_empty() {
        return card_response(
            StatusCode::BAD_REQUEST,
            ApiError::bad_request("Agent ID is required").encode_agent_api(),
        );
    }
    if agent_id.len() > 256 {
        return card_response(
            StatusCode::NOT_FOUND,
            ApiError::not_found(format!("Agent with id {agent_id} not found")).encode_agent_api(),
        );
    }
    let stored_scope =
        StoredScope::new(project.org_id(), project.project_id(), principal.user_id());
    let agent = match published_agent(&storage, &stored_scope, principal.user_id(), &agent_id).await
    {
        Ok(Some(agent)) => agent,
        Ok(None) => {
            return card_response(
                StatusCode::NOT_FOUND,
                ApiError::not_found(format!("Agent with id {agent_id} not found"))
                    .encode_agent_api(),
            );
        }
        Err(error) => {
            tracing::warn!(%error, "A2A agent card lookup failed");
            let error = ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Agent lookup failed");
            return card_response(error.status(), error.encode_agent_api());
        }
    };
    let origin = crate::units::public_origin::trusted_origin(request.headers());
    let url = origin.map_or_else(
        || format!("/api/a2a/{agent_id}"),
        |origin| format!("{origin}/api/a2a/{agent_id}"),
    );
    card_response(
        StatusCode::OK,
        Json(make_card(&agent, &agent_id, url, version)).into_response(),
    )
}

pub(super) async fn published_agent(
    storage: &ProjectReads,
    scope: &StoredScope,
    caller: &str,
    agent_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = built_in_agent(agent_id) {
        return Ok(Some(agent));
    }
    Ok(crate::units::stored_agents::get_resolved_in(
        &storage.pool,
        Some(scope),
        agent_id,
        "published",
    )
    .await?
    .filter(|agent| {
        agent["status"] == "published"
            && crate::units::agent_generate::visible(
                agent["authorId"].as_str(),
                agent["visibility"].as_str(),
                caller,
            )
    }))
}

fn built_in_agent(agent_id: &str) -> Option<Value> {
    crate::units::agents::rendered_agent("agentDetails", agent_id)
}

fn protocol_version(headers: &axum::http::HeaderMap) -> Result<ProtocolVersion, Value> {
    let Some(value) = headers.get("a2a-version") else {
        return Ok(ProtocolVersion::V03);
    };
    let value = value.to_str().unwrap_or_default().trim();
    match value {
        "" | "0.3" => Ok(ProtocolVersion::V03),
        "1.0" => Ok(ProtocolVersion::V1),
        _ => Err(json!({
            "code": -32009,
            "message": format!("Version not supported: {value}"),
            "data": {"version": value}
        })),
    }
}

fn card_response(status: StatusCode, mut response: Response) -> Response {
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("A2A-Version"));
    response
}

fn make_card(agent: &Value, agent_id: &str, url: String, version: ProtocolVersion) -> Value {
    let description = agent
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let skills = agent
        .get("tools")
        .and_then(Value::as_object)
        .map(|tools| {
            tools
                .iter()
                .map(|(key, tool)| {
                    let id = tool
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or(key.as_str());
                    let description = tool
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Tool: {id}"));
                    json!({
                        "id": id,
                        "name": id,
                        "description": description,
                        "tags": ["tool"]
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if version == ProtocolVersion::V1 {
        return json!({
            "name": agent_id,
            "description": description,
            "provider": {"organization":"Scarlett","url":"https://docs.example.com"},
            "version": "1.0",
            "supportedInterfaces": [
                {"url":url,"protocolBinding":"JSONRPC","protocolVersion":"0.3"},
                {"url":url,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}
            ],
            "capabilities": {
                "streaming":true,
                "pushNotifications":false,
                "extensions":[],
                "extendedAgentCard":false
            },
            "defaultInputModes":["text/plain"],
            "defaultOutputModes":["text/plain"],
            "skills":skills
        });
    }
    json!({
        "name": agent_id,
        "description": description,
        "url": url,
        "provider": {"organization":"Scarlett","url":"https://docs.example.com"},
        "version": "1.0",
        "protocolVersion":"0.3.0",
        "additionalInterfaces":[],
        "supportsAuthenticatedExtendedCard":false,
        "security":[],
        "securitySchemes":{},
        "capabilities": {
            "streaming":true,
            "pushNotifications":false,
            "stateTransitionHistory":false,
            "extensions":[]
        },
        "defaultInputModes":["text/plain"],
        "defaultOutputModes":["text/plain"],
        "skills":skills
    })
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error,
        net::{IpAddr, SocketAddr},
    };

    use axum::{
        body::Body,
        extract::Request,
        http::{HeaderMap, HeaderValue, StatusCode, header},
    };
    use jiff::{Timestamp, ToSpan as _};
    use sqlx::PgPool;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tower::ServiceExt as _;
    use uuid::Uuid;

    use super::{ProtocolVersion, built_in_agent, make_card, protocol_version, routes};
    use crate::{
        connection_metadata::ConnectionMetadata,
        units::{
            agent_controller::test_support,
            contract::{CredentialKind, CredentialStore, NewCredential, ProjectScope},
            gate,
        },
    };

    struct Fixture {
        pool: PgPool,
        schema: String,
        project: Uuid,
        foreign_project: Uuid,
    }

    impl Fixture {
        async fn new() -> Result<Self, Box<dyn Error>> {
            let url = std::env::var("DATABASE_URL")?;
            if std::env::var("SCARLETT_PG_TEST_URL").is_err() {
                return Err("SCARLETT_PG_TEST_URL is required".into());
            }
            let schema = format!("ma21_{}", Uuid::new_v4().simple());
            let options = url
                .parse::<PgConnectOptions>()?
                .options([("search_path", schema.as_str())]);
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .connect_with(options)
                .await?;
            sqlx::query(&format!("CREATE SCHEMA {schema}"))
                .execute(&pool)
                .await?;
            sqlx::raw_sql(include_str!(
                "../../../../../../migrations/0310-api-credentials.sql"
            ))
            .execute(&pool)
            .await?;
            sqlx::raw_sql(include_str!(
                "../../../../../../migrations/0430-agent-run-tools.sql"
            ))
            .execute(&pool)
            .await?;
            sqlx::raw_sql(include_str!(
                "../../../../../../migrations/0440-agent-run-tools-scope.sql"
            ))
            .execute(&pool)
            .await?;
            sqlx::query(
                "CREATE TABLE projects (\
                 id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
                 name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
            )
            .execute(&pool)
            .await?;
            let project = Uuid::new_v4();
            let foreign_project = Uuid::new_v4();
            for (id, org) in [(project, "local"), (foreign_project, "foreign")] {
                sqlx::query(
                    "INSERT INTO projects \
                     (id, org_id, created_by, name, created_at, updated_at) \
                     VALUES ($1, $2, 'fixture', 'fixture', now(), now())",
                )
                .bind(id)
                .bind(org)
                .execute(&pool)
                .await?;
            }
            Ok(Self {
                pool,
                schema,
                project,
                foreign_project,
            })
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let schema = self.schema.clone();
            let pool = self.pool.clone();
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(async move {
                    let _ = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
                        .execute(&pool)
                        .await;
                });
            });
        }
    }

    async fn mounted(
        fixture: &Fixture,
        project: Uuid,
        peer: IpAddr,
        token: Option<&str>,
    ) -> Result<axum::response::Response, Box<dyn Error>> {
        let host = if peer.is_loopback() {
            "localhost:4111"
        } else {
            "api.example.com"
        };
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri("/api/.well-known/code-agent/agent-card.json")
            .header(header::HOST, host)
            .header(header::ORIGIN, format!("http://{host}"))
            .header(ProjectScope::HEADER, project.to_string());
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let mut request = builder.body(Body::empty())?;
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(peer, 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        let mut storage = test_support::storage_at("postgres://factory@localhost/scarlett_test");
        storage.pool = fixture.pool.clone();
        let app = routes()
            .layer(axum::middleware::from_fn(gate::handle))
            .layer(axum::Extension(storage));
        Ok(app.oneshot(request).await?)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_card_enforces_loopback_project_and_remote_credentials()
    -> Result<(), Box<dyn Error>> {
        let fixture = Fixture::new().await?;
        let local = IpAddr::from([127, 0, 0, 1]);
        let remote = IpAddr::from([192, 0, 2, 1]);

        let response = mounted(&fixture, fixture.project, local, None).await?;
        assert_eq!(response.status(), StatusCode::OK);

        let response = mounted(&fixture, fixture.foreign_project, local, None).await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = mounted(&fixture, fixture.project, remote, None).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let token = ["card", "token"].join("-");
        CredentialStore::new(fixture.pool.clone())
            .insert(NewCredential {
                id: Uuid::new_v4(),
                token: &token,
                kind: CredentialKind::Token,
                org_id: "local",
                user_id: "remote-user",
                project_ids: &[fixture.project],
                default_project_id: None,
                run_id: None,
                sandbox_inventory: false,
                run_tools: false,
                expires_at: Timestamp::now()
                    .checked_add(1.hours())
                    .map_err(|_| "timestamp")?,
                created_at: Timestamp::now(),
            })
            .await?;
        let response = mounted(&fixture, fixture.project, remote, Some(&token)).await?;
        assert_eq!(response.status(), StatusCode::OK);
        Ok(())
    }

    #[test]
    fn protocol_versions_are_strict() {
        let mut headers = HeaderMap::new();
        assert_eq!(protocol_version(&headers).ok(), Some(ProtocolVersion::V03));
        headers.insert("a2a-version", HeaderValue::from_static(" 0.3 "));
        assert_eq!(protocol_version(&headers).ok(), Some(ProtocolVersion::V03));
        headers.insert("a2a-version", HeaderValue::from_static("1.0"));
        assert_eq!(protocol_version(&headers).ok(), Some(ProtocolVersion::V1));
        headers.insert("a2a-version", HeaderValue::from_static("2.0"));
        assert_eq!(protocol_version(&headers).unwrap_err()["code"], -32009);
    }

    #[test]
    fn built_in_card_advertises_mounted_execution() {
        let agent = built_in_agent("code-agent").unwrap_or_else(|| panic!("code agent"));
        let card = make_card(
            &agent,
            "code-agent",
            "/api/a2a/code-agent".to_owned(),
            ProtocolVersion::V03,
        );
        assert_eq!(card["name"], "code-agent");
        assert_eq!(card["capabilities"]["streaming"], true);
        assert_eq!(card["capabilities"]["pushNotifications"], false);
        assert!(
            card["skills"]
                .as_array()
                .is_some_and(|skills| !skills.is_empty())
        );
        assert!(built_in_agent("stored-agent").is_none());
    }

    #[test]
    fn v1_card_has_two_interfaces_and_no_legacy_url() {
        let agent = serde_json::json!({"instructions":"test instructions","tools":{}});
        let card = make_card(
            &agent,
            "code-agent",
            "http://localhost:4111/api/a2a/code-agent".to_owned(),
            ProtocolVersion::V1,
        );
        assert!(card.get("url").is_none());
        assert!(card.get("protocolVersion").is_none());
        assert_eq!(
            card["supportedInterfaces"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(card["supportedInterfaces"][1]["protocolVersion"], "1.0");
    }
}
