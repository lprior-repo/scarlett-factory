use serde_json::Value;
use sqlx::PgPool;

use super::factory_projects::{
    LEGACY_MODEL_PACK_ID, PackSet, column_thinking_level, legacy_pack_set,
};

macro_rules! select_defaults {
    () => {
        "SELECT model_id, thinking_level, model_packs, default_model_pack_id \
         FROM user_default_models WHERE org_id = $1 AND user_id = $2"
    };
}

#[derive(sqlx::FromRow)]
struct Row {
    model_id: String,
    thinking_level: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
}

pub(super) struct Defaults {
    pub model_id: Option<String>,
    pub thinking: Option<String>,
    pub packs: PackSet,
}

impl Defaults {
    fn empty() -> Self {
        Self {
            model_id: None,
            thinking: None,
            packs: PackSet::empty(),
        }
    }

    fn stored(row: Row) -> Self {
        let level = column_thinking_level(row.thinking_level.as_deref());
        let packs = PackSet {
            packs: row
                .model_packs
                .filter(|packs| !packs.is_null())
                .unwrap_or_else(|| legacy_pack_set(Some(&row.model_id), level).packs),
            default_id: Value::String(
                row.default_model_pack_id
                    .unwrap_or_else(|| LEGACY_MODEL_PACK_ID.into()),
            ),
        };
        Self {
            model_id: Some(row.model_id),
            thinking: Some(level.to_owned()),
            packs,
        }
    }
}

pub(super) async fn get(pool: &PgPool, org: &str, user: &str) -> Result<Defaults, sqlx::Error> {
    let row = match sqlx::query_as(select_defaults!())
        .bind(org)
        .bind(user)
        .fetch_optional(pool)
        .await
    {
        Ok(row) => row,
        Err(error) if is_missing_preferences_table(&error) => return Ok(Defaults::empty()),
        Err(error) => return Err(error),
    };
    Ok(row.map_or_else(Defaults::empty, Defaults::stored))
}

fn is_missing_preferences_table(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database_error| database_error.code())
        .as_deref()
        == Some("42P01")
}
