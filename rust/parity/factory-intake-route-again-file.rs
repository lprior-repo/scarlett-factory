use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, types::Json};

use super::factory_intake_route_again_queue::DISPATCHER;
use super::factory_intake_sample::{LinkedDisplay, linked_display};
use super::factory_work_item_wire::owns_provider_key;

const MATERIALIZATION: &str = "factoryRuleMaterializationKey";

pub(super) struct Filing<'a> {
    pub(super) org: &'a str,
    pub(super) project: &'a str,
    pub(super) attempt: &'a str,
    pub(super) board: &'a str,
    pub(super) route: &'a str,
    pub(super) initial: &'a str,
    pub(super) destination: &'a str,
    pub(super) arrival: &'a Value,
    pub(super) proposal: Option<&'a Value>,
}

pub(super) struct Filed {
    pub(super) card: String,
    pub(super) moved: Option<Movement>,
}

pub(super) struct Movement {
    pub(super) transition: String,
    pub(super) revision: i32,
}

pub(super) async fn file(
    connection: &mut sqlx::PgConnection,
    input: &Filing<'_>,
    now: DateTime<Utc>,
) -> Result<Filed, sqlx::Error> {
    let card = insert_origin(connection, input, now).await?;
    insert_receipt(
        connection,
        input,
        &card,
        "initial-entry",
        input.initial,
        1,
        now,
    )
    .await?;
    let moved = if input.destination == input.initial {
        None
    } else {
        move_card(connection, input, &card, now).await?;
        let transition = insert_receipt(
            connection,
            input,
            &card,
            "destination",
            input.destination,
            2,
            now,
        )
        .await?;
        Some(Movement {
            transition,
            revision: 2,
        })
    };
    Ok(Filed { card, moved })
}
async fn insert_origin(
    connection: &mut PgConnection,
    input: &Filing<'_>,
    now: DateTime<Utc>,
) -> Result<String, sqlx::Error> {
    let arrival = input.arrival;
    let source = required_text(arrival, "source")?;
    let external_id = required_text(arrival, "sourceKey")?;
    let title = required_text(arrival, "title")?;
    let (integration, kind) = source_type(source);
    let url = optional_text(arrival, "url");
    let description = optional_text(arrival, "description");
    let empty = Map::new();
    let metadata = arrival["metadata"].as_object().unwrap_or(&empty);
    let (provider_metadata, board_metadata) =
        split_metadata(metadata, integration, kind, input.attempt, input.route);
    let LinkedDisplay { key, state, author } =
        linked_display(integration, kind, url.unwrap_or_default(), metadata);
    let labels: Vec<_> = metadata
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.as_str()
                .or_else(|| item.get("name").and_then(Value::as_str))
        })
        .collect();
    let phase = input.initial;
    let history = json!([{"stage":phase,"enteredAt":now.to_rfc3339_opts(SecondsFormat::Millis, true),"by":DISPATCHER}]);
    sqlx::query_scalar(
        "WITH work AS (
            INSERT INTO factory_work_items
                (id, org_id, factory_project_id, title, description, revision, created_at, updated_at)
            VALUES (gen_random_uuid(), $1, $2, $3, $4, 1, $5, $5) RETURNING id
         ), origin AS (
            INSERT INTO factory_work_item_sources
                (id, org_id, factory_project_id, work_item_id, provider, integration_id,
                 source_type, external_id, source_key, url, key, state, labels, author,
                 metadata, role, revision, created_at, updated_at)
            SELECT id, $1, $2, id::text, $6, $6, $7, $7 || ':' || $8,
                $6 || ':' || $7 || ':' || $8, $9, $10, $11, $12, $13, $14,
                'origin', 1, $5, $5 FROM work RETURNING work_item_id
         )
         INSERT INTO factory_board_items
            (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
             sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
         SELECT gen_random_uuid(), $1, $2, work_item_id, $15, $16, $17,
             '{}'::jsonb, $18, 1, $19, $5, $5, $5 FROM origin RETURNING id::text",
    )
    .bind(input.org)
    .bind(input.project)
    .bind(title)
    .bind(description)
    .bind(now)
    .bind(integration)
    .bind(kind)
    .bind(external_id)
    .bind(url)
    .bind(key)
    .bind(state)
    .bind(Json(labels))
    .bind(author)
    .bind((!provider_metadata.is_empty()).then_some(Json(provider_metadata)))
    .bind(input.board)
    .bind(Json([phase]))
    .bind(Json(history))
    .bind(Json(board_metadata))
    .bind(DISPATCHER)
    .fetch_one(connection)
    .await
}

