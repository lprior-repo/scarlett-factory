#![allow(
    dead_code,
    reason = "no native caller until dry-run intake reads are wired"
)]

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

use super::factory_work_item_split_migration::legacy_read_wire;

type Row = (Json<Value>, DateTime<Utc>);

const SELECT: &str =
    "SELECT to_jsonb(w), date_trunc('milliseconds', w.created_at) FROM work_items w";
const BY_ID: &str = "WHERE w.org_id = $1 AND w.id = $2::uuid";
const BY_PROJECT_ID: &str = "WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid";
const BY_PROJECT_SOURCE: &str =
    "WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.source_key = $3";
const BY_SOURCE: &str = "WHERE w.source_key = $1 LIMIT 2";
const BY_ORG_SOURCE: &str = "WHERE w.org_id = $1 AND w.source_key = $2";
const BY_IDS: &str =
    "WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = ANY($3::text[]::uuid[])";
const LIST: &str = "WHERE w.org_id = $1 AND w.factory_project_id = $2 \
    ORDER BY w.created_at DESC, w.id DESC";
const CHILDREN: &str = "WHERE w.org_id = $1 AND w.factory_project_id = $2 \
    AND w.parent_work_item_id = $3 ORDER BY w.created_at DESC, w.id DESC LIMIT $4";

/// Shape of `externalSourceKey` in base.js: the workspace segment is present only when non-empty.
pub(super) struct ExternalSource<'a> {
    pub(super) integration_id: &'a str,
    pub(super) source_type: &'a str,
    pub(super) workspace_id: Option<&'a str>,
    pub(super) external_id: &'a str,
}

pub(super) fn source_key(source: &ExternalSource<'_>) -> String {
    let workspace = source
        .workspace_id
        .filter(|workspace| !workspace.is_empty())
        .map_or_else(String::new, |workspace| format!("{workspace}:"));
    format!(
        "{}:{}:{workspace}{}",
        source.integration_id, source.source_type, source.external_id
    )
}

/// The item whose parent and children `list_linked` resolves.
pub(super) struct LinkedItem<'a> {
    pub(super) org_id: &'a str,
    pub(super) factory_project_id: &'a str,
    pub(super) id: &'a str,
    pub(super) parent_work_item_id: Option<&'a str>,
}

struct Card {
    created_at: DateTime<Utc>,
    id: String,
    wire: Value,
}

fn decode((Json(row), created_at): Row) -> Result<Card, sqlx::Error> {
    let wire = legacy_read_wire(&row)
        .ok_or_else(|| sqlx::Error::Decode("legacy work_items row is not a valid card".into()))?;
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok(Card {
        created_at,
        id,
        wire,
    })
}

fn one(row: Option<Row>) -> Result<Option<Value>, sqlx::Error> {
    row.map(|row| decode(row).map(|card| card.wire)).transpose()
}

fn many(rows: Vec<Row>) -> Result<Vec<Value>, sqlx::Error> {
    rows.into_iter()
        .map(|row| decode(row).map(|card| card.wire))
        .collect()
}

pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_ID}"))
        .bind(org_id)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    one(row)
}

pub(super) async fn get_for_project(
    pool: &PgPool,
    org_id: &str,
    factory_project_id: &str,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_PROJECT_ID}"))
        .bind(org_id)
        .bind(factory_project_id)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    one(row)
}

pub(super) async fn get_by_project_source(
    pool: &PgPool,
    org_id: &str,
    factory_project_id: &str,
    source: &ExternalSource<'_>,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_PROJECT_SOURCE}"))
        .bind(org_id)
        .bind(factory_project_id)
        .bind(source_key(source))
        .fetch_optional(pool)
        .await?;
    one(row)
}

/// Resolves only when exactly one card carries the key; an ambiguous match is no match.
pub(super) async fn get_by_source(
    pool: &PgPool,
    source: &ExternalSource<'_>,
) -> Result<Option<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_SOURCE}"))
        .bind(source_key(source))
        .fetch_all(pool)
        .await?;
    match <[Row; 1]>::try_from(rows) {
        Ok([row]) => one(Some(row)),
        Err(_) => Ok(None),
    }
}

pub(super) async fn list_by_source(
    pool: &PgPool,
    org_id: &str,
    source: &ExternalSource<'_>,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_ORG_SOURCE}"))
        .bind(org_id)
        .bind(source_key(source))
        .fetch_all(pool)
        .await?;
    many(rows)
}

pub(super) async fn list_by_ids(
    pool: &PgPool,
    org_id: &str,
    factory_project_id: &str,
    ids: &[String],
) -> Result<Vec<Value>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_IDS}"))
        .bind(org_id)
        .bind(factory_project_id)
        .bind(ids)
        .fetch_all(pool)
        .await?;
    many(rows)
}

