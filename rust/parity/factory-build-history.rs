use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

pub(super) enum Read {
    NotFound,
    NoBuilds,
}

impl Read {
    pub(super) fn body(&self) -> Value {
        match self {
            Self::NotFound => json!({ "error": "Project not found" }),
            Self::NoBuilds => json!({ "error": "no_builds" }),
        }
    }
}

const PROJECT_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_projects \
    WHERE id = $2::uuid AND org_id = $1)";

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