async fn move_card(
    connection: &mut PgConnection,
    input: &Filing<'_>,
    card_id: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    sqlx::query(
        "UPDATE factory_board_items SET stages = $4, stage_history = (
            SELECT jsonb_agg(CASE WHEN entry->>'stage' = $5 AND entry->>'exitedAt' IS NULL
                THEN entry || jsonb_build_object('exitedAt', $6::text, 'exitedBy', $7)
                ELSE entry END ORDER BY ordinal)
            FROM jsonb_array_elements(stage_history) WITH ORDINALITY AS history(entry, ordinal)
         ) || jsonb_build_array(jsonb_build_object('stage', $8, 'enteredAt', $6::text, 'by', $7)),
         revision = revision + 1, updated_at = $9,
         changed_at = GREATEST($9, changed_at + interval '1 millisecond')
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
    )
    .bind(input.org)
    .bind(input.project)
    .bind(card_id)
    .bind(Json([input.destination]))
    .bind(input.initial)
    .bind(timestamp)
    .bind(DISPATCHER)
    .bind(input.destination)
    .bind(now)
    .execute(connection)
    .await?;
    Ok(())
}

pub(super) async fn insert_receipt(
    connection: &mut PgConnection,
    input: &Filing<'_>,
    card_id: &str,
    step: &str,
    phase: &str,
    revision: i32,
    now: DateTime<Utc>,
) -> Result<String, sqlx::Error> {
    let identity = format!("decision:{}:{card_id}:{step}", input.attempt);
    let transition: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *connection)
        .await?;
    let decisions = match input.proposal.filter(|_| step == "destination") {
        Some(runner) => super::factory_work_item_transition_store::phase_decisions(
            runner,
            phase,
            input.initial,
            &identity,
            mastra_agent::phase_runner::WorkItemFacts {
                title: required_text(input.arrival, "title")?.to_owned(),
                source: required_text(input.arrival, "source")?.to_owned(),
                url: optional_text(input.arrival, "url").map(str::to_owned),
                metadata: input.arrival.get("metadata").cloned(),
            },
        ),
        None => json!([]),
    };
    let result = json!({"status":"accepted", "transitionId":transition,
        "itemId":card_id, "revision":revision, "stage":phase, "decisions":decisions});
    let ingress_id: String = sqlx::query_scalar(
        "INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) RETURNING id::text",
    )
    .bind(input.org)
    .bind(input.project)
    .bind(identity)
    .bind(Json(result))
    .bind(now)
    .fetch_one(&mut *connection)
    .await?;
    let evaluation: String = sqlx::query_scalar(
        "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
         VALUES (gen_random_uuid(), $1, $2) RETURNING id::text",
    )
    .bind(ingress_id)
    .bind(now)
    .fetch_one(&mut *connection)
    .await?;
    if let Some(decision) = decisions.get(0) {
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,
                work_item_id,idempotency_key,causal_chain,decision,status,attempts,
                delivery_generation,failure_occurrence,available_at,created_at,updated_at)
             VALUES (gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,'proposed',0,0,0,$8,$8,$8)",
        )
        .bind(input.org)
        .bind(input.project)
        .bind(evaluation)
        .bind(card_id)
        .bind(required_text(decision, "idempotencyKey")?)
        .bind(json!([{"ingressId":input.attempt,"decisionType":"upsertLinkedWorkItem"}]))
        .bind(decision)
        .bind(now)
        .execute(connection)
        .await?;
    }
    Ok(transition)
}
#[derive(sqlx::FromRow)]
pub(super) struct CanonicalJiraOrigin {
    source: String,
    card: String,
    metadata: Option<Json<Map<String, Value>>>,
}

