use super::{Failure, Value, WorkspaceScope, comparison::Trial, context::Package, json};
use serde::Deserialize;
use sqlx::PgPool;

pub(super) struct Store {
    pub pool: PgPool,
    pub scope: WorkspaceScope,
    pub workspace: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Feedback {
    decision_id: String,
    realized_gain: i32,
    missed_evidence: u32,
}

pub(super) fn digest_valid(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl Store {
    pub async fn read(&self, reference: &str, offset: usize) -> Result<Value, Failure> {
        let offset = i32::try_from(offset).ok().filter(|n| *n <= 3 * 1024 * 1024)
            .ok_or(Failure::Bad("Evidence offset out of range"))?;
        let (content, total): (String, i32) = sqlx::query_as(
            "SELECT substring(body FROM ($6::integer + 1) FOR 4096), char_length(body)
             FROM public.scarlett_search_evidence
             WHERE org_id=$1 AND project_id=$2 AND workspace_id=$3 AND user_id=$4 AND digest=$5"
        ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
            .bind(self.scope.user_id()).bind(reference).bind(offset)
            .fetch_optional(&self.pool).await?.ok_or(Failure::Missing)?;
        if offset >= total { return Err(Failure::Bad("Evidence offset out of range")); }
        let next = offset + 4096;
        Ok(json!({"evidenceRef":reference,"content":content,"offset":offset,"nextOffset":(next < total).then_some(next)}))
    }

    pub async fn reliable(&self) -> Result<bool, Failure> {
        let mean_error: Option<f64> = sqlx::query_scalar(
            "SELECT avg(abs(error))::float8 FROM (
                SELECT (feedback->>'error')::integer AS error
                FROM public.scarlett_search_observations
                WHERE org_id=$1 AND project_id=$2 AND workspace_id=$3 AND user_id=$4 AND feedback IS NOT NULL
                ORDER BY updated_at DESC, decision_id LIMIT 32
             ) recent"
        ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
            .bind(self.scope.user_id()).fetch_one(&self.pool).await?;
        Ok(mean_error.is_none_or(|error| error <= 30.0))
    }

    pub async fn save(&self, package: Package) -> Result<Value, Failure> {
        let id = package.body["decisionId"].as_str().ok_or(Failure::Missing)?;
        let mut tx = self.pool.begin().await?;
        for (digest, body) in package.documents {
            sqlx::query(
                "INSERT INTO public.scarlett_search_evidence (org_id,project_id,workspace_id,user_id,digest,body)
                 VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING"
            ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
                .bind(self.scope.user_id()).bind(digest).bind(body).execute(&mut *tx).await?;
        }
        let metrics = json!({"context":package.body["context"], "plain":package.plain, "sources":package.body["matches"].as_array()
            .into_iter().flatten().map(|row| json!({"source":row["source"],"kinds":row["kinds"],
                "tokens":row["excerpt"].as_str().map_or(0, |s| s.len().div_ceil(4))})).collect::<Vec<_>>()});
        sqlx::query(
            "INSERT INTO public.scarlett_search_observations (org_id,project_id,workspace_id,user_id,decision_id,metrics)
             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING"
        ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
            .bind(self.scope.user_id()).bind(id).bind(metrics).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(package.body)
    }

    pub async fn feedback(&self, feedback: Feedback) -> Result<Value, Failure> {
        if !digest_valid(&feedback.decision_id) || !(0..=100).contains(&feedback.realized_gain) {
            return Err(Failure::Bad("Expected a decision ID and realized gain between 0 and 100"));
        }
        let result = sqlx::query_scalar::<_, Value>(
            "UPDATE public.scarlett_search_observations SET updated_at=now(), feedback=jsonb_build_object(
                'realizedGain',$6::integer, 'error',$6::integer - (metrics->'context'->>'predictedGain')::integer,
                'missedEvidence',$7::bigint)
             WHERE org_id=$1 AND project_id=$2 AND workspace_id=$3 AND user_id=$4 AND decision_id=$5 RETURNING feedback"
        ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
            .bind(self.scope.user_id()).bind(feedback.decision_id).bind(feedback.realized_gain)
            .bind(i64::from(feedback.missed_evidence)).fetch_optional(&self.pool).await?.ok_or(Failure::Missing)?;
        Ok(result)
    }

    pub async fn compare(&self, trial: Trial) -> Result<Value, Failure> {
        let id = trial.id()?;
        let metrics = sqlx::query_scalar::<_, Value>(
            "SELECT metrics FROM public.scarlett_search_observations
             WHERE org_id=$1 AND project_id=$2 AND workspace_id=$3 AND user_id=$4 AND decision_id=$5"
        ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
            .bind(self.scope.user_id()).bind(id).fetch_optional(&self.pool).await?.ok_or(Failure::Missing)?;
        let comparison = trial.report(&metrics)?;
        sqlx::query(
            "UPDATE public.scarlett_search_observations SET comparison=$6
             WHERE org_id=$1 AND project_id=$2 AND workspace_id=$3 AND user_id=$4 AND decision_id=$5"
        ).bind(self.scope.org_id()).bind(self.scope.project_id()).bind(&self.workspace)
            .bind(self.scope.user_id()).bind(id).bind(&comparison).execute(&self.pool).await?;
        Ok(comparison)
    }
}
