//! Persist and reuse the issue source associated with a Work card.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgConnection, types::Json};

use super::factory_work_item_create_store::{Error, Filing, Placement};
use super::factory_work_item_parent::{self, Relation};
use super::factory_work_item_patch_source::{IssueProvider, json_changed, plan_reuse};
use super::factory_work_item_wire::{CardWireError, card_wire, owns_provider_key};

pub(super) const IDENTITY_CONSTRAINT: &str =
    "factory_work_item_sources_project_provider_external_unique";

pub(super) struct Issue<'a> {
    provider: IssueProvider,
    external_id: &'a str,
    url: Option<&'a str>,
}

impl<'a> Issue<'a> {
    pub(super) fn parse(source: &'a Value) -> Option<Self> {
        if source["type"] != "issue" {
            return None;
        }
        Some(Self {
            provider: IssueProvider::parse(source["integrationId"].as_str()?)?,
            external_id: source["externalId"].as_str()?,
            url: source["url"].as_str(),
        })
    }

    pub(super) fn split_board(&self, metadata: &mut Map<String, Value>) {
        metadata.retain(|key, _| !owns_provider_key(self.provider.integration(), "issue", key));
    }

    pub(super) async fn insert(
        &self,
        tx: &mut PgConnection,
        org: &str,
        project: &str,
        work: &str,
        metadata: Option<&Map<String, Value>>,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let integration = self.provider.integration();
        let external_id = format!("issue:{}", self.external_id);
        let key = format!("{integration}:{external_id}");
        let facts = self.provider.facts(self.url, metadata);
        let owned: Map<_, _> = metadata
            .into_iter()
            .flatten()
            .filter(|(key, _)| owns_provider_key(integration, "issue", key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        sqlx::query(
            "INSERT INTO factory_work_item_sources (
                id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
                external_id, source_key, url, key, state, labels, author, metadata, role,
                revision, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, $1, $4, $4, 'issue', $5, $6, $7, $8, $9, $10, $11, $12,
                     'origin', 1, $13, $13)",
        )
        .bind(work)
        .bind(org)
        .bind(project)
        .bind(integration)
        .bind(external_id)
        .bind(key)
        .bind(self.url)
        .bind(facts.key)
        .bind(facts.state)
        .bind(Json(facts.labels))
        .bind(facts.author)
        .bind((!owned.is_empty()).then_some(Json(owned)))
        .bind(now)
        .execute(tx)
        .await?;
        Ok(())
    }

    pub(super) async fn reuse(
        &self,
        tx: &mut PgConnection,
        org: &str,
        project: &str,
        input: &Map<String, Value>,
        preserve: bool,
    ) -> Result<Option<Placement>, Error> {
        let integration = self.provider.integration();
        let key = format!("{integration}:issue:{}", self.external_id);
        let placed: Option<(String, String, Value)> = sqlx::query_as(
            "SELECT b.id::text, b.work_item_id, to_jsonb(b) FROM factory_board_items b
             WHERE b.org_id=$1 AND b.factory_project_id=$2 AND EXISTS (
                 SELECT 1 FROM factory_work_item_sources s WHERE s.org_id=$1
                     AND s.factory_project_id=$2 AND s.source_key=$3 AND s.work_item_id=b.work_item_id)
             FOR UPDATE OF b",
        )
        .bind(org).bind(project).bind(&key).fetch_optional(&mut *tx).await?;
        let Some((card, work, board)) = placed else {
            return Ok(None);
        };
        let (work_row, Json(mut sources)): (Value, Json<Vec<Value>>) = sqlx::query_as(
            "SELECT to_jsonb(w), COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.created_at,s.id)
              FROM factory_work_item_sources s WHERE s.org_id=$1 AND s.factory_project_id=$2
                  AND s.work_item_id=$3), '[]'::jsonb)
             FROM factory_work_items w WHERE w.org_id=$1 AND w.factory_project_id=$2 AND w.id=$3::uuid",
        )
        .bind(org).bind(project).bind(&work).fetch_one(&mut *tx).await?;
        let Some(source) = sources
            .iter_mut()
            .find(|source| source["source_key"] == key)
        else {
            return Ok(Some(Placement::OutsideContract));
        };
        if source["integration_id"] != integration
            || source["source_type"] != "issue"
            || !source["workspace_id"].is_null()
            || source["external_id"]
                .as_str()
                .and_then(|value| value.strip_prefix("issue:"))
                != Some(self.external_id)
        {
            return Ok(Some(Placement::OutsideContract));
        }
        let parent = input.get("parentWorkItemId").and_then(Value::as_str);
        if let Some(parent) = parent {
            match factory_work_item_parent::validate(tx, org, project, &card, parent).await? {
                Relation::Valid => {}
                Relation::Legacy => return Ok(Some(Placement::OutsideContract)),
                Relation::Invalid(message) => return Ok(Some(Placement::InvalidParent(message))),
            }
        }
        if preserve {
            // Preserve reuse leaves the existing card untouched: no UPDATE, no revision bump.
            return match card_wire(&board, &work_row, &sources) {
                Ok(item) => Ok(Some(Placement::Written(Filing::Reused {
                    item,
                    fields: Vec::new(),
                }))),
                Err(CardWireError::LegacyReviewPlacement) => Ok(Some(Placement::OutsideContract)),
                Err(error) => Err(error.into()),
            };
        }
        let metadata = input.get("metadata");
        let Some(mut plan) = plan_reuse(&board, source, metadata, self.url) else {
            return Ok(Some(Placement::OutsideContract));
        };
        let title = input.get("title").and_then(Value::as_str);
        let description = input.get("description");
        let title_changed = title != work_row["title"].as_str();
        let description_changed =
            description.is_some_and(|value| value.as_str() != work_row["description"].as_str());
        let work_row = if title_changed || description_changed {
            sqlx::query_scalar(
                "UPDATE factory_work_items w SET title=$2, description=CASE WHEN $3 THEN $4 ELSE description END,
                     revision=revision+1, updated_at=date_trunc('milliseconds', clock_timestamp())
                 WHERE id=$1::uuid RETURNING to_jsonb(w)",
            )
            .bind(&work).bind(title).bind(description_changed).bind(description.and_then(Value::as_str))
            .fetch_one(&mut *tx).await?
        } else {
            work_row
        };
        let board_metadata = plan.board.take();
        let metadata_changed =
            metadata.is_some() && json_changed(board.get("metadata"), Some(&board_metadata));
        let parent_changed =
            parent.is_some_and(|value| board["parent_board_item_id"].as_str() != Some(value));
        let board_changed = description_changed || parent_changed || metadata_changed;
        plan.update_source(tx, source).await?;
        let board: Value = sqlx::query_scalar(
            "UPDATE factory_board_items b SET
                 parent_board_item_id=CASE WHEN $2 THEN $3 ELSE parent_board_item_id END,
                 metadata=CASE WHEN $4 THEN $5 ELSE metadata END,
                 revision=revision+CASE WHEN $6 THEN 1 ELSE 0 END,
                 updated_at=CASE WHEN $6 THEN date_trunc('milliseconds', clock_timestamp())
                     ELSE GREATEST(date_trunc('milliseconds', clock_timestamp()),
                         date_trunc('milliseconds', updated_at) + interval '1 millisecond') END,
                 changed_at=GREATEST(date_trunc('milliseconds', clock_timestamp()),
                     date_trunc('milliseconds', changed_at) + interval '1 millisecond')
             WHERE id=$1::uuid RETURNING to_jsonb(b)",
        )
        .bind(&card)
        .bind(parent_changed)
        .bind(parent)
        .bind(metadata_changed)
        .bind((!board_metadata.is_null()).then_some(board_metadata))
        .bind(board_changed)
        .fetch_one(&mut *tx)
        .await?;
        match card_wire(&board, &work_row, &sources) {
            Ok(item) => Ok(Some(Placement::Written(Filing::Reused {
                item,
                fields: input
                    .keys()
                    .filter(|key| !matches!(key.as_str(), "stages" | "sessions"))
                    .cloned()
                    .collect(),
            }))),
            Err(CardWireError::LegacyReviewPlacement) => Ok(Some(Placement::OutsideContract)),
            Err(error) => Err(error.into()),
        }
    }
}
