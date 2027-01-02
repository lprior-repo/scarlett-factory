use std::collections::BTreeMap;

use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{ApiRunError, Scope};
use crate::api_runs::usage::UsageTotals;

const MAX_RECEIPTS: usize = 100_000;

#[derive(Default, Clone)]
pub(super) struct StageUsage {
    total: UsageTotals,
    models: BTreeMap<(String, String), UsageTotals>,
}

impl StageUsage {
    pub(super) fn from_prompt_metric(value: &Value) -> Option<Self> {
        let input = value.get("input_tokens")?.as_i64().filter(|n| *n >= 0)?;
        let output = value.get("output_tokens")?.as_i64().filter(|n| *n >= 0)?;
        Some(Self {
            total: UsageTotals::receipt([Some(input), Some(output), None, None, None, None], None),
            models: BTreeMap::new(),
        })
    }

    pub(super) fn absorb(&mut self, other: StageUsage) {
        self.total.add_totals(&other.total);
        for (key, totals) in other.models {
            self.models.entry(key).or_default().add_totals(&totals);
        }
    }
    pub(super) fn present(self, terminal: bool) -> (Value, Vec<Value>) {
        if !terminal {
            return (self.total.usage(), Vec::new());
        }
        let models = self
            .models
            .into_iter()
            .map(|((provider, model), usage)| {
                json!({
                    "model": {"provider": provider, "model_id": model, "speed": null},
                    "usage": usage.usage()
                })
            })
            .collect();
        (self.total.usage(), models)
    }
}

#[derive(sqlx::FromRow)]
struct Receipt {
    firing: i64,
    provider: Option<String>,
    model: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    long_cache_write_tokens: Option<i64>,
    cost_microusd: Option<i64>,
    fallback_usage: Value,
}

pub(super) async fn load(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run: Uuid,
    execution: i32,
) -> Result<BTreeMap<u32, StageUsage>, ApiRunError> {
    let rows = sqlx::query_as::<_, Receipt>(
        "SELECT r.firing, r.provider, r.model, r.input_tokens, r.output_tokens,
                r.reasoning_tokens, r.cached_input_tokens, r.cache_write_tokens,
                r.long_cache_write_tokens, r.cost_microusd, r.fallback_usage
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         JOIN flow.model_receipt r ON r.run_id = f.run_id AND r.execution = f.execution
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3 AND r.execution = $4
           AND (r.finished_at IS NOT NULL OR r.outcome IS NOT NULL)
         ORDER BY r.firing, r.attempt LIMIT $5",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .bind(execution)
    .bind(MAX_RECEIPTS as i64 + 1)
    .fetch_all(&mut **tx)
    .await?;
    let mut rows = rows;
    let remaining = MAX_RECEIPTS.saturating_sub(rows.len());
    let descendants = descendant_receipts(tx, scope, run, execution, remaining).await?;
    rows.extend(descendants);
    if rows.len() > MAX_RECEIPTS {
        return Err(ApiRunError::TooLarge("stage usage receipts"));
    }
    let mut stages = BTreeMap::<u32, StageUsage>::new();
    for row in rows {
        let firing = u32::try_from(row.firing).map_err(|_| super::invalid("invalid receipt firing"))?;
        let stage = stages.entry(firing).or_default();
        if let Some(attempts) = row.fallback_usage.as_array() {
            for attempt in attempts.iter().take(4) {
                let usage = &attempt["usage"];
                let totals = UsageTotals::receipt(
                    [usage["input_tokens"].as_i64(), usage["output_tokens"].as_i64(),
                     usage["reasoning_tokens"].as_i64(), usage["cached_input_tokens"].as_i64(),
                     usage["cache_write_tokens"].as_i64(), usage["long_cache_write_tokens"].as_i64()],
                    usage["cost_microusd"].as_i64(),
                );
                stage.total.add_totals(&totals);
                if let (Some(provider), Some(model)) = (attempt["provider"].as_str(), attempt["model"].as_str()) {
                    stage.models.entry((provider.to_owned(), model.to_owned())).or_default().add_totals(&totals);
                }
            }
        }
        let totals = UsageTotals::receipt(
            [
                row.input_tokens,
                row.output_tokens,
                row.reasoning_tokens,
                row.cached_input_tokens,
                row.cache_write_tokens,
                row.long_cache_write_tokens,
            ],
            row.cost_microusd,
        );
        stage.total.add_totals(&totals);
        if let (Some(provider), Some(model)) = (row.provider, row.model) {
            stage
                .models
                .entry((provider, model))
                .or_default()
                .add_totals(&totals);
        }
    }
    Ok(stages)
}

async fn descendant_receipts(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run: Uuid,
    execution: i32,
    remaining: usize,
) -> Result<Vec<Receipt>, ApiRunError> {
    let family: Vec<(Uuid, i64)> = sqlx::query_as(
        "WITH RECURSIVE family AS (
           SELECT c.run_id, s.firing, 1 AS depth
           FROM public.scarlett_api_runs m
           JOIN flow.run p ON p.run_id=m.run_id AND p.project_id=m.project_id
           JOIN flow.step s ON s.run_id=p.run_id AND s.execution=$4
           JOIN flow.run c ON c.parent_run=p.run_id AND c.project_id=p.project_id
             AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)
           WHERE m.org=$1 AND m.project_id=$2 AND m.run_id=$3
           UNION ALL
           SELECT c.run_id, family.firing, family.depth + 1
           FROM family JOIN flow.run p ON p.run_id=family.run_id
           JOIN flow.step s ON s.run_id=p.run_id
           JOIN flow.run c ON c.parent_run=p.run_id AND c.project_id=p.project_id
             AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)
           WHERE family.depth < $5
         ) SELECT run_id, firing FROM family LIMIT $6",
    )
    .bind(scope.org()).bind(scope.project()).bind(run).bind(execution)
    .bind(i32::try_from(scarlett_flow::limits::MAX_NESTED_RUN_DEPTH).map_err(|_| super::invalid("invalid nesting limit"))?)
    .bind(MAX_RECEIPTS as i64 + 1)
    .fetch_all(&mut **tx).await?;
    if family.len() > MAX_RECEIPTS {
        return Err(ApiRunError::TooLarge("stage usage descendants"));
    }
    let (runs, firings): (Vec<Uuid>, Vec<i64>) = family.into_iter().unzip();
    let rows = sqlx::query_as::<_, Receipt>(
        "SELECT family.firing, r.provider, r.model, r.input_tokens, r.output_tokens,
                r.reasoning_tokens, r.cached_input_tokens, r.cache_write_tokens,
                r.long_cache_write_tokens, r.cost_microusd, r.fallback_usage
         FROM unnest($1::uuid[], $2::bigint[]) AS family(run_id, firing)
         JOIN flow.model_receipt r ON r.run_id=family.run_id
         WHERE r.finished_at IS NOT NULL OR r.outcome IS NOT NULL
         LIMIT $3",
    )
    .bind(runs).bind(firings).bind(remaining as i64 + 1)
    .fetch_all(&mut **tx).await?;
    Ok(rows)
}
