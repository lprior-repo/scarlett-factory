//! Same-origin model defaults for the isolated local Factory.

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{PgPool, Postgres};

use super::factory_model_pack_input::{model_id, parse};
use super::factory_projects::{
    DEFAULT_THINKING_LEVEL, LEGACY_MODEL_PACK_ID, PackSet, column_thinking_level, default_model,
    legacy_pack_set, replace_default_model,
};
use super::{
    Original, ProjectReads, local_mutation_request, native_json, original, plain_loopback_request,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
macro_rules! select_defaults {
    () => {
        "SELECT model_id, thinking_level, model_packs, default_model_pack_id \
         FROM user_default_models WHERE org_id = $1 AND user_id = $2"
    };
}

macro_rules! insert_defaults {
    () => {
        "INSERT INTO user_default_models (\
         id, org_id, user_id, model_id, thinking_level, model_packs, default_model_pack_id, updated_at) \
         VALUES (gen_random_uuid(), $1, $1, $2, $3, $4, $5, date_trunc('milliseconds', clock_timestamp()))"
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

    fn body(self) -> Value {
        json!({
            "modelId": self.model_id,
            "thinkingLevel": self.thinking,
            "modelPacks": self.packs.packs,
            "defaultModelPackId": self.packs.default_id,
        })
    }
}

pub(super) async fn get(pool: &PgPool, org: &str, user: &str) -> Result<Defaults, sqlx::Error> {
    let row = sqlx::query_as(select_defaults!())
        .bind(org)
        .bind(user)
        .fetch_optional(pool)
        .await?;
    Ok(row.map_or_else(Defaults::empty, Defaults::stored))
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let packs = request.uri().path() == "/web/config/model-packs";
    let read = !packs && request.method() == Method::GET && plain_loopback_request(&request);
    let write = request.method() == Method::PUT
        && matches!(original, Original::Disabled)
        && local_mutation_request(&request);
    if !storage.native_features || !storage.local_factory_settings || !(read || write) {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let reply = |status, value| native_json(status, value, &parts.headers);
    let result = if read {
        get(&storage.pool, LOCAL, LOCAL).await.map(Defaults::body)
    } else {
        let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
            return reply(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
            );
        };
        let text = String::from_utf8_lossy(&bytes);
        let Ok(input) =
            serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text))
        else {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid JSON body"}),
            );
        };
        if packs {
            let set = match parse(&input) {
                Ok(set) => set,
                Err(message) => {
                    return reply(
                        StatusCode::BAD_REQUEST,
                        json!({"error":"invalid_model_packs","message":message}),
                    );
                }
            };
            save_packs(&storage.pool, set).await.map(Defaults::body)
        } else {
            let Ok(id) = model_id(input.get("modelId")) else {
                return reply(StatusCode::BAD_REQUEST, json!({"error":"Invalid modelId"}));
            };
            save_model(&storage.pool, id)
                .await
                .map(|()| json!({"ok":true,"modelId":id}))
        }
    };
    match result {
        Ok(body) => reply(StatusCode::OK, body),
        Err(error)
            if error
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::code)
                .as_deref()
                == Some("42P01") =>
        {
            reply(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "error":"model_defaults_unavailable",
                    "message":"Default model storage is unavailable — the app database is not configured or failed to start."
                }),
            )
        }
        Err(error) => {
            eprintln!("Native personal model defaults failed: {error}");
            reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
            )
        }
    }
}

fn write_query<'a>(
    sql: &'a str,
    set: &'a PackSet,
) -> Result<Query<'a, Postgres, PgArguments>, sqlx::Error> {
    let columns = default_model(set).and_then(|first| {
        Some((
            first.get("modelId")?.as_str()?,
            first.get("thinkingLevel")?.as_str()?,
            set.default_id.as_str()?,
        ))
    });
    let (id, level, pack) = columns.ok_or_else(|| {
        sqlx::Error::Protocol("A personal model pack set needs a default pack with a model".into())
    })?;
    Ok(sqlx::query(sql)
        .bind(LOCAL)
        .bind(id)
        .bind(level)
        .bind(&set.packs)
        .bind(pack))
}

async fn save_packs(pool: &PgPool, set: PackSet) -> Result<Defaults, sqlx::Error> {
    if set.packs.as_array().is_some_and(Vec::is_empty) {
        sqlx::query("DELETE FROM user_default_models WHERE org_id = $1 AND user_id = $1")
            .bind(LOCAL)
            .execute(pool)
            .await?;
        return Ok(Defaults::empty());
    }
    let sql = concat!(
        insert_defaults!(),
        " ON CONFLICT (org_id, user_id) DO UPDATE SET \
        model_id = EXCLUDED.model_id, thinking_level = EXCLUDED.thinking_level, \
        model_packs = EXCLUDED.model_packs, default_model_pack_id = EXCLUDED.default_model_pack_id, \
        updated_at = EXCLUDED.updated_at"
    );
    write_query(sql, &set)?.execute(pool).await?;
    let first = default_model(&set);
    let model_id = first
        .and_then(|model| model.get("modelId")?.as_str())
        .map(str::to_owned);
    let thinking = first
        .and_then(|model| model.get("thinkingLevel")?.as_str())
        .map(str::to_owned);
    Ok(Defaults {
        model_id,
        thinking,
        packs: set,
    })
}

async fn save_model(pool: &PgPool, model: &str) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let select = concat!(select_defaults!(), " FOR UPDATE");
    let current: Option<Row> = sqlx::query_as(select)
        .bind(LOCAL)
        .bind(LOCAL)
        .fetch_optional(&mut *transaction)
        .await?;
    let current: Row = if let Some(row) = current {
        row
    } else {
        let sql = concat!(
            insert_defaults!(),
            " ON CONFLICT (org_id, user_id) DO NOTHING"
        );
        let initial = legacy_pack_set(Some(model), DEFAULT_THINKING_LEVEL);
        if write_query(sql, &initial)?
            .execute(&mut *transaction)
            .await?
            .rows_affected()
            == 1
        {
            return transaction.commit().await;
        }
        // Another writer created the row since our first lookup. Lock its packs
        // before changing the head, rather than overwriting that writer's list.
        sqlx::query_as(select)
            .bind(LOCAL)
            .bind(LOCAL)
            .fetch_one(&mut *transaction)
            .await?
    };
    let mut set = Defaults::stored(current).packs;
    replace_default_model(&mut set, model, DEFAULT_THINKING_LEVEL)?;
    write_query(
        "UPDATE user_default_models SET model_id = $2, thinking_level = $3, model_packs = $4, \
        default_model_pack_id = $5, updated_at = date_trunc('milliseconds', clock_timestamp()) \
        WHERE org_id = $1 AND user_id = $1",
        &set,
    )?
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await
}