/// The project's legacy cards, newest first, as dry-run lists them (cards.js:212-228). A row on a
/// board other than Work is never listed on a work board, so only its `id`, `stages` and `board`
/// are read for starter counts. `None` when a row the split refuses, which the port delegates.
pub(super) async fn list<'c>(
    executor: impl sqlx::PgExecutor<'c>,
    org_id: &str,
    factory_project_id: &str,
) -> Result<Option<Vec<Value>>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} {LIST}"))
        .bind(org_id)
        .bind(factory_project_id)
        .fetch_all(executor)
        .await?;
    let mut cards = Vec::with_capacity(rows.len());
    for (Json(row), _) in &rows {
        let board = row
            .get("board")
            .and_then(Value::as_str)
            .filter(|board| *board != "work");
        let card = match board {
            Some(board) => {
                let (Some(id), Some(stages)) =
                    (row.get("id").and_then(Value::as_str), row.get("stages"))
                else {
                    return Ok(None);
                };
                if !stages.is_array() {
                    return Ok(None);
                }
                json!({"id": id, "stages": stages, "board": board})
            }
            None => match legacy_read_wire(row) {
                Some(wire) => wire,
                None => return Ok(None),
            },
        };
        cards.push(card);
    }
    Ok(Some(cards))
}

/// The parent (when linked) and up to `limit` children, newest first, as base.js `listLinked`.
pub(super) async fn list_linked(
    pool: &PgPool,
    item: &LinkedItem<'_>,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let parent = match item.parent_work_item_id {
        Some(parent_id) => {
            let row = sqlx::query_as::<_, Row>(&format!("{SELECT} {BY_PROJECT_ID}"))
                .bind(item.org_id)
                .bind(item.factory_project_id)
                .bind(parent_id)
                .fetch_optional(pool)
                .await?;
            row.map(decode).transpose()?
        }
        None => None,
    };
    let children = sqlx::query_as::<_, Row>(&format!("{SELECT} {CHILDREN}"))
        .bind(item.org_id)
        .bind(item.factory_project_id)
        .bind(item.id)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    let mut cards = Vec::with_capacity(children.len() + 1);
    cards.extend(parent);
    for row in children {
        cards.push(decode(row)?);
    }
    cards.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    cards.truncate(usize::try_from(limit).unwrap_or(0));
    Ok(cards.into_iter().map(|card| card.wire).collect())
}

#[cfg(test)]
mod replay {
    use std::error::Error;
    use std::str::FromStr;

    use serde::Deserialize;
    use sqlx::{Connection, Executor, PgConnection, postgres::PgConnectOptions};

    use super::*;

    const SEED: &str = include_str!("factory-legacy-work-items-seed.json");
    const CASES: &str = include_str!("factory-legacy-work-items-cases.json");

