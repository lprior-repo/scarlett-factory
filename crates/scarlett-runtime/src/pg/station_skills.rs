mod replay;
pub use replay::replay_next;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("station skill instructions are empty or exceed 64 KiB")]
    InvalidInstructions,
    #[error("invalid station replay evaluator")]
    InvalidEvaluator,
    #[error("invalid station replay verdict")]
    InvalidVerdict,
    #[error(transparent)]
    Evaluation(#[from] crate::turn::complete_structured::StructuredError),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}

pub async fn pin_kickoff(pool: &PgPool, org: &str, project: &str, kickoff: &str, skill: &str, proposed: String) -> Result<String, Error> {
    if proposed.trim().is_empty() || proposed.len() > 65_536 { return Err(Error::InvalidInstructions); }
    let digest = format!("{:x}", Sha256::digest(proposed.as_bytes()));
    let mut tx = pool.begin().await?;
    super::station_external::lock(&mut tx, org, project).await?;
    sqlx::query("INSERT INTO factory_station_skill_versions (org_id,project_id,skill,digest,instructions)
        VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
        .bind(org).bind(project).bind(skill).bind(&digest).bind(proposed).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_station_skill_active (org_id,project_id,skill,digest,requested_digest) VALUES ($1,$2,$3,$4,$4)
        ON CONFLICT (org_id,project_id,skill) DO UPDATE SET requested_digest=excluded.requested_digest
        WHERE factory_station_skill_active.requested_digest IS DISTINCT FROM excluded.requested_digest")
        .bind(org).bind(project).bind(skill).bind(&digest).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO factory_station_skill_kickoffs (org_id,project_id,kickoff_key,skill,digest)
        SELECT org_id,project_id,$4,skill,digest FROM factory_station_skill_active
        WHERE org_id=$1 AND project_id=$2 AND skill=$3 ON CONFLICT DO NOTHING")
        .bind(org).bind(project).bind(skill).bind(kickoff).execute(&mut *tx).await?;
    let instructions = sqlx::query_scalar("SELECT v.instructions FROM factory_station_skill_kickoffs k
        JOIN factory_station_skill_versions v USING (org_id,project_id,skill,digest)
        WHERE k.org_id=$1 AND k.project_id=$2 AND k.kickoff_key=$3 AND k.skill=$4")
        .bind(org).bind(project).bind(kickoff).bind(skill).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(instructions)
}

pub async fn pin_attempt(tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, kickoff: &str, run: &str, input: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO factory_station_skill_attempts (org_id,project_id,run_id,skill,version,digest,replay_input)
        SELECT v.org_id,v.project_id,$4,v.skill,v.version,v.digest,CASE WHEN octet_length($5::text)<=65536 THEN $5 END FROM factory_station_skill_kickoffs k
        JOIN factory_station_skill_versions v USING (org_id,project_id,skill,digest)
        WHERE k.org_id=$1 AND k.project_id=$2 AND k.kickoff_key=$3 ON CONFLICT DO NOTHING")
        .bind(org).bind(project).bind(kickoff).bind(run).bind(input).execute(&mut **tx).await?;
    Ok(())
}

pub async fn enable_replayed(pool: &PgPool, org: &str, project: &str, skill: &str, candidate: &str) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let enabled = activate(&mut tx, org, project, skill, candidate).await?;
    tx.commit().await?;
    Ok(enabled)
}

async fn activate(tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, skill: &str, candidate: &str) -> sqlx::Result<bool> {
    super::station_external::lock(tx, org, project).await?;
    let enabled = sqlx::query("UPDATE factory_station_skill_active a SET digest=$4
        WHERE org_id=$1 AND project_id=$2 AND skill=$3 AND digest<>$4 AND requested_digest=$4
        AND EXISTS (SELECT 1 FROM factory_station_skill_replays r WHERE r.org_id=a.org_id AND r.project_id=a.project_id
            AND r.skill=a.skill AND r.baseline_digest=a.digest AND r.candidate_digest=$4 AND NOT r.before_passed AND r.after_passed)
        AND NOT EXISTS (SELECT 1 FROM factory_station_skill_attempts s JOIN scarlett.event e
            ON e.org_id=s.org_id AND e.factory_project_id=s.project_id AND e.run_id=s.run_id AND e.kind='run_end' AND e.outcome='error'
            WHERE s.org_id=a.org_id AND s.project_id=a.project_id AND s.skill=a.skill AND s.digest=a.digest
            AND NOT EXISTS (SELECT 1 FROM factory_station_skill_replays r WHERE r.org_id=s.org_id AND r.project_id=s.project_id
                AND r.skill=s.skill AND r.baseline_digest=s.digest AND r.candidate_digest=$4 AND r.run_id=s.run_id AND r.after_passed))")
        .bind(org).bind(project).bind(skill).bind(candidate).execute(&mut **tx).await?.rows_affected() == 1;
    Ok(enabled)
}
