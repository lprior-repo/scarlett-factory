use crate::goals;
use scarlett_core::goals::{ExecutableSpec, SpecKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
pub(super) struct CheckInput {
    pub spec: ExecutableSpec,
    pub metadata: Value,
    pub expected_delta: Option<f64>,
    pub budget_met: bool,
}

pub struct Delivery<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub revision: &'a str,
    pub baseline: Option<&'a str>,
    pub repository_id: Option<&'a str>,
    pub repository: Option<&'a str>,
    pub branch: Option<&'a str>,
}

#[derive(sqlx::FromRow)]
pub(super) struct Card {
    pub card_id: Uuid,
    pub work_item_id: String,
    pub board: Option<String>,
    pub metadata: Option<Value>,
}

impl Delivery<'_> {
    pub async fn enqueue_protected(&self, tx: &mut Transaction<'_, Postgres>, kickoff: &str, board_item: &str) -> Result<(), goals::GoalReadError> {
        let run: Uuid = sqlx::query_scalar("SELECT md5($1)::uuid").bind(kickoff).fetch_one(&mut **tx).await?;
        self.enqueue_card(tx,run,board_item).await
    }

    pub async fn enqueue_card(&self, tx: &mut Transaction<'_, Postgres>, run: Uuid, board_item: &str) -> Result<(), goals::GoalReadError> {
        let card = sqlx::query_as::<_, Card>("SELECT id AS card_id,work_item_id, board, metadata FROM factory_board_items
             WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
            .bind(self.org).bind(self.project).bind(board_item).fetch_optional(&mut **tx).await?;
        self.enqueue(&mut **tx, run, card.as_ref()).await?;
        if let Some(card) = card {
            super::landing::record_card(tx,self.org,self.project,run,self.revision,card.card_id).await?;
        }
        Ok(())
    }

    pub(super) async fn enqueue(&self, conn: &mut PgConnection, run: Uuid, card: Option<&Card>) -> Result<(), goals::GoalReadError> {
        let metadata = card.and_then(|c| c.metadata.as_ref());
        let objective = metadata.and_then(|m| m["objectiveId"].as_str()).filter(|s| !s.trim().is_empty());
        let key = metadata.and_then(|m| m["keyResultId"].as_str()).filter(|s| !s.trim().is_empty());
        let file = match std::env::var_os(goals::GOALS_FILE_ENV) {
            Some(path) if objective.is_some() && key.is_some() => match goals::load(std::path::Path::new(&path)).await {
                Ok(file) => Some(file),
                Err(_) => {
                    tracing::warn!(run_id=%run,"Outcome configuration unavailable at delivery");
                    None
                }
            },
            _ => None,
        };
        let goal = file.as_ref().and_then(|f| f.for_project(self.project).find(|g| Some(g.id.as_str())==objective));
        let result = goal.and_then(|g| g.key_results.iter().find(|k| Some(k.id.as_str())==key));
        let plan = result.and_then(|k| k.executable_spec.as_ref());
        let performance_budget = file.as_ref().and_then(|f| f.project_performance_budgets.get(self.project)).copied();
        let link_status = if card.is_none() { "missing_work_item" }
            else if objective.is_none() || (file.is_some() && goal.is_none()) { "missing_goal" }
            else if key.is_none() || (file.is_some() && result.is_none()) { "missing_key_result" }
            else if plan.is_none() && !result.is_some_and(|k| k.metric==scarlett_core::goals::Metric::HumanJudgment) { "missing_telemetry" }
            else { "linked" };
        let budget_met = if plan.is_some() {
            sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM factory_goal_budget_states WHERE org_id=$1 AND project_id=$2 AND goal_id=$3 AND status='needs_owner')")
                .bind(self.org).bind(Uuid::parse_str(self.project).ok()).bind(objective).fetch_one(&mut *conn).await?
        } else { false };
        crate::pg::station_external::lock(conn,self.org,self.project).await?;
        for kind in ["specification", "mutation", "benchmark", "fuzz_replay"] {
            if kind == "fuzz_replay" && !metadata.is_some_and(|tags| tags.get("fuzzReplayTest").is_some()) {
                continue;
            }
            let mut input = plan.zip(metadata).and_then(|(spec, tags)| checked_input(spec,tags,kind,budget_met));
            if let ("benchmark", Some(input), Some(budget)) = (kind, &mut input, performance_budget) {
                input.metadata["performanceBudget"] = serde_json::json!(budget);
            }
            let primary = match plan.map(|spec| spec.kind) {
                Some(SpecKind::Benchmark) => kind == "benchmark",
                _ => kind == "specification",
            };
            let expected = input.as_ref().filter(|_| primary).and_then(|value| value.expected_delta);
            let link_status = if primary && input.is_some() && expected.is_none() {
                "missing_telemetry"
            } else { link_status };
            sqlx::query("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,merge_commit_sha,check_kind,work_item_id,objective_id,key_result_id,
                verified_repository,verified_branch,station_lane,source_repository_id,baseline_revision,outcome_input,board_card_id,expected_delta,link_status)
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,COALESCE($11,'work'),$12,$13,$14,$15,$16,$17) ON CONFLICT DO NOTHING")
                .bind(self.org).bind(self.project).bind(run).bind(self.revision).bind(kind).bind(card.map(|c| c.work_item_id.as_str()))
                .bind(objective).bind(key).bind(self.repository).bind(self.branch).bind(card.and_then(|c| c.board.as_deref()))
                .bind(self.repository_id).bind(self.baseline).bind(input.map(sqlx::types::Json))
                .bind(card.map(|c| c.card_id)).bind(expected).bind(link_status)
                .execute(&mut *conn).await?;
        }
        Ok(())
    }
}

pub(super) fn checked_input(spec: &ExecutableSpec, tags: &Value, kind: &str, budget_met: bool) -> Option<CheckInput> {
    let metadata = match kind {
        "fuzz_replay" => {
            let test = tags["fuzzReplayTest"].as_str().filter(|s| !s.is_empty() && s.len() <= 256)?;
            serde_json::json!({"fuzzReplayTest": test})
        }
        "mutation" => {
            let test = tags["mutationTest"].as_str().filter(|s| !s.is_empty() && s.len() <= 256)?;
            let mutation = tags["mutation"].as_object()?;
            let value = |name| mutation.get(name)?.as_str().filter(|s| !s.is_empty() && s.len() <= 65_536);
            serde_json::json!({"mutationTest": test,"mutation":{"file":value("file")?,"original":value("original")?,"replacement":value("replacement")?}})
        }
        "benchmark" if spec.kind != SpecKind::Benchmark => {
            let target = tags["benchmarkTarget"].as_str().filter(|s| !s.is_empty() && s.len() <= 256)?;
            serde_json::json!({"benchmarkTarget": target})
        }
        "specification" if spec.kind == SpecKind::Benchmark => return None,
        _ => serde_json::json!({}),
    };
    Some(CheckInput { spec: spec.clone(), metadata, budget_met, expected_delta: tags["expectedDelta"].as_f64().filter(|n| n.is_finite() && *n != 0.0) })
}
