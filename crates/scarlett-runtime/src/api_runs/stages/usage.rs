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
                r.long_cache_write_tokens, r.cost_microusd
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
    if rows.len() > MAX_RECEIPTS {
        return Err(ApiRunError::TooLarge("stage usage receipts"));
    }
    let mut stages = BTreeMap::<u32, StageUsage>::new();
    for row in rows {
        let firing = u32::try_from(row.firing).map_err(|_| super::invalid("invalid receipt firing"))?;
        let stage = stages.entry(firing).or_default();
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