impl CanonicalJiraOrigin {
    pub(super) async fn refresh(
        self,
        connection: &mut PgConnection,
        arrival: &Value,
    ) -> Result<bool, sqlx::Error> {
        let Some(incoming) = arrival["metadata"].as_object() else {
            return Ok(false);
        };
        let mut merged = self
            .metadata
            .map_or_else(Map::new, |Json(metadata)| metadata);
        let before = merged.len();
        for (key, value) in incoming {
            if !merged.contains_key(key) {
                merged.insert(key.clone(), value.clone());
            }
        }
        if merged.len() == before {
            return Ok(false);
        }
        let LinkedDisplay { key, state, author } = linked_display("jira", "issue", "", &merged);
        let labels = jira_labels(merged.get("labels"));
        sqlx::query(
            "WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at),
             refreshed AS (
                UPDATE factory_work_item_sources s SET key = $3, state = $4, labels = $5,
                    author = $6, url = nullif(s.url, ''), revision = revision + 1,
                    metadata = jsonb_build_object(
                        'identifier', $3::text, 'state', $4::text, 'labels', $5::jsonb,
                        'author', $6::text) || $7::jsonb,
                    synced_at = stamp.at, updated_at = stamp.at
                FROM stamp WHERE s.id = $1::text::uuid RETURNING s.id
             )
             UPDATE factory_board_items b SET changed_at = stamp.at
             FROM stamp, refreshed WHERE b.id = $2::text::uuid",
        )
        .bind(self.source)
        .bind(self.card)
        .bind(key)
        .bind(state)
        .bind(Json(labels))
        .bind(author)
        .bind(Json(&merged))
        .execute(connection)
        .await?;
        Ok(true)
    }
}

fn jira_labels(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry
                .as_str()
                .or_else(|| entry.get("name").and_then(Value::as_str))
                .map(str::to_owned)
        })
        .collect()
}

fn split_metadata<'a>(
    metadata: &'a Map<String, Value>,
    integration: &str,
    kind: &str,
    attempt: &str,
    route: &str,
) -> (
    std::collections::BTreeMap<&'a str, &'a Value>,
    Map<String, Value>,
) {
    let mut provider = std::collections::BTreeMap::new();
    let mut board = Map::new();
    board.insert(MATERIALIZATION.into(), Value::String(attempt.to_owned()));
    board.insert("intakeRouteId".into(), Value::String(route.to_owned()));
    for (key, value) in metadata {
        if key != "__proto__" && key != MATERIALIZATION && key != "intakeRouteId" {
            if owns_provider_key(integration, kind, key) {
                provider.insert(key.as_str(), value);
            } else {
                board.insert(key.clone(), value.clone());
            }
        }
    }
    (provider, board)
}

pub(super) fn source_type(source: &str) -> (&'static str, &'static str) {
    match source {
        "github-pr" => ("github", "pull-request"),
        "github-issue" => ("github", "issue"),
        "gitlab-pr" => ("gitlab", "pull-request"),
        "gitlab-issue" => ("gitlab", "issue"),
        "linear-issue" => ("linear", "issue"),
        "jira-issue" => ("jira", "issue"),
        "incidentio-follow-up" => ("incidentio", "issue"),
        "github-dependabot-alert" => ("github", "dependabot-alert"),
        "vanta-vulnerability" => ("vanta", "vulnerability"),
        "detail-finding" => ("detail", "finding"),
        _ => ("factory", "manual"),
    }
}

pub(super) fn required_text<'a>(
    value: &'a Value,
    key: &'static str,
) -> Result<&'a str, sqlx::Error> {
    value[key].as_str().ok_or_else(|| {
        sqlx::Error::Protocol(format!("validated Route Again arrival is missing {key}"))
    })
}

fn optional_text<'a>(value: &'a Value, key: &'static str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}
