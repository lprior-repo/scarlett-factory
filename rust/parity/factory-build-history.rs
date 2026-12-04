//! Build capability responses for Scarlett's local sandbox. Resolve the project
//! in the request's organization before reporting that the provider cannot build.

use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

/// Both native answers are `404`.
pub(super) enum Read {
    /// Malformed id, or no project of this organization with that id.
    NotFound,
    /// The project resolves, but the local provider has no build capability.
    NoBuilds,
}

impl Read {
    /// The JSON body the original sends for this answer.
    pub(super) fn body(&self) -> Value {
        match self {
            Self::NotFound => json!({ "error": "Project not found" }),
            Self::NoBuilds => json!({ "error": "no_builds" }),
        }
    }
}

const PROJECT_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_projects \
    WHERE id = $2::uuid AND org_id = $1)";

/// Start, history, and detail share the same project and capability checks. The
/// original checks capability before reading a detail route's build ID.
pub(super) async fn read(pool: &PgPool, org_id: &str, id: &str) -> Result<Read, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(Read::NotFound);
    }
    let exists: bool = sqlx::query_scalar(PROJECT_EXISTS_SQL)
        .bind(org_id)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(if exists {
        Read::NoBuilds
    } else {
        Read::NotFound
    })
}
