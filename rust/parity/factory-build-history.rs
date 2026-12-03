//! Build history for Scarlett's local sandbox. The project must resolve in the
//! request's organization before reporting that the provider has no build history.

use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

/// Both native answers are `404`.
pub(super) enum Read {
    /// Malformed id, or no project of this organization with that id.
    NotFound,
    /// The project resolves, but the local provider keeps no build history.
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

/// Answers both build routes. The collection and detail routes share this check, and the
/// detail route's build id never reaches it because the original checks the capability first.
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
