use axum::{
    extract::{Extension, Request},
    http::{HeaderMap, Method},
    response::Response,
};
use sqlx::PgPool;

use super::{ProjectReads, local_mutation_request};

#[path = "factory-scarlett-api-stored-resources/body.rs"]
mod body;
#[path = "factory-scarlett-api-stored-resources/kind.rs"]
mod kind;
#[path = "factory-scarlett-api-stored-resources/listing.rs"]
mod listing;
#[path = "factory-scarlett-api-stored-resources/operations.rs"]
mod operations;
#[path = "factory-scarlett-api-stored-resources/problem.rs"]
mod problem;
#[path = "factory-scarlett-api-stored-resources/query.rs"]
mod query;
#[path = "factory-scarlett-api-stored-resources/scope.rs"]
mod scope;
#[path = "factory-scarlett-api-stored-resources/store.rs"]
mod store;
#[path = "factory-scarlett-api-stored-resources/validate.rs"]
mod validate;

use kind::Kind;
use operations::{Call, Reply};
use problem::Problem;
pub(super) use scope::requested_project;

const ISOLATION: &str = include_str!("../../../../migrations/0350-stored-mcp-prompt-isolation.sql");

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    super::factory_scarlett_api_stored_agents::ensure_schema(pool).await?;
    super::factory_scarlett_api_stored_extra::ensure_schema(pool).await?;
    for ddl in [
        "CREATE TABLE IF NOT EXISTS scarlett_prompt_blocks (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_prompt_block_versions (id TEXT PRIMARY KEY NOT NULL,\"blockId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,content TEXT NOT NULL,rules JSONB,\"requestContextSchema\" JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_scorer_definitions (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,\"organizationId\" TEXT,\"projectId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_scorer_definition_versions (id TEXT PRIMARY KEY NOT NULL,\"scorerDefinitionId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,type TEXT NOT NULL,model JSONB,instructions TEXT,\"scoreRange\" JSONB,\"presetConfig\" JSONB,\"defaultSampling\" JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_prompt_block_versions_block_version ON scarlett_prompt_block_versions (\"blockId\", \"versionNumber\")",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_scorer_definition_versions_def_version ON scarlett_scorer_definition_versions (\"scorerDefinitionId\", \"versionNumber\")",
    ] {
        sqlx::query(ddl).execute(pool).await?;
    }
    sqlx::raw_sql(ISOLATION).execute(pool).await?;
    Ok(())
}

async fn answer(
    pool: &PgPool,
    kind: Kind,
    segments: &[&str],
    request: Request,
) -> Result<Reply, Problem> {
    if !local_mutation_request(&request) {
        return Err(Problem::Unauthorized);
    }
    let scope = scope::Scope::requested(&request)?;
    let action = match request.method() {
        &Method::GET => "read",
        &Method::DELETE => "delete",
        &Method::POST if request.uri().path().ends_with("/activate") => "publish",
        _ => "write",
    };
    scope
        .stored
        .permit(kind.stored_resource(), action, request.headers())
        .map_err(|response| Problem::Forbidden(*response))?;
    Call { pool, kind, scope }.dispatch(segments, request).await
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers: HeaderMap = request.headers().clone();
    let path = request.uri().path().to_owned();
    let Some((kind, tail)) = Kind::from_path(&path) else {
        return super::factory_route_registry::not_found(&headers);
    };
    if request.method() == Method::OPTIONS {
        return super::factory_health::options(&headers);
    }
    let decoded = tail
        .split('/')
        .skip(1)
        .map(crate::factory_spa::percent_decode)
        .collect::<Option<Vec<_>>>();
    let segments = match &decoded {
        Some(segments) => segments.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
        None => return super::factory_route_registry::not_found(&headers),
    };
    if segments
        .iter()
        .any(|segment| segment.is_empty() || segment.contains('\0'))
    {
        return super::factory_route_registry::not_found(&headers);
    }
    match answer(&storage.pool, kind, &segments, request).await {
        Ok(reply) => reply.respond(&headers),
        Err(problem) => problem.respond(&headers),
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-stored-resources/contract_tests.rs"]
mod contract_tests;
#[cfg(test)]
#[path = "factory-scarlett-api-stored-resources-tests.rs"]
mod stored_resource_tests;
#[cfg(test)]
#[path = "factory-scarlett-api-stored-resources/test_support.rs"]
pub(super) mod test_support;
#[cfg(test)]
#[path = "factory-scarlett-api-stored-resources/validation_tests.rs"]
mod validation_tests;