    /// The `work_items` table as the shipped storage creates it (pg_dump of the dry-run lab).
    const SCHEMA: &[&str] = &[
        "CREATE TABLE work_items (
            id uuid NOT NULL, org_id text NOT NULL, factory_project_id text NOT NULL,
            board text, external_source jsonb, source_key text, claim_key text,
            parent_work_item_id text, title text NOT NULL, description text,
            stages jsonb NOT NULL, stage_history jsonb NOT NULL, sessions jsonb NOT NULL,
            metadata jsonb, triage_type text,
            autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
            accepted_at timestamptz, comment_count integer DEFAULT 0 NOT NULL,
            feed_activity_at timestamptz, revision integer DEFAULT 1 NOT NULL,
            created_by text NOT NULL, created_at timestamptz NOT NULL,
            updated_at timestamptz NOT NULL, PRIMARY KEY (id))",
        "CREATE UNIQUE INDEX work_items_org_claim_key_unique ON work_items (org_id, claim_key)",
        "CREATE INDEX work_items_org_project_created_at_id_idx ON work_items (org_id, factory_project_id, created_at, id)",
        "CREATE INDEX work_items_project_parent_idx ON work_items (org_id, factory_project_id, parent_work_item_id)",
        "CREATE UNIQUE INDEX work_items_project_source_key_unique ON work_items (factory_project_id, source_key)",
        "CREATE INDEX work_items_source_key_idx ON work_items (source_key)",
        "CREATE INDEX work_items_updated_at_id_idx ON work_items (updated_at, id)",
    ];

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SourceInput {
        integration_id: String,
        #[serde(rename = "type")]
        source_type: String,
        workspace_id: Option<String>,
        external_id: String,
    }

    impl SourceInput {
        fn borrow(&self) -> ExternalSource<'_> {
            ExternalSource {
                integration_id: &self.integration_id,
                source_type: &self.source_type,
                workspace_id: self.workspace_id.as_deref(),
                external_id: &self.external_id,
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ItemInput {
        id: String,
        org_id: String,
        factory_project_id: String,
        parent_work_item_id: Option<String>,
    }

    #[derive(Deserialize)]
    struct Case {
        name: String,
        method: String,
        input: Value,
        output: Value,
    }

    fn field<'a>(input: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
        Ok(input
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("case input lacks {key}"))?)
    }

    fn sort_by_id(value: &mut Value) {
        if let Value::Array(items) = value {
            items.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        }
    }

    async fn run(pool: &PgPool, method: &str, input: &Value) -> Result<Value, Box<dyn Error>> {
        let value = match method {
            "get" => get(pool, field(input, "orgId")?, field(input, "id")?).await?,
            "getForProject" => {
                let (org, project) = (field(input, "orgId")?, field(input, "factoryProjectId")?);
                get_for_project(pool, org, project, field(input, "id")?).await?
            }
            "getByProjectSource" => {
                let (org, project) = (field(input, "orgId")?, field(input, "factoryProjectId")?);
                let source: SourceInput = serde_json::from_value(input["source"].clone())?;
                get_by_project_source(pool, org, project, &source.borrow()).await?
            }
            "getBySource" => {
                let source: SourceInput = serde_json::from_value(input["source"].clone())?;
                get_by_source(pool, &source.borrow()).await?
            }
            "listBySource" => {
                let source: SourceInput = serde_json::from_value(input["source"].clone())?;
                let rows = list_by_source(pool, field(input, "orgId")?, &source.borrow()).await?;
                return Ok(Value::Array(rows));
            }
            "listByIds" => {
                let (org, project) = (field(input, "orgId")?, field(input, "factoryProjectId")?);
                let ids: Vec<String> = serde_json::from_value(input["ids"].clone())?;
                return Ok(Value::Array(list_by_ids(pool, org, project, &ids).await?));
            }
            "list" => {
                let (org, project) = (field(input, "orgId")?, field(input, "factoryProjectId")?);
                return Ok(Value::Array(
                    list(pool, org, project)
                        .await?
                        .ok_or("legacy list refused")?,
                ));
            }
            "listLinked" => {
                let item: ItemInput = serde_json::from_value(input["item"].clone())?;
                let limit = input["limit"].as_i64().ok_or("case input lacks limit")?;
                let linked = LinkedItem {
                    org_id: &item.org_id,
                    factory_project_id: &item.factory_project_id,
                    id: &item.id,
                    parent_work_item_id: item.parent_work_item_id.as_deref(),
                };
                return Ok(Value::Array(list_linked(pool, &linked, limit).await?));
            }
            other => return Err(format!("unknown method {other}").into()),
        };
        Ok(value.unwrap_or(Value::Null))
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn replays_recorded_legacy_reads_against_a_disposable_database()
    -> Result<(), Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!("ignored: DATABASE_URL is absent; set it to a PostgreSQL server");
            return Ok(());
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!("ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in");
            return Ok(());
        }

        let name = format!("scarlett_legacy_work_items_{}", std::process::id());
        let mut admin = PgConnection::connect(&database_url).await?;
        admin
            .execute(format!("DROP DATABASE IF EXISTS {name}").as_str())
            .await?;
        admin
            .execute(format!("CREATE DATABASE {name}").as_str())
            .await?;
        let pool = PgPool::connect_with(PgConnectOptions::from_str(&database_url)?.database(&name))
            .await?;
        for statement in SCHEMA {
            pool.execute(*statement).await?;
        }
        let seed: Value = serde_json::from_str(SEED)?;
        sqlx::query(
            "INSERT INTO work_items SELECT * FROM jsonb_populate_recordset(NULL::work_items, $1::jsonb)",
        )
        .bind(Json(&seed["rows"]))
        .execute(&pool)
        .await?;

        let cases: Vec<Case> = serde_json::from_str(CASES)?;
        assert!(!cases.is_empty(), "no recorded legacy cases");
        for case in &cases {
            let mut actual = run(&pool, &case.method, &case.input).await?;
            let mut expected = case.output.clone();
            if matches!(case.method.as_str(), "listBySource" | "listByIds") {
                sort_by_id(&mut actual);
                sort_by_id(&mut expected);
            }
            assert_eq!(actual, expected, "case {}", case.name);
        }

        pool.close().await;
        admin
            .execute(format!("DROP DATABASE {name}").as_str())
            .await?;
        Ok(())
    }
}
